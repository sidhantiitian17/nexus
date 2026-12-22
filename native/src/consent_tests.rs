// Tests for consent.rs (BET1-CONSENT-01). Included from consent.rs via
// `#[cfg(test)] #[path = "consent_tests.rs"] mod tests;`.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect()
}

fn canon(method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> CanonicalRequest {
    CanonicalRequest::new(method, url, &h(headers), &[], body.to_vec())
        .unwrap()
        .0
}

fn form_post(url: &str, body: &str) -> CanonicalRequest {
    canon(
        "POST",
        url,
        &[("Content-Type", "application/x-www-form-urlencoded")],
        body.as_bytes(),
    )
}

const T0: u64 = 1_700_000_000_000;

// ---------- canonical request + digest ----------

#[test]
fn digest_is_stable_and_header_order_independent() {
    let a = canon(
        "post",
        "http://shop.test/order",
        &[("Content-Type", "application/json"), ("X-Amount", "5")],
        b"{\"a\":1}",
    );
    let b = CanonicalRequest::new(
        "POST",
        "http://shop.test/order",
        &h(&[("x-amount", "5"), ("content-type", "application/json")]),
        &["X-Amount".to_string()],
        b"{\"a\":1}".to_vec(),
    )
    .unwrap()
    .0;
    let a2 = CanonicalRequest::new(
        "post",
        "http://shop.test/order",
        &h(&[("Content-Type", "application/json"), ("X-Amount", "5")]),
        &["x-amount".to_string()],
        b"{\"a\":1}".to_vec(),
    )
    .unwrap()
    .0;
    assert_eq!(a2.digest(), b.digest());
    assert_eq!(a.digest(), a.clone().digest());
    assert_eq!(a.digest().len(), 64);
    // a did not bind x-amount, so it differs from b.
    assert_ne!(a.digest(), b.digest());
}

#[test]
fn digest_changes_on_any_meaningful_byte() {
    let base = canon(
        "POST",
        "http://shop.test/order?x=1",
        &[("Content-Type", "application/json")],
        b"{\"amount\":100}",
    );
    let d = base.digest();
    let variants = [
        canon(
            "PUT",
            "http://shop.test/order?x=1",
            &[("Content-Type", "application/json")],
            b"{\"amount\":100}",
        ),
        canon(
            "POST",
            "http://shop.test/order?x=2",
            &[("Content-Type", "application/json")],
            b"{\"amount\":100}",
        ),
        canon(
            "POST",
            "http://shop.test/orders?x=1",
            &[("Content-Type", "application/json")],
            b"{\"amount\":100}",
        ),
        canon(
            "POST",
            "http://evil.test/order?x=1",
            &[("Content-Type", "application/json")],
            b"{\"amount\":100}",
        ),
        canon(
            "POST",
            "http://shop.test/order?x=1",
            &[("Content-Type", "text/plain")],
            b"{\"amount\":100}",
        ),
        canon(
            "POST",
            "http://shop.test/order?x=1",
            &[("Content-Type", "application/json")],
            b"{\"amount\":1000}",
        ),
        canon(
            "POST",
            "http://shop.test/order?x=1",
            &[("Content-Type", "application/json")],
            b"{\"amount\":100} ",
        ),
    ];
    for v in &variants {
        assert_ne!(v.digest(), d, "{v:?}");
    }
}

#[test]
fn length_prefix_removes_boundary_ambiguity() {
    // Moving a byte between header value and body must not collide.
    let a = canon("POST", "http://a.test/", &[("content-type", "ab")], b"c");
    let b = canon("POST", "http://a.test/", &[("content-type", "a")], b"bc");
    assert_ne!(a.digest(), b.digest());
}

#[test]
fn url_is_normalized_but_path_and_query_kept() {
    let a = canon("GET", "HTTP://Shop.TEST:80/A/b?Q=1&r=%20#frag", &[], b"");
    assert_eq!(a.url, "http://shop.test/A/b?Q=1&r=%20");
    let b = canon("GET", "http://shop.test/A/b?Q=1&r=%20", &[], b"");
    assert_eq!(a.digest(), b.digest());
    let c = canon("GET", "https://shop.test:443/", &[], b"");
    assert_eq!(c.url, "https://shop.test/");
    let d = canon("GET", "http://shop.test:8080/", &[], b"");
    assert_eq!(d.url, "http://shop.test:8080/");
}

#[test]
fn bad_inputs_are_refused() {
    let r = |m: &str, u: &str, hs: &[(&str, &str)], bind: &[&str]| {
        CanonicalRequest::new(
            m,
            u,
            &h(hs),
            &bind.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            vec![],
        )
        .unwrap_err()
    };
    assert_eq!(r("PO ST", "http://a.test/", &[], &[]), "CONSENT_BAD_METHOD");
    assert_eq!(r("", "http://a.test/", &[], &[]), "CONSENT_BAD_METHOD");
    assert_eq!(r("POST", "ftp://a.test/", &[], &[]), "CONSENT_BAD_URL");
    assert_eq!(r("POST", "not a url", &[], &[]), "CONSENT_BAD_URL");
    assert_eq!(r("POST", "http://u:p@a.test/", &[], &[]), "CONSENT_BAD_URL");
    assert_eq!(
        r(
            "POST",
            "http://a.test/",
            &[("content-type", "a\r\nX: y")],
            &[]
        ),
        "CONSENT_BAD_HEADER"
    );
    assert_eq!(
        r("POST", "http://a.test/", &[("bad name", "v")], &[]),
        "CONSENT_BAD_HEADER"
    );
    assert_eq!(
        r(
            "POST",
            "http://a.test/",
            &[("Content-Type", "a"), ("content-type", "b")],
            &[]
        ),
        "CONSENT_DUPLICATE_HEADER"
    );
    assert_eq!(
        r("POST", "http://a.test/", &[], &["Host"]),
        "CONSENT_HEADER_FORBIDDEN"
    );
    assert_eq!(
        r("POST", "http://a.test/", &[], &["Transfer-Encoding"]),
        "CONSENT_HEADER_FORBIDDEN"
    );
}

#[test]
fn unbound_headers_are_dropped_and_reported() {
    let (c, dropped) = CanonicalRequest::new(
        "POST",
        "http://a.test/",
        &h(&[
            ("Content-Type", "application/json"),
            ("X-HTTP-Method-Override", "DELETE"),
            ("Cookie", "s=1"),
        ]),
        &[],
        b"{}".to_vec(),
    )
    .unwrap();
    assert_eq!(
        c.headers,
        vec![("content-type".to_string(), "application/json".to_string())]
    );
    assert_eq!(dropped, vec!["cookie", "x-http-method-override"]);
}

// ---------- decode ----------

fn names_values(d: &Decoded) -> Vec<(String, String, String)> {
    d.fields
        .iter()
        .map(|f| (f.source.to_string(), f.name.clone(), f.value.clone()))
        .collect()
}

#[test]
fn decodes_form_and_query() {
    let c = form_post(
        "http://shop.test/pay?order=77&note=a%20b",
        "to=alice&amount=10.50&memo=hi+there&to=bob",
    );
    let d = decode_fields(&c);
    assert!(!d.opaque);
    assert_eq!(
        names_values(&d),
        vec![
            ("query".into(), "order".into(), "77".into()),
            ("query".into(), "note".into(), "a b".into()),
            (
                "header".into(),
                "content-type".into(),
                "application/x-www-form-urlencoded".into()
            ),
            ("form".into(), "to".into(), "alice".into()),
            ("form".into(), "amount".into(), "10.50".into()),
            ("form".into(), "memo".into(), "hi there".into()),
            ("form".into(), "to".into(), "bob".into()),
        ]
    );
}

#[test]
fn decodes_nested_json_to_dotted_paths() {
    let c = canon(
        "POST",
        "http://shop.test/api",
        &[("Content-Type", "application/json; charset=utf-8")],
        br#"{"payee":{"name":"Ann","iban":"XX00"},"items":[{"sku":"a","qty":2}],"amount":12,"ok":true,"n":null,"a.b":"dot","e":{}}"#,
    );
    let d = decode_fields(&c);
    assert!(!d.opaque, "{:?}", d.opaque_reason);
    let body: Vec<(String, String)> = d
        .fields
        .iter()
        .filter(|f| f.source == "json")
        .map(|f| (f.name.clone(), f.value.clone()))
        .collect();
    for want in [
        ("payee.name", "Ann"),
        ("payee.iban", "XX00"),
        ("items[0].sku", "a"),
        ("items[0].qty", "2"),
        ("amount", "12"),
        ("ok", "true"),
        ("n", "null"),
        ("[\"a.b\"]", "dot"),
        ("e", "{}"),
    ] {
        assert!(
            body.contains(&(want.0.to_string(), want.1.to_string())),
            "missing {want:?} in {body:?}"
        );
    }
    // Top-level array (e.g. GraphQL batch) shows every element.
    let g = canon(
        "POST",
        "http://shop.test/graphql",
        &[("Content-Type", "application/graphql-response+json")],
        br#"[{"query":"a"},{"query":"b"}]"#,
    );
    let gd = decode_fields(&g);
    assert!(!gd.opaque);
    let names: Vec<&str> = gd
        .fields
        .iter()
        .filter(|f| f.source == "json")
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, vec!["[0].query", "[1].query"]);
}

#[test]
fn ambiguous_or_unknown_bodies_are_opaque() {
    let cases: Vec<(CanonicalRequest, &str)> = vec![
        (
            canon(
                "POST",
                "http://a.test/",
                &[("Content-Type", "application/json")],
                br#"{"amount":1,"amount":1000}"#,
            ),
            "json_duplicate_or_invalid",
        ),
        (
            canon(
                "POST",
                "http://a.test/",
                &[("Content-Type", "application/json")],
                b"{not json",
            ),
            "json_duplicate_or_invalid",
        ),
        (
            canon(
                "POST",
                "http://a.test/",
                &[("Content-Type", "application/octet-stream")],
                &[0, 159, 146, 150],
            ),
            "unsupported_content_type",
        ),
        (
            canon("POST", "http://a.test/", &[], b"amount=5"),
            "missing_content_type",
        ),
        (
            canon(
                "POST",
                "http://a.test/",
                &[(
                    "Content-Type",
                    "application/x-www-form-urlencoded; charset=latin1",
                )],
                b"a=1",
            ),
            "unsupported_charset",
        ),
        (
            canon(
                "POST",
                "http://a.test/",
                &[
                    ("Content-Type", "application/json"),
                    ("Content-Encoding", "gzip"),
                ],
                &[0x1f, 0x8b, 8, 0],
            ),
            "content_encoded",
        ),
        (
            canon(
                "POST",
                "http://a.test/",
                &[("Content-Type", "application/x-www-form-urlencoded")],
                b"a=%FF",
            ),
            "not_utf8",
        ),
    ];
    for (c, reason) in cases {
        let d = decode_fields(&c);
        assert!(d.opaque, "{c:?}");
        assert_eq!(d.opaque_reason, Some(reason), "{c:?}");
    }
    // Empty body, no content type: nothing to hide, not opaque.
    assert!(!decode_fields(&canon("DELETE", "http://a.test/x/1", &[], b"")).opaque);
}

#[test]
fn deceptive_characters_are_escaped_for_display() {
    let c = form_post("http://a.test/", "to=bob%E2%80%AEevil&memo=line1%0Aline2");
    let d = decode_fields(&c);
    assert!(!d.opaque);
    let vals: Vec<&str> = d
        .fields
        .iter()
        .filter(|f| f.source == "form")
        .map(|f| f.value.as_str())
        .collect();
    assert_eq!(vals, vec!["bob\\u{202e}evil", "line1\\u{a}line2"]);
}

// ---------- hold policy ----------

#[test]
fn hold_policy_holds_unsafe_always_and_get_only_when_armed() {
    for m in ["POST", "PUT", "PATCH", "DELETE", "PROPFIND", "X-CUSTOM"] {
        assert!(is_held(m, false), "{m}");
        assert!(is_held(m, true), "{m}");
    }
    for m in ["GET", "HEAD", "OPTIONS"] {
        assert!(!is_held(m, false), "{m}");
        assert!(is_held(m, true), "{m}");
    }
    let mut a = ConsentAuthority::new();
    assert!(!a.armed(T0));
    a.arm(T0, 5_000).unwrap();
    assert!(a.armed(T0 + 4_999));
    assert!(!a.armed(T0 + 5_000));
    assert_eq!(a.arm(T0, 0).unwrap_err(), "CONSENT_BAD_TTL");
    assert_eq!(a.arm(T0, MAX_ARM_MS + 1).unwrap_err(), "CONSENT_BAD_TTL");
    let get = canon("GET", "http://a.test/delete?id=1", &[], b"");
    assert!(!a.preview(&get, T0 + 6_000).held);
    a.arm(T0 + 6_000, 1_000).unwrap();
    assert!(a.preview(&get, T0 + 6_500).held);
}

// ---------- approval ----------

#[test]
fn approval_requires_preview_and_refuses_opaque_by_default() {
    let mut a = ConsentAuthority::new();
    let c = form_post("http://a.test/pay", "amount=5");
    let d = c.digest();
    assert_eq!(
        a.issue_approval(&d, "Pay 5", 60_000, ApprovalMode::Fields, T0)
            .unwrap_err(),
        "CONSENT_NOT_PREVIEWED"
    );
    a.preview(&c, T0);
    assert!(a
        .issue_approval(&d, "Pay 5", 60_000, ApprovalMode::Fields, T0)
        .is_ok());
    assert_eq!(
        a.issue_approval("zz", "x", 60_000, ApprovalMode::Fields, T0)
            .unwrap_err(),
        "CONSENT_BAD_DIGEST"
    );
    assert_eq!(
        a.issue_approval(&d, "", 60_000, ApprovalMode::Fields, T0)
            .unwrap_err(),
        "CONSENT_BAD_LABEL"
    );
    assert_eq!(
        a.issue_approval(&d, "x", 0, ApprovalMode::Fields, T0)
            .unwrap_err(),
        "CONSENT_BAD_TTL"
    );
    assert_eq!(
        a.issue_approval(&d, "x", MAX_TTL_MS + 1, ApprovalMode::Fields, T0)
            .unwrap_err(),
        "CONSENT_BAD_TTL"
    );

    let opaque = canon(
        "POST",
        "http://a.test/up",
        &[("Content-Type", "application/octet-stream")],
        &[1, 2, 3],
    );
    let od = opaque.digest();
    let p = a.preview(&opaque, T0);
    assert!(p.decoded.opaque);
    assert_eq!(
        a.issue_approval(&od, "upload", 60_000, ApprovalMode::Fields, T0)
            .unwrap_err(),
        "CONSENT_OPAQUE_REQUIRES_RAW"
    );
    let raw = a
        .issue_approval(&od, "upload", 60_000, ApprovalMode::RawDigest, T0)
        .unwrap();
    assert!(a.verify_and_consume(&raw.token, &opaque, T0 + 1).is_ok());
}

#[test]
fn verify_and_consume_rejects_every_mismatch_with_distinct_codes() {
    let mut a = ConsentAuthority::new();
    let c = form_post("http://a.test/pay", "to=ann&amount=5");
    a.preview(&c, T0);
    let ap = a
        .issue_approval(&c.digest(), "Pay Ann 5", 60_000, ApprovalMode::Fields, T0)
        .unwrap();

    // Tampered body.
    let tampered = form_post("http://a.test/pay", "to=ann&amount=500");
    assert_eq!(
        a.verify_and_consume(&ap.token, &tampered, T0 + 1)
            .unwrap_err(),
        "CONSENT_DIGEST_MISMATCH"
    );
    // Tampered token (flip one MAC hex char).
    let mut bad = ap.token.clone();
    let last = bad.pop().unwrap();
    bad.push(if last == '0' { '1' } else { '0' });
    assert_eq!(
        a.verify_and_consume(&bad, &c, T0 + 1).unwrap_err(),
        "CONSENT_TOKEN_INVALID"
    );
    // Token rewritten to point at another digest is a MAC failure.
    let forged = ap.token.replacen(&c.digest(), &tampered.digest(), 1);
    assert_eq!(
        a.verify_and_consume(&forged, &tampered, T0 + 1)
            .unwrap_err(),
        "CONSENT_TOKEN_INVALID"
    );
    assert_eq!(
        a.verify_and_consume("garbage", &c, T0 + 1).unwrap_err(),
        "CONSENT_TOKEN_INVALID"
    );
    // Another process's authority (different key) cannot mint for us.
    let mut other = ConsentAuthority::new();
    other.preview(&c, T0);
    let foreign = other
        .issue_approval(&c.digest(), "Pay Ann 5", 60_000, ApprovalMode::Fields, T0)
        .unwrap();
    assert_eq!(
        a.verify_and_consume(&foreign.token, &c, T0 + 1)
            .unwrap_err(),
        "CONSENT_TOKEN_INVALID"
    );
    // Expired.
    assert_eq!(
        a.verify_and_consume(&ap.token, &c, T0 + 60_000)
            .unwrap_err(),
        "CONSENT_EXPIRED"
    );
    // Good, then replay.
    let v = a.verify_and_consume(&ap.token, &c, T0 + 2).unwrap();
    assert_eq!(v.label, "Pay Ann 5");
    assert_eq!(v.idempotency_key, ap.idempotency_key);
    assert_eq!(
        a.verify_and_consume(&ap.token, &c, T0 + 3).unwrap_err(),
        "CONSENT_REPLAYED"
    );
}

#[test]
fn two_intents_for_identical_bytes_get_distinct_keys() {
    let mut a = ConsentAuthority::new();
    let c = form_post("http://a.test/msg", "text=hello");
    a.preview(&c, T0);
    let one = a
        .issue_approval(&c.digest(), "Send hello", 60_000, ApprovalMode::Fields, T0)
        .unwrap();
    let two = a
        .issue_approval(&c.digest(), "Send hello", 60_000, ApprovalMode::Fields, T0)
        .unwrap();
    assert_ne!(one.idempotency_key, two.idempotency_key);
    assert!(a.verify_and_consume(&one.token, &c, T0 + 1).is_ok());
    assert!(a.verify_and_consume(&two.token, &c, T0 + 1).is_ok());
}

// ---------- loopback integration ----------

type EffectLog = Vec<(String, Vec<u8>)>;

#[derive(Clone, Default)]
struct Effects(Arc<Mutex<EffectLog>>);

impl Effects {
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

/// Loopback receiver: every request it reads is one applied effect.
fn spawn_receiver() -> (String, Effects) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let effects = Effects::default();
    let sink = effects.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
                head.push_str(&line);
            }
            let mut body = vec![0u8; len];
            let _ = reader.read_exact(&mut body);
            sink.0.lock().unwrap().push((head, body));
            let mut s = reader.into_inner();
            let _ = s.write_all(
                b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            );
        }
    });
    (format!("http://{addr}"), effects)
}

#[test]
fn loopback_send_applies_exactly_once() {
    let (base, effects) = spawn_receiver();
    let mut a = ConsentAuthority::new();
    let url = format!("{base}/transfer?ref=9");
    let c = form_post(&url, "to=ann&amount=5");
    a.preview(&c, T0);
    let ap = a
        .issue_approval(
            &c.digest(),
            "Send 5 to Ann",
            60_000,
            ApprovalMode::Fields,
            T0,
        )
        .unwrap();

    // Tampered body with the real token: refused, nothing sent.
    let tampered = form_post(&url, "to=mallory&amount=5");
    assert_eq!(
        send_once(&mut a, &ap.token, &tampered, T0 + 1, 2_000).unwrap_err(),
        "CONSENT_DIGEST_MISMATCH"
    );
    assert_eq!(effects.count(), 0);

    let out = send_once(&mut a, &ap.token, &c, T0 + 1, 2_000).unwrap();
    assert_eq!(out.status, 201);
    assert_eq!(effects.count(), 1);
    {
        let log = effects.0.lock().unwrap();
        let (head, body) = &log[0];
        assert!(
            head.starts_with("POST /transfer?ref=9 HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(head
            .to_ascii_lowercase()
            .contains(&format!("idempotency-key: {}", ap.idempotency_key)));
        assert!(head
            .to_ascii_lowercase()
            .contains("content-type: application/x-www-form-urlencoded"));
        assert_eq!(body, b"to=ann&amount=5");
    }

    // Replay: refused, still exactly one effect.
    assert_eq!(
        send_once(&mut a, &ap.token, &c, T0 + 2, 2_000).unwrap_err(),
        "CONSENT_REPLAYED"
    );
    assert_eq!(effects.count(), 1);
}

#[test]
fn non_loopback_and_unreachable_targets_do_not_burn_the_token() {
    let mut a = ConsentAuthority::new();
    let remote = form_post("http://shop.test/pay", "amount=5");
    a.preview(&remote, T0);
    let ap = a
        .issue_approval(&remote.digest(), "Pay", 60_000, ApprovalMode::Fields, T0)
        .unwrap();
    assert_eq!(
        send_once(&mut a, &ap.token, &remote, T0 + 1, 500).unwrap_err(),
        "CONSENT_TARGET_NOT_LOOPBACK"
    );
    // Token still verifies: the refusal happened before consumption.
    assert!(a.verify(&ap.token, &remote, T0 + 1).is_ok());

    // A closed loopback port: provably never sent, token released.
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let dead = form_post(&format!("http://127.0.0.1:{port}/pay"), "amount=5");
    a.preview(&dead, T0);
    let ap2 = a
        .issue_approval(&dead.digest(), "Pay", 60_000, ApprovalMode::Fields, T0)
        .unwrap();
    assert_eq!(
        send_once(&mut a, &ap2.token, &dead, T0 + 1, 500).unwrap_err(),
        "CONSENT_SEND_UNREACHABLE"
    );
    assert!(a.verify(&ap2.token, &dead, T0 + 2).is_ok());
}

// ---------- JSONL ops through the engine ----------

#[test]
fn engine_ops_preview_approve_send_once() {
    let (base, effects) = spawn_receiver();
    let mut engine = crate::engine::Engine::new();
    let request = json!({
        "method": "post",
        "url": format!("{base}/api/order"),
        "headers": {"Content-Type": "application/json", "Cookie": "sid=1"},
        "body": "{\"sku\":\"A1\",\"qty\":3}"
    });
    let p = engine.execute(&json!({"id": 1, "op": "consent_preview", "request": request}));
    assert_eq!(p["ok"], true, "{p}");
    let r = &p["result"];
    assert_eq!(r["held"], true);
    assert_eq!(r["opaque"], false);
    assert_eq!(r["droppedHeaders"], json!(["cookie"]));
    let digest = r["digest"].as_str().unwrap().to_string();
    assert!(r["fields"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["name"] == "qty" && f["value"] == "3"));

    let token = test_approve(&digest, "Order 3 x A1", 60_000).token;

    let bad = engine.execute(&json!({
        "id": 3, "op": "consent_send", "token": token,
        "request": {"method": "POST", "url": format!("{base}/api/order"),
            "headers": {"Content-Type": "application/json"},
            "body": "{\"sku\":\"A1\",\"qty\":30}"}
    }));
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["error"]["code"], "CONSENT_DIGEST_MISMATCH", "{bad}");
    assert_eq!(effects.count(), 0);

    let sent = engine.execute(&json!({
        "id": 4, "op": "consent_send", "token": token, "request": request
    }));
    assert_eq!(sent["ok"], true, "{sent}");
    assert_eq!(sent["result"]["status"], 201);
    assert_eq!(effects.count(), 1);

    let again = engine.execute(&json!({
        "id": 5, "op": "consent_send", "token": token, "request": request
    }));
    assert_eq!(again["error"]["code"], "CONSENT_REPLAYED", "{again}");
    assert_eq!(effects.count(), 1);

    let missing = engine.execute(&json!({"id": 6, "op": "consent_preview"}));
    assert_eq!(missing["ok"], false);
}

// ---------- human-only approval ----------

#[test]
fn jsonl_consent_approve_is_human_only_and_issues_nothing() {
    let mut engine = crate::engine::Engine::new();
    let request = json!({"method": "POST", "url": "http://127.0.0.1:9/human-only",
        "headers": {"Content-Type": "application/x-www-form-urlencoded"}, "body": "amount=7"});
    let p = engine.execute(&json!({"id": 1, "op": "consent_preview", "request": request}));
    let digest = p["result"]["digest"].clone();
    for raw in [json!(false), json!(true)] {
        let r = engine.execute(&json!({"id": 2, "op": "consent_approve", "digest": digest,
            "label": "x", "ttlMs": 60000, "rawDigest": raw}));
        assert_eq!(r["ok"], false, "{r}");
        assert_eq!(r["error"]["code"], "CONSENT_HUMAN_ONLY", "{r}");
        assert!(!r.to_string().contains("cst"), "a token leaked: {r}");
        assert!(r.get("result").is_none_or(Value::is_null), "{r}");
    }
}
