use super::*;
use std::net::TcpListener;
use std::sync::mpsc;

// ---- loopback fixtures (fake data only)

struct Http {
    port: u16,
    state: Arc<Mutex<Value>>,
    fires: Arc<Mutex<Vec<(String, Instant)>>>,
}

fn http_fixture(state: Value) -> Http {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(state));
    let fires = Arc::new(Mutex::new(Vec::new()));
    let (st, fr) = (state.clone(), fires.clone());
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let (st, fr) = (st.clone(), fr.clone());
            std::thread::spawn(move || serve(&mut c, &st, &fr));
        }
    });
    Http { port, state, fires }
}

fn read_head(c: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..p]).to_string();
            return Some((head, buf[p + 4..].to_vec()));
        }
        match c.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

fn serve(c: &mut TcpStream, st: &Mutex<Value>, fr: &Mutex<Vec<(String, Instant)>>) {
    let _ = c.set_nodelay(true);
    let Some((head, mut rest)) = read_head(c) else {
        return;
    };
    let len = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
        })
        .unwrap_or(0);
    let mut chunk = [0u8; 2048];
    while rest.len() < len {
        match c.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => rest.extend_from_slice(&chunk[..n]),
        }
    }
    let arrival = Instant::now();
    let mut parts = head.lines().next().unwrap_or("").split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let body = match (method, path) {
        ("GET", "/time") => json!({"us": deadline::wall_ms() as i64 * 1000}).to_string(),
        ("GET", "/state") => st.lock().unwrap().to_string(),
        ("POST", p) if p.starts_with("/fire") => {
            fr.lock().unwrap().push((p.to_string(), arrival));
            "{\"ok\":true}".to_string()
        }
        _ => String::new(),
    };
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = c.write_all(resp.as_bytes());
}

/// Minimal WebSocket server: completes the RFC 6455 handshake and hands
/// each upgraded stream to the test, which writes frames itself.
fn ws_fixture() -> (u16, mpsc::Receiver<TcpStream>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let _ = c.set_nodelay(true);
            let Some((head, _)) = read_head(&mut c) else {
                continue;
            };
            let key = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_string())
                })
                .unwrap_or_default();
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                ws_accept(&key)
            );
            if c.write_all(resp.as_bytes()).is_ok() && tx.send(c).is_err() {
                return;
            }
        }
    });
    (port, rx)
}

fn server_frame(opcode: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn text(v: &str) -> Vec<u8> {
    server_frame(0x1, true, v.as_bytes())
}

fn plan_json(port: u16, at_ms: u64) -> Value {
    json!({
        "target": format!("http://127.0.0.1:{port}"),
        "atMs": at_ms,
        "marginMs": 5,
        "guardLeadMs": 40,
        "samples": 4,
        "primary": {
            "request": {"method":"POST","path":"/fire","body":{"seat":"12A"}},
            "guards": [{"path":"/state","field":"layout","equals":"v1"}]
        },
        "fallbacks": [{
            "request": {"method":"POST","path":"/fire-alt","body":{"seat":"12A"}},
            "guards": [{"path":"/state","field":"layout","equals":"v2"}]
        }]
    })
}

fn compile_plan(port: u16, lead_ms: u64) -> String {
    let p = plan_json(port, deadline::wall_ms() + lead_ms);
    let mut o = Map::new();
    o.insert("plan".into(), p);
    let r = deadline::op("deadline_compile", &o, 1000).unwrap();
    r["digest"].as_str().unwrap().to_string()
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn wait_done(reg: &Registry, id: &str, max: Duration) -> Value {
    let until = Instant::now() + max;
    loop {
        let v = reg.status(&args(json!({"armId": id}))).unwrap();
        if v["state"] != "pending" || Instant::now() >= until {
            return v;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn ws_trigger(port: u16) -> Value {
    json!({
        "kind": "ws",
        "url": format!("ws://127.0.0.1:{port}/feed"),
        "match": [{"field":"/type","equals":"signal"},{"field":"/seq","gte":10}]
    })
}

// ---- pure pieces

#[test]
fn websocket_accept_matches_rfc6455_example() {
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    assert_eq!(
        ws_accept("dGhlIHNhbXBsZSBub25jZQ=="),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn frame_parser_handles_partial_extended_and_rejects_masked() {
    let big = vec![b'x'; 300];
    let f = server_frame(0x1, true, &big);
    assert!(parse_frame(&f[..3]).unwrap().is_none());
    assert!(parse_frame(&f[..100]).unwrap().is_none());
    let (fr, used) = parse_frame(&f).unwrap().unwrap();
    assert_eq!(
        (fr.fin, fr.opcode, fr.payload.len(), used),
        (true, 1, 300, 304)
    );
    let masked = [0x81, 0x81, 1, 2, 3, 4, b'a' ^ 1];
    assert_eq!(parse_frame(&masked).unwrap_err().code, "TRIGGER_PROTOCOL");
    let mut huge = vec![0x81, 127];
    huge.extend_from_slice(&(1u64 << 40).to_be_bytes());
    assert_eq!(parse_frame(&huge).unwrap_err().code, "TRIGGER_PROTOCOL");
    let cf = client_frame(0xA, b"hi").unwrap();
    assert_eq!(cf[0], 0x8A);
    assert_eq!(cf[1], 0x82);
}

#[test]
fn predicate_clauses_all_must_hold() {
    let Trigger::Ws(t) = parse_trigger(Some(&ws_trigger(9))).unwrap() else {
        panic!("expected ws")
    };
    assert!(frame_matches(&t.clauses, br#"{"type":"signal","seq":12}"#));
    assert!(!frame_matches(&t.clauses, br#"{"type":"signal","seq":3}"#));
    assert!(!frame_matches(&t.clauses, br#"{"type":"tick","seq":12}"#));
    assert!(!frame_matches(&t.clauses, br#"{"type":"signal"}"#));
    assert!(!frame_matches(&t.clauses, b"not json"));
}

#[test]
fn trigger_validation_is_loopback_only_and_strict() {
    assert_eq!(parse_trigger(None).unwrap(), Trigger::Clock);
    assert_eq!(
        parse_trigger(Some(&json!({"kind":"clock"}))).unwrap(),
        Trigger::Clock
    );
    let bad = |v: Value| parse_trigger(Some(&v)).unwrap_err().code;
    let m = json!([{"field":"type","equals":"x"}]);
    assert_eq!(
        bad(json!({"kind":"ws","url":"ws://10.0.0.5:80/f","match":m})),
        "TARGET_NOT_LOOPBACK"
    );
    assert_eq!(
        bad(json!({"kind":"ws","url":"ws://example.com/f","match":m})),
        "TARGET_NOT_LOOPBACK"
    );
    assert_eq!(
        bad(json!({"kind":"ws","url":"wss://127.0.0.1:9/f","match":m})),
        "TARGET_NOT_LOOPBACK"
    );
    assert_eq!(
        bad(json!({"kind":"ws","url":"ws://u:p@127.0.0.1:9/f","match":m})),
        "INVALID_URL"
    );
    assert_eq!(
        bad(json!({"kind":"ws","url":"ws://127.0.0.1:9/f","match":[]})),
        "MALFORMED_INPUT"
    );
    assert_eq!(
        bad(
            json!({"kind":"ws","url":"ws://127.0.0.1:9/f","match":[{"field":"a","equals":1,"gte":2}]})
        ),
        "MALFORMED_INPUT"
    );
    assert_eq!(
        bad(json!({"kind":"ws","url":"ws://127.0.0.1:9/f","match":[{"field":"a","gte":"x"}]})),
        "MALFORMED_INPUT"
    );
    assert_eq!(bad(json!({"kind":"cron"})), "MALFORMED_INPUT");
    assert_eq!(
        bad(json!({"kind":"ws","url":"ws://127.0.0.1:9/f","match":m,"x":1})),
        "MALFORMED_INPUT"
    );
    assert!(parse_trigger(Some(
        &json!({"kind":"ws","url":"ws://[::1]:9/f?s=1","match":m})
    ))
    .is_ok());
}

// ---- clock arms (non-blocking)

#[test]
fn arm_returns_immediately_then_fires_once_at_t() {
    let h = http_fixture(json!({"layout":"v1"}));
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 400);
    let t0 = Instant::now();
    let a = reg.arm(&args(json!({"digest": digest}))).unwrap();
    assert!(t0.elapsed() < Duration::from_millis(100), "arm blocked");
    assert_eq!(a["state"], "pending");
    assert_eq!(a["trigger"], "clock");
    let id = a["armId"].as_str().unwrap().to_string();
    assert_eq!(
        reg.status(&args(json!({"armId": id}))).unwrap()["state"],
        "pending"
    );
    let v = wait_done(&reg, &id, Duration::from_secs(10));
    assert_eq!(v["state"], "fired", "{v}");
    assert_eq!(v["path"], "primary");
    assert!(v.get("lateUs").is_some() && v.get("offsetMs").is_some());
    assert_eq!(v["modelCalls"], 0);
    let fires = h.fires.lock().unwrap().clone();
    assert_eq!(fires.len(), 1, "exactly one effect");
    assert_eq!(fires[0].0, "/fire");
    // Cancel after fire reports the fired state, not a cancel.
    let c = reg.cancel(&args(json!({"armId": id}))).unwrap();
    assert_eq!(
        (c["state"].as_str(), c["cancelled"].as_bool()),
        (Some("fired"), Some(false))
    );
}

#[test]
fn cancel_before_t_has_zero_effects() {
    let h = http_fixture(json!({"layout":"v1"}));
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 500);
    let a = reg.arm(&args(json!({"digest": digest}))).unwrap();
    let id = a["armId"].as_str().unwrap().to_string();
    std::thread::sleep(Duration::from_millis(100));
    let c = reg.cancel(&args(json!({"armId": id}))).unwrap();
    assert_eq!(c["state"], "cancelled", "{c}");
    assert_eq!(c["cancelled"], true);
    std::thread::sleep(Duration::from_millis(700));
    assert!(h.fires.lock().unwrap().is_empty(), "cancelled arm fired");
    assert_eq!(
        reg.status(&args(json!({"armId": id}))).unwrap()["state"],
        "cancelled"
    );
}

#[test]
fn clock_arm_guard_failure_fires_nothing() {
    let h = http_fixture(json!({"layout":"v9"}));
    let reg = Registry::new(4);
    let a = reg
        .arm(&args(json!({"digest": compile_plan(h.port, 300)})))
        .unwrap();
    let v = wait_done(&reg, a["armId"].as_str().unwrap(), Duration::from_secs(10));
    assert_eq!(v["state"], "guard_failed", "{v}");
    assert_eq!(v["error"]["code"], "GUARD_FAILED");
    assert!(h.fires.lock().unwrap().is_empty());
}

#[test]
fn arm_is_bounded_and_validates_inputs() {
    let h = http_fixture(json!({"layout":"v1"}));
    let reg = Registry::new(3);
    let digest = compile_plan(h.port, 60_000);
    let ids: Vec<String> = (0..3)
        .map(|_| {
            reg.arm(&args(json!({"digest": digest}))).unwrap()["armId"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    let e = reg.arm(&args(json!({"digest": digest}))).unwrap_err();
    assert_eq!(e.code, "DEADLINE_ARM_LIMIT");
    for id in &ids {
        assert_eq!(
            reg.cancel(&args(json!({"armId": id}))).unwrap()["cancelled"],
            true
        );
    }
    // A slot frees once the others are cancelled.
    let id = reg.arm(&args(json!({"digest": digest}))).unwrap()["armId"]
        .as_str()
        .unwrap()
        .to_string();
    reg.cancel(&args(json!({"armId": id}))).unwrap();
    assert_eq!(
        reg.arm(&args(json!({"digest": "nope"}))).unwrap_err().code,
        "DEADLINE_PLAN_NOT_FOUND"
    );
    assert_eq!(reg.arm(&args(json!({}))).unwrap_err().code, "MISSING_PARAM");
    assert_eq!(
        reg.status(&args(json!({"armId": "arm-0-x"})))
            .unwrap_err()
            .code,
        "DEADLINE_ARM_NOT_FOUND"
    );
    assert_eq!(
        op("deadline_bogus", &Map::new()).unwrap_err().code,
        "UNSUPPORTED_OP"
    );
    assert!(h.fires.lock().unwrap().is_empty());
}

// ---- wire-first trigger

#[test]
fn ws_trigger_skips_decoys_and_fires_on_match_through_the_guard() {
    let h = http_fixture(json!({"layout":"v1"}));
    let (wport, conns) = ws_fixture();
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 20_000);
    let a = reg
        .arm(&args(
            json!({"digest": digest, "trigger": ws_trigger(wport)}),
        ))
        .unwrap();
    assert_eq!(a["trigger"], "ws");
    let id = a["armId"].as_str().unwrap().to_string();
    let mut s = conns.recv_timeout(Duration::from_secs(5)).unwrap();
    s.write_all(&text("not json")).unwrap();
    s.write_all(&text(r#"{"type":"tick","seq":50}"#)).unwrap();
    s.write_all(&text(r#"{"type":"signal","seq":3}"#)).unwrap(); // stale seq decoy
    s.write_all(&server_frame(0x9, true, b"p")).unwrap(); // ping
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        reg.status(&args(json!({"armId": id}))).unwrap()["state"],
        "pending"
    );
    assert!(h.fires.lock().unwrap().is_empty(), "decoy fired");
    // Fragmented matching message.
    s.write_all(&server_frame(0x1, false, br#"{"type":"sig"#))
        .unwrap();
    s.write_all(&server_frame(0x0, true, br#"nal","seq":11}"#))
        .unwrap();
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["state"], "fired", "{v}");
    assert_eq!(v["trigger"], "ws");
    assert_eq!(v["framesSeen"], 4);
    assert!(v["triggerLatencyUs"].as_i64().unwrap() >= 0);
    assert_eq!(h.fires.lock().unwrap().len(), 1);
}

#[test]
fn ws_trigger_guard_failure_and_cancel_fire_nothing() {
    let h = http_fixture(json!({"layout":"v9"}));
    let (wport, conns) = ws_fixture();
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 20_000);
    let arm = || {
        reg.arm(&args(
            json!({"digest": digest, "trigger": ws_trigger(wport)}),
        ))
        .unwrap()["armId"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let id = arm();
    let mut s = conns.recv_timeout(Duration::from_secs(5)).unwrap();
    s.write_all(&text(r#"{"type":"signal","seq":99}"#)).unwrap();
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["state"], "guard_failed", "{v}");

    *h.state.lock().unwrap() = json!({"layout":"v1"});
    let id = arm();
    let mut s = conns.recv_timeout(Duration::from_secs(5)).unwrap();
    let c = reg.cancel(&args(json!({"armId": id}))).unwrap();
    assert_eq!(c["state"], "cancelled", "{c}");
    let _ = s.write_all(&text(r#"{"type":"signal","seq":99}"#));
    std::thread::sleep(Duration::from_millis(150));
    assert!(h.fires.lock().unwrap().is_empty());
}

#[test]
fn ws_trigger_window_elapses_as_missed() {
    let h = http_fixture(json!({"layout":"v1"}));
    let (wport, conns) = ws_fixture();
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 250);
    let id = reg
        .arm(&args(
            json!({"digest": digest, "trigger": ws_trigger(wport)}),
        ))
        .unwrap()["armId"]
        .as_str()
        .unwrap()
        .to_string();
    let _s = conns.recv_timeout(Duration::from_secs(5)).unwrap();
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["state"], "missed", "{v}");
    assert_eq!(v["error"]["code"], "TRIGGER_WINDOW_ELAPSED");
    assert!(h.fires.lock().unwrap().is_empty());
}

#[test]
fn ws_trigger_latency_p50_over_50_runs() {
    let h = http_fixture(json!({"layout":"v1"}));
    let (wport, conns) = ws_fixture();
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 120_000);
    let mut client_us = Vec::new();
    let mut e2e_us = Vec::new();
    for i in 0..50 {
        let id = reg
            .arm(&args(
                json!({"digest": digest, "trigger": ws_trigger(wport)}),
            ))
            .unwrap()["armId"]
            .as_str()
            .unwrap()
            .to_string();
        let mut s = conns.recv_timeout(Duration::from_secs(5)).unwrap();
        s.write_all(&text(r#"{"type":"tick","seq":1}"#)).unwrap();
        let sent = Instant::now();
        s.write_all(&text(r#"{"type":"signal","seq":42}"#)).unwrap();
        let v = wait_done(&reg, &id, Duration::from_secs(5));
        assert_eq!(v["state"], "fired", "run {i}: {v}");
        client_us.push(v["triggerLatencyUs"].as_i64().unwrap());
        let fires = h.fires.lock().unwrap();
        assert_eq!(fires.len(), i + 1);
        e2e_us.push(fires[i].1.duration_since(sent).as_micros() as i64);
    }
    client_us.sort_unstable();
    e2e_us.sort_unstable();
    let (p50, p95) = (client_us[25], client_us[47]);
    eprintln!(
        "wire-first trigger latency over 50 runs: frame-arrival->fire-write p50={p50}us p95={p95}us; \
         server frame-send->fire-arrival p50={}us p95={}us (includes live guard GET)",
        e2e_us[25], e2e_us[47]
    );
    assert!(p50 < 50_000, "p50 {p50}us too slow");
}

// ---- HTTP-stream triggers (sse / ndjson)

/// Minimal HTTP streaming server: reads the GET head, sends a 200 head
/// (chunked or close-delimited) and hands the stream plus the request
/// head to the test, which writes the body itself.
fn stream_fixture(
    content_type: &'static str,
    chunked: bool,
) -> (u16, mpsc::Receiver<(TcpStream, String)>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { continue };
            let _ = c.set_nodelay(true);
            let Some((head, _)) = read_head(&mut c) else {
                continue;
            };
            let te = if chunked {
                "Transfer-Encoding: chunked\r\n"
            } else {
                "Connection: close\r\n"
            };
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n{te}\r\n");
            if c.write_all(resp.as_bytes()).is_ok() && tx.send((c, head)).is_err() {
                return;
            }
        }
    });
    (port, rx)
}

fn chunk(b: &str) -> Vec<u8> {
    let mut out = format!("{:x}\r\n", b.len()).into_bytes();
    out.extend_from_slice(b.as_bytes());
    out.extend_from_slice(b"\r\n");
    out
}

fn stream_trigger(kind: &str, port: u16) -> Value {
    json!({
        "kind": kind,
        "url": format!("http://127.0.0.1:{port}/feed"),
        "match": [{"field":"/type","equals":"signal"},{"field":"/seq","gte":10}]
    })
}

fn arm_id(reg: &Registry, digest: &str, trigger: Value) -> String {
    reg.arm(&args(json!({"digest": digest, "trigger": trigger})))
        .unwrap()["armId"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn stream_trigger_validation_is_loopback_only_and_strict() {
    let m = json!([{"field":"type","equals":"x"}]);
    for kind in ["sse", "ndjson"] {
        let ok = |u: &str| parse_trigger(Some(&json!({"kind":kind,"url":u,"match":m}))).unwrap();
        assert_eq!(ok("http://127.0.0.1:9/f").kind(), kind);
        assert_eq!(ok("http://[::1]:9/f?s=1").kind(), kind);
        let bad = |v: Value| parse_trigger(Some(&v)).unwrap_err().code;
        for (u, code) in [
            ("http://10.0.0.5:80/f", "TARGET_NOT_LOOPBACK"),
            ("http://example.com/f", "TARGET_NOT_LOOPBACK"),
            ("https://127.0.0.1:9/f", "TARGET_NOT_LOOPBACK"),
            ("ws://127.0.0.1:9/f", "TARGET_NOT_LOOPBACK"),
            ("http://u:p@127.0.0.1:9/f", "INVALID_URL"),
        ] {
            assert_eq!(bad(json!({"kind":kind,"url":u,"match":m})), code, "{u}");
        }
        assert_eq!(bad(json!({"kind":kind,"match":m})), "MISSING_PARAM");
        assert_eq!(
            bad(json!({"kind":kind,"url":"http://127.0.0.1:9/f","match":[]})),
            "MALFORMED_INPUT"
        );
    }
    // ws keeps refusing http:// URLs.
    assert_eq!(
        parse_trigger(Some(
            &json!({"kind":"ws","url":"http://127.0.0.1:9/f","match":m})
        ))
        .unwrap_err()
        .code,
        "TARGET_NOT_LOOPBACK"
    );
}

#[test]
fn dechunker_handles_split_sizes_extensions_and_rejects_garbage() {
    let mut d = Dechunk::default();
    let (mut raw, mut out) = (Vec::new(), Vec::new());
    for piece in [
        &b"5;ext=1\r\nhel"[..],
        b"lo\r\n6\r",
        b"\n worl",
        b"d\r\n0\r\n\r\n",
    ] {
        raw.extend_from_slice(piece);
        let done = d.feed(&mut raw, &mut out).unwrap();
        assert_eq!(done, piece.ends_with(b"0\r\n\r\n"));
    }
    assert_eq!(out, b"hello world");
    let bad = |input: &[u8]| {
        let mut raw = input.to_vec();
        Dechunk::default()
            .feed(&mut raw, &mut Vec::new())
            .unwrap_err()
            .code
    };
    assert_eq!(bad(b"zz\r\n"), "TRIGGER_PROTOCOL");
    assert_eq!(bad(b"3\r\nabcXX"), "TRIGGER_PROTOCOL");
    assert_eq!(bad(b"123456789\r\n"), "TRIGGER_PROTOCOL");
    assert_eq!(bad(&[b'1'; 200]), "TRIGGER_PROTOCOL");
}

#[test]
fn line_decoder_frames_sse_events_and_ndjson_lines() {
    let mut sse = LineDecoder::new(StreamFormat::Sse);
    sse.body.extend_from_slice(
        b": c\r\nevent: x\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata:2\n\ndata: 3\n",
    );
    assert_eq!(sse.next_message().unwrap().unwrap(), b"{\"a\":\n1}");
    assert_eq!(sse.next_message().unwrap().unwrap(), b"2");
    assert_eq!(sse.next_message().unwrap(), None, "event not finished");
    sse.body.extend_from_slice(b"\n");
    assert_eq!(sse.next_message().unwrap().unwrap(), b"3");

    let mut nd = LineDecoder::new(StreamFormat::Ndjson);
    nd.body.extend_from_slice(b"{\"a\":1}\r\n\n  \n{\"b\"");
    assert_eq!(nd.next_message().unwrap().unwrap(), b"{\"a\":1}");
    assert_eq!(nd.next_message().unwrap(), None);
    nd.body.extend_from_slice(b":2}\n");
    assert_eq!(nd.next_message().unwrap().unwrap(), b"{\"b\":2}");

    let mut long = LineDecoder::new(StreamFormat::Ndjson);
    long.body = vec![b'x'; MAX_STREAM_LINE + 1];
    assert_eq!(long.next_message().unwrap_err().code, "TRIGGER_PROTOCOL");
}

#[test]
fn sse_trigger_skips_decoys_and_fires_once_through_the_guard() {
    let h = http_fixture(json!({"layout":"v1"}));
    let (port, conns) = stream_fixture("text/event-stream", true);
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 20_000);
    let a = reg
        .arm(&args(
            json!({"digest": digest, "trigger": stream_trigger("sse", port)}),
        ))
        .unwrap();
    assert_eq!(a["trigger"], "sse");
    let id = a["armId"].as_str().unwrap().to_string();
    let (mut s, head) = conns.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(head.starts_with("GET /feed HTTP/1.1"), "{head}");
    assert!(head.contains("Accept: text/event-stream"), "{head}");
    for b in [
        ": keepalive\n\n",
        "data: not json\n\n",
        "data: {\"type\":\"tick\",\"seq\":50}\n\n",
        "event: m\ndata: {\"type\":\"signal\",\"seq\":3}\n\n",
    ] {
        s.write_all(&chunk(b)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        reg.status(&args(json!({"armId": id}))).unwrap()["state"],
        "pending"
    );
    assert!(h.fires.lock().unwrap().is_empty(), "decoy fired");
    // Matching event split across chunks and lines.
    s.write_all(&chunk("data: {\"type\":\"sig")).unwrap();
    s.write_all(&chunk("nal\",\"seq\":11}\n")).unwrap();
    s.write_all(&chunk("\ndata: {\"type\":\"signal\",\"seq\":12}\n\n"))
        .unwrap();
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["state"], "fired", "{v}");
    assert_eq!(v["trigger"], "sse");
    assert_eq!(v["framesSeen"], 4);
    assert!(v["triggerLatencyUs"].as_i64().unwrap() >= 0);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(h.fires.lock().unwrap().len(), 1, "fired more than once");
}

#[test]
fn ndjson_trigger_fires_on_match_close_delimited_and_chunked() {
    for chunked in [false, true] {
        let h = http_fixture(json!({"layout":"v1"}));
        let (port, conns) = stream_fixture("application/x-ndjson", chunked);
        let reg = Registry::new(4);
        let digest = compile_plan(h.port, 20_000);
        let id = arm_id(&reg, &digest, stream_trigger("ndjson", port));
        let (mut s, head) = conns.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(head.contains("Accept: application/x-ndjson"), "{head}");
        let send = |s: &mut TcpStream, b: &str| {
            let bytes = if chunked {
                chunk(b)
            } else {
                b.as_bytes().to_vec()
            };
            s.write_all(&bytes).unwrap();
        };
        send(&mut s, "{\"type\":\"tick\",\"seq\":50}\ngarbage\n");
        send(
            &mut s,
            "{\"type\":\"signal\",\"seq\":2}\n{\"type\":\"signal\",",
        );
        std::thread::sleep(Duration::from_millis(80));
        assert!(h.fires.lock().unwrap().is_empty(), "decoy fired");
        send(&mut s, "\"seq\":12}\n{\"type\":\"signal\",\"seq\":13}\n");
        let v = wait_done(&reg, &id, Duration::from_secs(5));
        assert_eq!(v["state"], "fired", "chunked={chunked}: {v}");
        assert_eq!(v["trigger"], "ndjson");
        assert_eq!(v["framesSeen"], 4);
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(h.fires.lock().unwrap().len(), 1);
    }
}

#[test]
fn stream_trigger_missed_closed_and_bad_streams_fire_nothing() {
    let h = http_fixture(json!({"layout":"v1"}));
    let reg = Registry::new(4);
    // Window elapses -> missed.
    let (port, conns) = stream_fixture("text/event-stream", true);
    let id = arm_id(
        &reg,
        &compile_plan(h.port, 250),
        stream_trigger("sse", port),
    );
    let _s = conns.recv_timeout(Duration::from_secs(5)).unwrap();
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["state"], "missed", "{v}");
    assert_eq!(v["error"]["code"], "TRIGGER_WINDOW_ELAPSED");

    let digest = compile_plan(h.port, 20_000);
    // Terminal chunk before any match -> stream closed.
    let id = arm_id(&reg, &digest, stream_trigger("sse", port));
    let (mut s, _) = conns.recv_timeout(Duration::from_secs(5)).unwrap();
    s.write_all(b"0\r\n\r\n").unwrap();
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["error"]["code"], "TRIGGER_STREAM_CLOSED", "{v}");
    // SSE endpoint that is not text/event-stream fails closed.
    let (jport, jconns) = stream_fixture("application/json", true);
    let id = arm_id(&reg, &digest, stream_trigger("sse", jport));
    let _s = jconns.recv_timeout(Duration::from_secs(5)).unwrap();
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["error"]["code"], "TRIGGER_HANDSHAKE_FAILED", "{v}");
    // Over-long line is a protocol error, not a match.
    let (nport, nconns) = stream_fixture("application/x-ndjson", false);
    let id = arm_id(&reg, &digest, stream_trigger("ndjson", nport));
    let (mut s, _) = nconns.recv_timeout(Duration::from_secs(5)).unwrap();
    let _ = s.write_all(&vec![b'{'; MAX_STREAM_LINE + 10]);
    let v = wait_done(&reg, &id, Duration::from_secs(5));
    assert_eq!(v["error"]["code"], "TRIGGER_PROTOCOL", "{v}");
    assert!(h.fires.lock().unwrap().is_empty());
}

fn pct(v: &mut [i64]) -> (i64, i64) {
    v.sort_unstable();
    (v[v.len() / 2], v[v.len() * 95 / 100 - 1])
}

/// Frame->fire latency for every wire trigger kind, 50 runs each.
/// Run: `cargo test --release --locked --bin nexus trigger_latency_bench -- --ignored --nocapture`
#[test]
#[ignore = "bench; run in release with --ignored --nocapture"]
fn trigger_latency_bench_ws_sse_ndjson() {
    let h = http_fixture(json!({"layout":"v1"}));
    let reg = Registry::new(4);
    let digest = compile_plan(h.port, 600_000);
    let (wport, wconns) = ws_fixture();
    let (sport, sconns) = stream_fixture("text/event-stream", true);
    let (nport, nconns) = stream_fixture("application/x-ndjson", true);
    for kind in ["ws", "sse", "ndjson"] {
        let (mut client_us, mut e2e_us) = (Vec::new(), Vec::new());
        for i in 0..50 {
            let (trigger, mut s) = match kind {
                "ws" => {
                    let id = arm_id(&reg, &digest, ws_trigger(wport));
                    (id, wconns.recv_timeout(Duration::from_secs(5)).unwrap())
                }
                "sse" => {
                    let id = arm_id(&reg, &digest, stream_trigger("sse", sport));
                    (id, sconns.recv_timeout(Duration::from_secs(5)).unwrap().0)
                }
                _ => {
                    let id = arm_id(&reg, &digest, stream_trigger("ndjson", nport));
                    (id, nconns.recv_timeout(Duration::from_secs(5)).unwrap().0)
                }
            };
            let (decoy, hit) = match kind {
                "ws" => (
                    text(r#"{"type":"tick","seq":1}"#),
                    text(r#"{"type":"signal","seq":42}"#),
                ),
                "sse" => (
                    chunk("data: {\"type\":\"tick\",\"seq\":1}\n\n"),
                    chunk("data: {\"type\":\"signal\",\"seq\":42}\n\n"),
                ),
                _ => (
                    chunk("{\"type\":\"tick\",\"seq\":1}\n"),
                    chunk("{\"type\":\"signal\",\"seq\":42}\n"),
                ),
            };
            s.write_all(&decoy).unwrap();
            let before = h.fires.lock().unwrap().len();
            let sent = Instant::now();
            s.write_all(&hit).unwrap();
            let v = wait_done(&reg, &trigger, Duration::from_secs(5));
            assert_eq!(v["state"], "fired", "{kind} run {i}: {v}");
            client_us.push(v["triggerLatencyUs"].as_i64().unwrap());
            let fires = h.fires.lock().unwrap();
            assert_eq!(fires.len(), before + 1);
            e2e_us.push(fires[before].1.duration_since(sent).as_micros() as i64);
        }
        let (c50, c95) = pct(&mut client_us);
        let (e50, e95) = pct(&mut e2e_us);
        eprintln!(
            "BENCH trigger={kind} runs=50 frame-arrival->fire-write p50={c50}us p95={c95}us; \
             server send->fire-arrival p50={e50}us p95={e95}us (incl. live guard GET)"
        );
        assert!(c50 < 50_000, "{kind} p50 {c50}us too slow");
    }
}
