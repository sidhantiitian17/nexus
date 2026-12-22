//! The agent's side for real: `nexus --mcp` over stdio against a running
//! `nexus trade live`, both as separate processes of one user.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Mcp {
    _child: Kill,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        writeln!(self.input, "{msg}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("no reply to {method}: {line:?}"))
    }

    fn tool(&mut self, name: &str, args: Value) -> Value {
        let r = self.rpc("tools/call", json!({"name": name, "arguments": args}));
        let text = r["result"]["content"][0]["text"].as_str();
        serde_json::from_str(text.unwrap_or_else(|| panic!("{name}: {r}"))).unwrap()
    }
}

/// Root starts browser modes under another user, so as root both run as one
/// ordinary user here, from a copy that this user may execute.
fn command(bin: &Path, dir: &Path) -> Command {
    let mut c = Command::new(bin);
    c.env("NEXUS_TRADE_STATE_DIR", dir.join("t"))
        .env("HOME", dir)
        .current_dir(dir)
        .stderr(Stdio::null());
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        c.uid(65_534).gid(65_534);
    }
    c
}

#[test]
fn an_agent_can_do_everything_over_mcp_except_approve() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let bin = dir.join("nexus");
    std::fs::copy(env!("CARGO_BIN_EXE_nexus"), &bin).unwrap();
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::chown(dir, Some(65_534), Some(65_534)).unwrap();
    }
    let args = [
        "trade",
        "live",
        "--source",
        "synthetic:calm_trend:7",
        "--speed",
        "60",
    ];
    let engine = command(&bin, dir)
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut engine = Kill(engine);
    let mut said = BufReader::new(engine.0.stdout.take().unwrap());
    let mut first = String::new();
    said.read_line(&mut first).unwrap();
    assert_eq!(
        first,
        "PAPER TRADING, nakli paisa. Max loss Rs 80. Rs 20 bachega hi.\n"
    );

    let mut child = command(&bin, dir)
        .arg("--mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let mut m = Mcp {
        _child: Kill(child),
        input,
        output: BufReader::new(output),
        id: 0,
    };
    let hello = m.rpc(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}}),
    );
    let words = hello["result"]["instructions"].as_str().unwrap();
    assert!(words.contains("First rule: protect the money"));
    let tools = m.rpc("tools/list", json!({}));
    let names: Vec<&str> = (tools["result"]["tools"].as_array().unwrap().iter())
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for op in [
        "goal", "market", "snapshot", "check", "propose", "status", "kill", "report",
    ] {
        assert!(names.contains(&format!("trade_{op}").as_str()), "{op}");
    }
    assert!(!names
        .iter()
        .any(|n| n.starts_with("trade_") && n.contains("approv")));

    let example = m.tool("trade_goal", json!({}))["result"]["example"].clone();
    let mut market = Value::Null;
    for _ in 0..500 {
        market = m.tool("trade_market", json!({"symbols": ["SYN001"], "bars": 5}));
        if market["result"]["stocks"][0]["ltpPaise"].is_u64() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(market["result"]["paper"], true, "{market}");
    let snap = m.tool("trade_snapshot", json!({"symbols": ["SYN001"]}))["result"].clone();
    let value = |f: &str| snap["fields"][f]["value"].as_i64().unwrap();
    let limit = value("SYN001.ltp") * 10_020 / 10_000;
    let mut ir = example["ir"].clone();
    ir["snapshot"] = snap["snapshot"].clone();
    let qty = value("ACCOUNT.deployable") * 7_000 / 10_000 / limit;
    for (i, v) in [qty * 10, limit, limit * 985 / 1_000, limit * 103 / 100]
        .iter()
        .enumerate()
    {
        ir["claims"][i]["value"] = json!(v);
    }
    let r = m.tool("trade_check", json!({"ir": ir, "prose": ""}));
    assert_eq!(r["result"]["mistakes"][0]["recomputed"], qty, "{r}");
    ir["claims"][0]["value"] = json!(qty);
    let r = m.tool("trade_check", json!({"ir": ir, "prose": ""}));
    assert_eq!(r["result"]["certified"], true, "{r}");
    let candidate = json!({
        "certificate": r["result"]["certificate"], "analyst": "a1", "sector": "x",
        "confidenceBps": 7_000, "expectedMoveBps": 300
    });
    let p = m.tool("trade_propose", json!({"candidates": [candidate]}));
    let code = p["result"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("{p}"));

    let r = m.tool("trade_approve", json!({"code": code}));
    assert_eq!(r["error"]["code"], "TRADE_HUMAN_ONLY");
    // Even with a file in the right place there is no key to accept it.
    let forged = json!({"planDigest": "00".repeat(32), "runId": format!("paper-{code}"),
                        "keyId": "owner", "signature": "00".repeat(64)});
    let path = dir.join(format!("t/approved/{code}.approval"));
    std::fs::write(path, forged.to_string()).unwrap();
    let mut why = Value::Null;
    for _ in 0..500 {
        why = m.tool("trade_status", json!({}))["result"]["pendingPlan"]["lastRefusal"].clone();
        if why.is_string() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // No key on most machines; where the person has one, the forgery fails later.
    let why = why.as_str().unwrap();
    assert!(
        why.starts_with("HUMAN_KEY_") || why.starts_with("GRANT_"),
        "{why}"
    );

    assert_eq!(m.tool("trade_kill", json!({}))["result"]["killed"], true);
    let r = m.tool("trade_report", json!({}));
    assert_eq!(r["result"]["overall"]["trades"], 0);
    assert_eq!(r["result"]["overall"]["equityPaise"], 10_000);
}
