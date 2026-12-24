//! `nexus approve ...` and `nexus trade approve <code>`, run by a person as
//! `sudo -k nexus ...`.

use super::bundle_request::{self, BundleRequest};
use super::consent_request::{self, ConsentRequest};
use super::files::{self, User};
use super::host::{self, Invoker};
use super::keys::KeyStore;
use super::payment_request::{self, PaymentRequest};
use super::standing::{self, StandingRequest};
use super::{exact_code, plan_json, short_code, text, RunApprovalFile, SigningKey};
use crate::bundle::misleading;
use crate::strategy::ApprovalRequest;
use crate::tradecore::types::{Digest, Refusal};
use ring::rand::SecureRandom as _;
use serde::Serialize;
use std::io::{self, BufRead, Read as _, Write};
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: sudo -k nexus approve init|run <file>|consent <code>|strategy <code>|bundle <code>|payment <code>|yes <code>\n       sudo -k nexus trade approve <code>";
/// More than this no one reads, and the important lines scroll away.
const MAX_LINES: usize = 300;
const MAX_TEXT: usize = 32 << 10;

/// Everything a person sees before signing, and what is bound to it.
pub(super) struct Ask {
    pub limits: String,
    /// Words of whoever asked, never checked.
    pub claim: String,
    pub code: String,
}

/// Each line behind a bar, so that foreign text cannot pass for ours.
fn quoted(s: &str) -> String {
    let mut out = String::new();
    for line in s.lines() {
        out.push_str("  | ");
        for c in line.chars() {
            if misleading(c) {
                out.extend(c.escape_unicode());
            } else {
                out.push(c);
            }
        }
        out.push('\n');
    }
    out
}

pub(super) fn screen(ask: &Ask, warnings: &[String]) -> Result<String, Refusal> {
    let mut o = String::from("\n=== NEXUS APPROVAL ===\n");
    o.push_str(&quoted(&ask.limits));
    if !ask.claim.trim().is_empty() {
        o.push_str("What the program that asks says about it (NOT CHECKED):\n");
        o.push_str(&quoted(&ask.claim));
    }
    for w in warnings {
        o.push_str("Careful:\n");
        o.push_str(&quoted(w));
    }
    if o.len() > MAX_TEXT || o.lines().count() > MAX_LINES {
        return Err(Refusal::new(
            "HUMAN_TEXT_TOO_LONG",
            "this is too long to read with care; ask for a smaller one",
        ));
    }
    Ok(o)
}

/// Shows the text, then takes one line. Anything but the code is a no.
pub(super) fn confirm(
    ask: &Ask,
    warnings: &[String],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<(), Refusal> {
    let io = |e: io::Error| Refusal::new("HUMAN_TTY_REQUIRED", e.to_string());
    let shown = screen(ask, warnings)?;
    write!(
        out,
        "{shown}Type {} to approve, or anything else to refuse: ",
        ask.code
    )
    .and_then(|()| out.flush())
    .map_err(io)?;
    let mut line = String::new();
    input.take(64).read_line(&mut line).map_err(io)?;
    if line.trim() == ask.code {
        Ok(())
    } else {
        Err(Refusal::new("HUMAN_CODE_WRONG", "nothing was approved"))
    }
}

/// A person starts this by hand with a code or a path that some program told
/// them, so the code must match what was found.
fn same_code(typed: &str, digest: &Digest) -> Result<String, Refusal> {
    let code = short_code(digest);
    if exact_code(typed, digest) {
        Ok(code)
    } else {
        Err(Refusal::new(
            "HUMAN_PENDING_INVALID",
            "the request does not belong to this code",
        ))
    }
}

pub(super) fn now_ms() -> u64 {
    crate::consent::now_ms()
}

pub(super) enum Kind<'a> {
    Run(plan_json::DecodePending),
    RunFile(plan_json::DecodePending, &'a Path),
    Consent,
    Strategy,
    Bundle,
    Payment,
    Standing,
}

/// Reads one request, asks, signs and hands the approval over. The checks of
/// [`host::preflight`] come before this. Returns where the approval is.
pub(super) fn approve_one(
    who: &Invoker,
    kind: &Kind<'_>,
    typed: &str,
    key: &SigningKey,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<String, Refusal> {
    let user = &who.user;
    let prefix = typed.get(..super::CODE_LEN).unwrap_or(typed);
    let pending = |k: &str| files::read(user, files::PENDING, k, prefix, files::MAX_PENDING);
    let expired = || Refusal::new("HUMAN_EXPIRED", "the time for this is over");
    match kind {
        Kind::Run(decode) | Kind::RunFile(decode, _) => {
            let bytes = match kind {
                Kind::RunFile(_, path) => files::read_named(user, path, files::MAX_PENDING)?,
                _ => pending(RUN)?,
            };
            let p = decode(&bytes)?;
            let digest = p.plan.digest(super::sha256);
            let code = match kind {
                Kind::RunFile(..) => short_code(&digest),
                _ => same_code(typed, &digest)?,
            };
            if now_ms() >= p.plan.expires_at_ms {
                return Err(expired());
            }
            let mut limits = String::new();
            for f in &p.facts {
                limits.push_str(f);
                limits.push('\n');
            }
            limits.push_str(&p.plan.human_text()?);
            let ask = Ask {
                limits,
                claim: p.text,
                code: code.clone(),
            };
            confirm(&ask, &who.warnings, input, out)?;
            hand_over(user, RUN, &code, &RunApprovalFile::sign(&p.plan, key)?)
        }
        Kind::Consent => {
            let c = ConsentRequest::decode(&pending(consent_request::KIND)?)?;
            let digest = super::unhex32(&c.request.digest()).ok_or_else(expired)?;
            let code = same_code(typed, &digest)?;
            let ask = Ask {
                limits: c.human_text(),
                claim: c.label.clone(),
                code: code.clone(),
            };
            confirm(&ask, &who.warnings, input, out)?;
            let nonce = nonce()?;
            // The time runs from the yes, not from the question.
            let signed = c.sign(key, now_ms(), &nonce)?;
            hand_over(user, consent_request::KIND, &code, &signed)
        }
        Kind::Strategy => {
            let r = ApprovalRequest::decode(&pending(ApprovalRequest::KIND)?)?;
            let code = same_code(typed, &r.digest())?;
            if now_ms() / 1000 > r.plan().expires_at {
                return Err(expired());
            }
            let ask = Ask {
                limits: r.human_text(),
                claim: String::new(),
                code: code.clone(),
            };
            confirm(&ask, &who.warnings, input, out)?;
            hand_over(user, ApprovalRequest::KIND, &code, &r.sign(key))
        }
        Kind::Bundle => {
            let bytes = pending(bundle_request::KIND)?;
            let r = BundleRequest::decode(&bytes, now_ms() / 1000)?;
            let code = same_code(typed, &r.digest())?;
            let ask = Ask {
                limits: r.human_text(),
                claim: r.claim(),
                code: code.clone(),
            };
            confirm(&ask, &who.warnings, input, out)?;
            let signed = r.sign(key, now_ms() / 1000);
            hand_over(user, bundle_request::KIND, &code, &signed)
        }
        Kind::Payment => {
            let r = PaymentRequest::decode(&pending(payment_request::KIND)?)?;
            let code = same_code(typed, &r.digest())?;
            let ask = Ask {
                limits: r.human_text(),
                claim: r.claim(),
                code: code.clone(),
            };
            confirm(&ask, &who.warnings, input, out)?;
            let signed = r.sign(key, now_ms() / 1000, &nonce()?);
            hand_over(user, payment_request::KIND, &code, &signed)
        }
        Kind::Standing => {
            let r = StandingRequest::decode(&pending(standing::KIND)?, now_ms() / 1000)?;
            let code = same_code(typed, &r.digest()?)?;
            let ask = Ask {
                limits: r.human_text(),
                claim: String::new(),
                code: code.clone(),
            };
            confirm(&ask, &who.warnings, input, out)?;
            hand_over(user, standing::KIND, &code, &r.sign(key, now_ms() / 1000)?)
        }
    }
}

fn nonce() -> Result<[u8; 16], Refusal> {
    let mut nonce = [0u8; 16];
    ring::rand::SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| Refusal::new("HUMAN_KEY_IO", "no randomness"))?;
    Ok(nonce)
}

pub const RUN: &str = "run";

/// Written with the user's own rights, so that no link in the user's
/// directory can make root write somewhere else.
fn hand_over(
    user: &User,
    kind: &str,
    code: &str,
    approval: &impl Serialize,
) -> Result<String, Refusal> {
    let bytes = serde_json::to_vec(approval)
        .map_err(|e| Refusal::new("HUMAN_FILE_WRITE", e.to_string()))?;
    files::write(user, files::SIGNED, kind, code, &bytes)?;
    Ok(files::shown_path(user, files::SIGNED, kind, code))
}

fn finish(result: Result<String, Refusal>) -> ExitCode {
    match result {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(r) => {
            eprintln!("{}", text(r));
            ExitCode::from(1)
        }
    }
}

fn with_person(kind: &Kind<'_>, typed: &str) -> ExitCode {
    finish((|| {
        let who = host::preflight()?;
        let key = KeyStore::current().signing_key()?;
        // Drop whatever was typed, or pushed in, before the text was shown.
        // SAFETY: works on the open standard input.
        unsafe { libc::tcflush(0, libc::TCIFLUSH) };
        let (stdin, stdout) = (io::stdin(), io::stdout());
        let path = approve_one(
            &who,
            kind,
            typed,
            &key,
            &mut stdin.lock(),
            &mut stdout.lock(),
        )?;
        Ok(format!("Approved. Written to {path}"))
    })())
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// `nexus approve ...`
pub fn run_approve_mode(args: &[String]) -> ExitCode {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        // Does nothing: `host` runs it to see whether sudo wants a password.
        ["probe"] => ExitCode::SUCCESS,
        ["init"] => finish((|| {
            host::preflight()?;
            let id = KeyStore::current().init()?;
            Ok(format!("Approver key ready. Key id: {id}"))
        })()),
        ["run", file] => {
            let path = Path::new(file);
            with_person(&Kind::RunFile(plan_json::decode, path), "")
        }
        ["consent", code] => with_person(&Kind::Consent, code),
        ["strategy", code] => with_person(&Kind::Strategy, code),
        ["bundle", code] => with_person(&Kind::Bundle, code),
        ["payment", code] => with_person(&Kind::Payment, code),
        ["yes", code] => with_person(&Kind::Standing, code),
        _ => usage(),
    }
}

/// `nexus trade approve <code>`; `decode` knows the trading request format.
pub fn run_trade_approve(args: &[String], decode: plan_json::DecodePending) -> ExitCode {
    match args {
        [a] if a == "probe" => ExitCode::SUCCESS,
        [code] => with_person(&Kind::Run(decode), code),
        _ => usage(),
    }
}
