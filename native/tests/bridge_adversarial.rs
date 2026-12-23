//! Agent32 bridge adversarial suite, integrated by agent43 against
//! the real native/src/bridge.rs (path include; bridge is a binary
//! module, not lib). PASS = secure behaviour. Synthetic token only.
#[allow(dead_code)] // only part of the module is used from this test crate
#[path = "../src/bridge.rs"]
mod bridge;
use bridge::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "synthetic-agent32-token-0123456789abcdefXYZ";

struct Srv {
    addr: SocketAddr,
    handle: Option<std::thread::JoinHandle<()>>,
    execs: Arc<AtomicUsize>,
    audits: Arc<Mutex<Vec<Value>>>,
}

fn start(token: Option<&'static str>, peers: Vec<IpAddr>, max_clients: usize) -> Srv {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let execs = Arc::new(AtomicUsize::new(0));
    let audits = Arc::new(Mutex::new(Vec::new()));
    let (e2, a2) = (execs.clone(), audits.clone());
    let handle = std::thread::spawn(move || {
        serve(
            listener,
            ServeConfig {
                token,
                trusted_peers: &peers,
                default_format: ReplyFormat::Full,
                max_clients: Some(max_clients),
                auth_deadline: Duration::from_millis(400),
                line_deadline: Duration::from_millis(400),
                max_cmds_per_conn: 1000,
                max_malformed_per_conn: 20,
                auth_fail_limit: 5,
                auth_lockout: Duration::from_millis(2500),
            },
            move |cmd| {
                e2.fetch_add(1, Ordering::SeqCst);
                json!({"ok": true, "id": cmd["id"], "op": cmd["op"], "result": {}})
            },
            move |rec| {
                a2.lock().unwrap().push(rec.clone());
                true
            },
            |_, resp| resp.clone(),
            &AtomicBool::new(false),
        );
    });
    Srv {
        addr,
        handle: Some(handle),
        execs,
        audits,
    }
}

impl Srv {
    fn finish(mut self) -> (usize, Vec<Value>) {
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        (
            self.execs.load(Ordering::SeqCst),
            self.audits.lock().unwrap().clone(),
        )
    }
}

struct Client {
    s: TcpStream,
    r: BufReader<TcpStream>,
}
fn client(addr: SocketAddr) -> Client {
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(3000)))
        .unwrap();
    let r = BufReader::new(s.try_clone().unwrap());
    Client { s, r }
}
impl Client {
    fn send(&mut self, line: &str) -> Option<Value> {
        let _ = writeln!(self.s, "{}", line);
        let _ = self.s.flush();
        self.read()
    }
    fn send_raw(&mut self, bytes: &[u8]) -> Option<Value> {
        let _ = self.s.write_all(bytes);
        let _ = self.s.flush();
        self.read()
    }
    fn write_only(&mut self, bytes: &[u8]) {
        let _ = self.s.write_all(bytes);
        let _ = self.s.flush();
    }
    fn read(&mut self) -> Option<Value> {
        let mut out = String::new();
        match self.r.read_line(&mut out) {
            Ok(0) | Err(_) => None,
            Ok(_) => serde_json::from_str(out.trim()).ok(),
        }
    }
    fn auth(&mut self) -> Option<Value> {
        self.send(&format!(r#"{{"auth":"{}"}}"#, TOKEN))
    }
    fn close(&mut self) {
        let _ = self.send(r#"{"op":"bridge-close"}"#);
    }
}
fn code(v: &Option<Value>) -> String {
    v.as_ref()
        .and_then(|x| x["error"]["code"].as_str().map(str::to_string))
        .unwrap_or_else(|| {
            if v.is_some() {
                "OK".into()
            } else {
                "NONE".into()
            }
        })
}

#[test]
fn adversarial() {
    let mut results: Vec<(String, bool, String)> = Vec::new();
    macro_rules! check {
        ($name:expr, $cond:expr, $detail:expr) => {{
            let c: bool = $cond;
            results.push(($name.to_string(), c, format!("{}", $detail)));
        }};
    }

    // ---- unit: trust peer / listen / token ----
    for (ip, ok) in [
        ("100.64.1.2", true),
        ("100.127.255.1", true),
        ("100.128.0.1", false),
        ("192.168.1.5", true),
        ("10.8.0.2", true),
        ("172.16.0.1", true),
        ("172.32.0.1", false),
        ("8.8.8.8", false),
        ("127.0.0.1", false),
        ("::1", false),
        ("0.0.0.0", false),
        ("169.254.1.1", false),
        ("fd7a:115c:a1e0::1", true),
        ("fe80::1", false),
        ("not-an-ip", false),
    ] {
        check!(
            &format!("trust_peer {ip} ok={ok}"),
            validate_trust_peer(ip).is_ok() == ok,
            ""
        );
    }
    check!(
        "listen loopback ok",
        validate_listen("127.0.0.1:47631", false).is_ok(),
        ""
    );
    check!(
        "listen overlay w/o flag refused",
        validate_listen("100.64.0.5:47631", false).is_err(),
        ""
    );
    check!(
        "listen overlay with flag ok",
        validate_listen("100.64.0.5:47631", true).is_ok(),
        ""
    );
    check!(
        "listen PUBLIC with flag refused",
        validate_listen("8.8.8.8:47631", true).is_err(),
        "code only checks loopback-vs-flag"
    );
    check!(
        "listen 0.0.0.0 with flag refused",
        validate_listen("0.0.0.0:47631", true).is_err(),
        "wildcard bind exposes all interfaces"
    );
    check!(
        "listen [::] with flag refused",
        validate_listen("[::]:47631", true).is_err(),
        ""
    );
    check!(
        "listen link-local with flag refused",
        validate_listen("169.254.1.1:47631", true).is_err(),
        ""
    );
    check!(
        "weak token a*32 refused",
        validate_token(&"a".repeat(32)).is_err(),
        "len-only rule accepts low entropy"
    );
    check!(
        "strong synthetic token ok",
        validate_token(TOKEN).is_ok(),
        ""
    );
    check!("short token refused", validate_token("short").is_err(), "");
    check!(
        "whitespace token refused",
        validate_token(&format!("{} {}", TOKEN, TOKEN)).is_err(),
        ""
    );

    // ---- audit_record unit ----
    let rec = audit_record(
        &json!({"id":"1","op":"fill","url":"https://user:syntheticpass@example.com/app?q=syntheticsecret","value":"synthetic prompt"}),
        true,
        1.0,
    );
    let t = rec.to_string();
    check!(
        "audit redacts value/url-path/query/userinfo",
        !t.contains("synthetic prompt")
            && !t.contains("syntheticsecret")
            && !t.contains("syntheticpass")
            && t.contains("example.com"),
        t.len()
    );
    let rec = audit_record(&json!({"id":"SYNTHETIC-ID-SECRET","op":"ping"}), true, 1.0);
    check!(
        "audit does not store raw id",
        !rec.to_string().contains("SYNTHETIC-ID-SECRET"),
        "raw client id persisted verbatim"
    );
    let big_id = "x".repeat(100_000);
    let rec = audit_record(&json!({"id":big_id,"op":"ping"}), true, 1.0);
    check!(
        "audit huge id bounded <1000B",
        rec.to_string().len() < 1000,
        rec.to_string().len()
    );
    let big_op = "y".repeat(100_000);
    let rec = audit_record(&json!({"id":"1","op":big_op}), false, 0.0);
    check!(
        "audit huge op bounded <1000B",
        rec.to_string().len() < 1000,
        rec.to_string().len()
    );
    let rec = audit_record(&json!({"id":{"nested":[1,2,3]},"op":"ping"}), true, 1.0);
    check!(
        "audit non-scalar id bounded",
        rec.to_string().len() < 1000,
        rec.to_string().len()
    );

    // ---- auth variants + allowlist (one server, many clients) ----
    {
        let bad_auths = [
            r#"{"auth":"wrong"}"#.to_string(),
            r#"{"auth":"peer"}"#.to_string(), // untrusted peer
            r#"{"auth":123}"#.to_string(),
            r#"{"auth":null}"#.to_string(),
            r#"{"op":"ping","id":"1"}"#.to_string(), // command as auth line
            format!(r#"{{"auth":"{} "}}"#, TOKEN),
            format!(r#"{{"auth":"{}"}}"#, TOKEN.to_uppercase()),
            "not json".to_string(),
            "[]".to_string(),
            "".to_string(),
        ];
        // patched: auth-fail lockout would kick in; use fresh server per bad auth
        let mut all_rejected = true;
        let mut total_exec = 0;
        for bad in &bad_auths {
            let srv = start(Some(TOKEN), vec![], 1);
            let mut c = client(srv.addr);
            let resp = c.send(bad);
            if code(&resp) != "BRIDGE_UNAUTHORIZED" {
                all_rejected = false;
            }
            drop(c);
            total_exec += srv.finish().0;
        }
        check!(
            "10 bad-auth variants rejected, 0 exec",
            all_rejected && total_exec == 0,
            total_exec
        );
    }
    {
        // allowlist variants in one authed session (malformed cap: keep <20 bad)
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        assert_eq!(code(&c.auth()), "OK");
        let bad_ops = [
            "program",
            "workflow",
            "compile",
            "api",
            "replay",
            "exit",
            "Ping",
            " ping",
            "ping ",
            "p\u{0456}ng",
            "bridge-auth",
            "",
            "navigate2",
        ];
        let mut refused = 0;
        for (i, op) in bad_ops.iter().enumerate() {
            let resp = c.send(&json!({"id": format!("b{i}"), "op": op}).to_string());
            if code(&resp) == "BRIDGE_OP_NOT_ALLOWED" {
                refused += 1;
            }
        }
        for line in [
            r#"{"id":"n1","op":123}"#,
            r#"{"id":"n2","op":null}"#,
            r#"{"id":"n3"}"#,
            r#"{"id":"n4","op":{"x":1}}"#,
        ] {
            if code(&c.send(line)) == "BRIDGE_OP_NOT_ALLOWED" {
                refused += 1;
            }
        }
        // duplicate keys: last wins, parser-consistent both ways
        let dup1 = c.send(r#"{"id":"d1","op":"ping","op":"program"}"#);
        let dup2 = c.send(r#"{"id":"d2","op":"program","op":"ping"}"#);
        // second auth line as command must not exec
        let reauth = c.send(&format!(r#"{{"auth":"{}"}}"#, TOKEN));
        c.close();
        drop(c);
        let (execs, audits) = srv.finish();
        check!("17 allowlist variants refused", refused == 17, refused);
        check!(
            "dup-key ping-then-program refused",
            code(&dup1) == "BRIDGE_OP_NOT_ALLOWED",
            code(&dup1)
        );
        check!(
            "dup-key program-then-ping = ping only",
            code(&dup2) == "OK" && execs == 1,
            execs
        );
        check!(
            "re-auth line as command refused",
            code(&reauth) == "BRIDGE_OP_NOT_ALLOWED",
            code(&reauth)
        );
        check!(
            "audit covers disallowed ops",
            audits.iter().filter(|a| a["ok"] == false).count() >= 17,
            audits.len()
        );
    }
    {
        // auth line carrying op must not execute it
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let _ = c.send(&format!(r#"{{"auth":"{}","op":"ping","id":"z"}}"#, TOKEN));
        c.close();
        drop(c);
        let (execs, _) = srv.finish();
        check!("auth line op not executed", execs == 0, execs);
    }
    {
        // trusted peer: peer-auth ok, wrong token still rejected, untrusted-format leak check
        let srv = start(Some(TOKEN), vec!["127.0.0.1".parse().unwrap()], 2);
        let mut c = client(srv.addr);
        let r1 = c.send(r#"{"auth":"peer"}"#);
        let r2 = c.send(r#"{"id":"1","op":"ping"}"#);
        c.close();
        drop(c);
        let mut c = client(srv.addr);
        let r3 = c.send(r#"{"auth":"wrong-token-value"}"#);
        drop(c);
        let (execs, _) = srv.finish();
        check!(
            "trusted peer auth+ping ok",
            code(&r1) == "OK" && code(&r2) == "OK" && execs == 1,
            execs
        );
        check!(
            "trusted peer wrong token rejected",
            code(&r3) == "BRIDGE_UNAUTHORIZED",
            code(&r3)
        );
    }
    {
        // format negotiation fail-closed, no pre-auth leak
        let srv = start(Some(TOKEN), vec![], 2);
        let mut c = client(srv.addr);
        let r1 = c.send(r#"{"auth":"wrong","format":"yaml"}"#);
        drop(c);
        // fresh server to avoid patched lockout interplay counting
        let srv2 = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv2.addr);
        let r2 = c.send(&format!(r#"{{"auth":"{}","format":"yaml"}}"#, TOKEN));
        drop(c);
        let (e1, a1) = (0usize, Vec::<Value>::new());
        let _ = (e1, a1);
        let (execs2, audits2) = srv2.finish();
        // drain first server: one more client
        let mut c = client(srv.addr);
        let _ = c.auth();
        c.close();
        drop(c);
        let (_, audits1) = srv.finish();
        check!(
            "bad format pre-auth = unauthorized (no leak)",
            code(&r1) == "BRIDGE_UNAUTHORIZED",
            code(&r1)
        );
        check!(
            "bad format post-auth refused 0 exec",
            code(&r2) == "BRIDGE_FORMAT_UNSUPPORTED" && execs2 == 0,
            code(&r2)
        );
        check!(
            "auth failure audited",
            audits1.iter().any(|a| a["ok"] == false),
            format!("audits={}", audits1.len())
        );
        check!(
            "format refusal audited",
            audits2.iter().any(|a| a["ok"] == false),
            format!("audits={}", audits2.len())
        );
    }

    // ---- replay / dedup ----
    {
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let _ = c.auth();
        let r1 = c.send(r#"{"id":"same-1","op":"click"}"#);
        let r2 = c.send(r#"{"id":"same-1","op":"click"}"#);
        c.close();
        drop(c);
        let (execs, _) = srv.finish();
        check!(
            "command replay same id deduped",
            code(&r1) == "OK" && execs == 1 && code(&r2) != "OK",
            format!("execs={execs} second={}", code(&r2))
        );
    }

    // ---- malformed handling ----
    {
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let _ = c.auth();
        let mut malformed = 0;
        for line in ["not json", "", "[]", "\"str\"", "123", "null", "{\"op\":}"] {
            let cd = code(&c.send(line));
            if cd == "MALFORMED_INPUT" || cd == "BRIDGE_OP_NOT_ALLOWED" {
                malformed += 1;
            }
        }
        // invalid UTF-8
        let r_utf = c.send_raw(&[0xff, 0xfe, b'\n']);
        // deep nesting
        let deep = "[".repeat(5000) + &"]".repeat(5000);
        let r_deep = c.send(&deep);
        let r_ping = c.send(r#"{"id":"after","op":"ping"}"#);
        c.close();
        drop(c);
        let (execs, audits) = srv.finish();
        check!(
            "malformed lines rejected, server alive",
            malformed == 7 && code(&r_ping) == "OK" && execs == 1,
            format!("m={malformed} execs={execs}")
        );
        check!(
            "invalid UTF-8 rejected not executed",
            code(&r_utf) == "MALFORMED_INPUT",
            code(&r_utf)
        );
        check!(
            "deep nesting rejected not crash",
            code(&r_deep) == "MALFORMED_INPUT",
            code(&r_deep)
        );
        check!(
            "malformed audited",
            audits.iter().filter(|a| a["ok"] == false).count() >= 9,
            audits.len()
        );
    }
    {
        // oversize line with newline, then ping: secure = connection closed / ping not exec
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let _ = c.auth();
        let big = "A".repeat(MAX_LINE_BYTES + 100_000);
        let r1 = c.send(&big);
        let r2 = c.send(r#"{"id":"after-big","op":"ping"}"#);
        drop(c);
        let (execs, _) = srv.finish();
        check!(
            "oversize line closes conn, next cmd not exec",
            execs == 0 && code(&r2) != "OK",
            format!("r1={} r2={} execs={execs}", code(&r1), code(&r2))
        );
    }
    {
        // oversize without newline + embedded command (desync)
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let _ = c.auth();
        c.write_only(&vec![b'A'; MAX_LINE_BYTES + 50_000]);
        let r1 = c.read();
        c.write_only(b"\n{\"id\":\"embedded\",\"op\":\"ping\"}\n");
        let r2 = c.read();
        drop(c);
        let (execs, _) = srv.finish();
        check!(
            "oversize-no-newline desync embedded cmd not exec",
            execs == 0,
            format!("r1={} r2={} execs={execs}", code(&r1), code(&r2))
        );
    }
    {
        // oversize auth line rejected, next client fine
        let srv = start(Some(TOKEN), vec![], 2);
        let mut c = client(srv.addr);
        let big = "A".repeat(MAX_LINE_BYTES + 10_000);
        let r1 = c.send(&big);
        drop(c);
        let mut c = client(srv.addr);
        let r2 = c.auth();
        c.close();
        drop(c);
        let _ = srv.finish();
        check!(
            "oversize auth rejected, next client ok",
            code(&r1) == "BRIDGE_UNAUTHORIZED" && code(&r2) == "OK",
            format!("{} {}", code(&r1), code(&r2))
        );
    }

    // ---- rate / flood ----
    {
        // auth brute force: 12 wrong, then correct during lockout
        let srv = start(Some(TOKEN), vec![], 13);
        let mut codes = Vec::new();
        for _ in 0..12 {
            let mut c = client(srv.addr);
            codes.push(code(&c.send(r#"{"auth":"wrong"}"#)));
            drop(c);
        }
        let mut c = client(srv.addr);
        let after = c.auth();
        drop(c);
        let (_, audits) = srv.finish();
        let limited = codes
            .iter()
            .filter(|x| *x == "BRIDGE_RATE_LIMITED" || *x == "NONE")
            .count();
        check!(
            "auth brute-force rate-limited/lockout",
            limited >= 5 && code(&after) != "OK",
            format!("limited={limited} after={}", code(&after))
        );
        check!(
            "auth failures audited (brute)",
            audits.iter().filter(|a| a["ok"] == false).count() >= 5,
            audits.len()
        );
    }
    {
        // command flood in one connection
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let _ = c.auth();
        let mut ok = 0usize;
        for i in 0..1200 {
            match c.send(&format!(r#"{{"id":"f{i}","op":"ping"}}"#)) {
                Some(v) if v["ok"] == true => ok += 1,
                _ => break,
            }
        }
        drop(c);
        let (execs, _) = srv.finish();
        check!(
            "command flood capped <=1000/conn",
            execs <= 1000 && ok <= 1000,
            format!("ok={ok} execs={execs}")
        );
    }
    {
        // malformed flood
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let _ = c.auth();
        let mut answered = 0usize;
        for _ in 0..100 {
            if c.send("garbage").is_some() {
                answered += 1;
            } else {
                break;
            }
        }
        drop(c);
        let _ = srv.finish();
        check!(
            "malformed flood capped <=25 answered",
            answered <= 25,
            answered
        );
    }

    // ---- slow-loris / trickle ----
    {
        // unauthenticated idle client must not block legit peer >~1s
        let srv = start(Some(TOKEN), vec![], 2);
        let slow = client(srv.addr);
        slow.s
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        std::thread::sleep(Duration::from_millis(700)); // patched auth deadline 400ms
        let mut c = client(srv.addr);
        c.s.set_read_timeout(Some(Duration::from_millis(1500)))
            .unwrap();
        let r = c.auth();
        let blocked = code(&r) != "OK";
        drop(slow);
        if !blocked {
            c.close();
        }
        drop(c);
        let _ = srv.finish();
        check!(
            "idle unauth client does not block legit peer",
            !blocked,
            code(&r)
        );
    }
    {
        // trickle auth line byte-by-byte past deadline
        let srv = start(Some(TOKEN), vec![], 1);
        let mut c = client(srv.addr);
        let line = format!(r#"{{"auth":"{}"}}"#, TOKEN);
        for b in line.as_bytes().chunks(8) {
            c.write_only(b);
            std::thread::sleep(Duration::from_millis(150));
        }
        c.write_only(b"\n");
        let r = c.read();
        drop(c);
        let _ = srv.finish();
        check!(
            "trickle auth past deadline rejected",
            code(&r) != "OK",
            code(&r)
        );
    }

    // ---- audit log file / token file ----
    {
        let dir = std::env::temp_dir().join(format!("agent32-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXUS_HOME", &dir);
        // pre-existing world-readable audit file
        let audit_path = dir.join("bridge-audit.log");
        std::fs::write(&audit_path, "old\n").unwrap();
        std::fs::set_permissions(&audit_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let opened = open_audit_log();
        let mode = std::fs::metadata(&audit_path)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0);
        check!(
            "pre-existing 0644 audit file tightened to 0600",
            opened.is_ok() && mode == 0o600,
            format!("mode={mode:o}")
        );
        drop(opened);
        // symlink audit file
        let target = dir.join("target.log");
        std::fs::write(&target, "").unwrap();
        let _ = std::fs::remove_file(&audit_path);
        std::os::unix::fs::symlink(&target, &audit_path).unwrap();
        check!(
            "symlinked audit file refused",
            open_audit_log().is_err(),
            "append follows symlink"
        );
        std::env::remove_var("NEXUS_HOME");
        // token file perms + symlink + weak
        let tok = dir.join("tok");
        std::fs::write(&tok, TOKEN).unwrap();
        std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o644)).unwrap();
        check!(
            "0644 token file refused",
            load_token(Some(tok.to_str().unwrap())).is_err(),
            ""
        );
        std::fs::set_permissions(&tok, std::fs::Permissions::from_mode(0o600)).unwrap();
        check!(
            "0600 token file ok (value not printed)",
            load_token(Some(tok.to_str().unwrap())).is_ok(),
            ""
        );
        let link = dir.join("tok-link");
        std::os::unix::fs::symlink(&tok, &link).unwrap();
        check!(
            "symlinked token file refused",
            load_token(Some(link.to_str().unwrap())).is_err(),
            "metadata follows symlink"
        );
        std::fs::write(&tok, "a".repeat(48)).unwrap();
        check!(
            "weak token in file refused",
            load_token(Some(tok.to_str().unwrap())).is_err(),
            ""
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    let passed = results.iter().filter(|r| r.1).count();
    for (name, ok, detail) in &results {
        println!("{} {} {}", if *ok { "PASS" } else { "FAIL" }, name, detail);
    }
    println!(
        "ADVERSARIAL {}/{} pass, {} fail",
        passed,
        results.len(),
        results.len() - passed
    );
    assert_eq!(
        passed,
        results.len(),
        "secure-behaviour failures listed above"
    );
}
