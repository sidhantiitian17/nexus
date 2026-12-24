//! `nexus swarm run | digest | quote`.

use super::{add_quote, digest, net, run, Plan};
use crate::{bundle, human_approval};
use serde_json::{json, Value};
use std::process::ExitCode;

struct Args(Vec<(String, String)>);

impl Args {
    fn parse(args: &[String], known: &[&str]) -> Result<Self, String> {
        let mut out: Vec<(String, String)> = Vec::new();
        for pair in args.chunks(2) {
            let [k, v] = pair else {
                return Err(format!("{} needs a value", pair[0]));
            };
            if !known.contains(&k.as_str()) {
                return Err(format!("unknown option {k}"));
            }
            let many = matches!(k.as_str(), "--start" | "--site");
            if !many && out.iter().any(|(n, _)| n == k) {
                return Err(format!("{k} given twice"));
            }
            out.push((k.clone(), v.clone()));
        }
        Ok(Self(out))
    }
    fn all(&self, k: &str) -> Vec<String> {
        let of = self.0.iter().filter(|(n, _)| n == k);
        of.map(|(_, v)| v.clone()).collect()
    }
    fn need(&self, k: &str) -> Result<String, String> {
        self.all(k).pop().ok_or(format!("{k} is needed"))
    }
    fn num(&self, k: &str, default: u64) -> Result<u64, String> {
        match self.all(k).pop() {
            Some(v) => v.parse().map_err(|_| format!("{k} needs a number")),
            None => Ok(default),
        }
    }
}

type Fail = (String, String);

fn usage(msg: String) -> Fail {
    ("SWARM_USAGE".into(), msg)
}

fn code(code: String) -> Fail {
    let msg = match code.as_str() {
        "BUNDLE_NOT_APPROVED" => "a person has to approve this permission bundle first",
        "BUNDLE_NOT_ALLOWED" => "the bundle must allow navigate and extract on every start site",
        "SWARM_START_OUTSIDE_SITES" => "every start page must be inside the allowed sites",
        "SWARM_LIMIT_INVALID" => "a limit is outside its range",
        "SWARM_QUOTE_NOT_ON_PAGE" => "these exact words are not on the page as it was read",
        "SWARM_PAGE_NOT_READ" => "no worker has read this page for this question",
        _ => "swarm stopped",
    };
    (code, msg.into())
}

/// Digest and quote need no start page; only the question names the work.
fn asked(question: &str) -> Result<Plan, Fail> {
    Plan::new(question, &["http://x.test/".into()], &[]).map_err(code)
}

fn answer(args: &[String]) -> Result<Value, Fail> {
    let (what, rest) = args
        .split_first()
        .ok_or_else(|| usage("run, digest or quote?".into()))?;
    let known: &[&str] = match what.as_str() {
        "run" => &[
            "--question",
            "--start",
            "--site",
            "--bundle",
            "--workers",
            "--depth",
            "--pages",
            "--seconds",
            "--budget-bytes",
        ],
        "digest" => &["--question", "--budget-bytes"],
        "quote" => &["--question", "--agent", "--url", "--text"],
        _ => return Err(usage("run, digest or quote?".into())),
    };
    let a = Args::parse(rest, known).map_err(usage)?;
    let question = a.need("--question").map_err(usage)?;
    let num = |k: &str, d: u64| a.num(k, d).map_err(usage);
    let size =
        |k: &str, d: usize| Ok::<_, Fail>(usize::try_from(num(k, d as u64)?).unwrap_or(usize::MAX));
    match what.as_str() {
        "run" => {
            let mut plan =
                Plan::new(&question, &a.all("--start"), &a.all("--site")).map_err(code)?;
            plan.workers = size("--workers", plan.workers)?;
            plan.depth = size("--depth", plan.depth)?;
            plan.pages = size("--pages", plan.pages)?;
            plan.seconds = num("--seconds", plan.seconds)?;
            let budget = size("--budget-bytes", 4096)?;
            let id = a
                .need("--bundle")
                .map_err(|m| ("BUNDLE_REQUIRED".to_string(), m))?;
            let path = bundle::bundles_path();
            human_approval::bundle_request::take_if_signed(&path, &id);
            let bundles = bundle::load_bundles(&path)
                .map_err(|e| code(bundle::static_bundle_error_code(&e).into()))?;
            let bundle = bundles
                .into_iter()
                .find(|b| b.id == id)
                .ok_or_else(|| code("BUNDLE_NOT_FOUND".into()))?;
            let permit = |action: &str, scheme: &str, host: &str, port: u16| {
                bundle
                    .authorize_origin(action, scheme, host, port, bundle::now_unix())
                    .map(|_| ())
            };
            // Refuse the whole run up front when a start page is not allowed.
            for u in &plan.starts {
                let port = u.port_or_known_default().unwrap_or(0);
                for action in ["navigate", "extract"] {
                    permit(action, u.scheme(), u.host_str().unwrap_or(""), port).map_err(code)?;
                }
            }
            let net = net::Net::new().map_err(code)?;
            let report = run(&plan, &net, &permit).map_err(code)?;
            let found = digest(&plan, budget).map_err(code)?;
            Ok(json!({"run": report, "digest": found}))
        }
        "digest" => {
            let found = digest(&asked(&question)?, size("--budget-bytes", 4096)?).map_err(code)?;
            Ok(json!({ "digest": found }))
        }
        _ => {
            let get = |k: &str| a.need(k).map_err(usage);
            let (agent, url, text) = (get("--agent")?, get("--url")?, get("--text")?);
            add_quote(&asked(&question)?, &agent, &url, &text).map_err(code)?;
            Ok(json!({"added": true}))
        }
    }
}

pub fn main(args: &[String]) -> ExitCode {
    let (line, exit) = match answer(args) {
        Ok(result) => (
            json!({"ok": true, "op": "swarm", "result": result, "modelCalls": 0}),
            ExitCode::SUCCESS,
        ),
        Err((code, msg)) => (
            crate::make_error_response(None, Some("swarm"), &code, &msg, None),
            ExitCode::from(2),
        ),
    };
    println!("{line}");
    exit
}
