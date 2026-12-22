use super::*;
use crate::consent::{ApprovalMode, ConsentAuthority};

fn paused(rid: &str, method: &str, url: &str, body: Option<&str>) -> Value {
    let mut req = json!({
        "method": method,
        "url": url,
        "headers": {
            "Content-Type": "application/x-www-form-urlencoded",
            "Cookie": "sid=secret",
            "User-Agent": "x"
        }
    });
    if let Some(b) = body {
        req["hasPostData"] = Value::from(true);
        req["postDataEntries"] = json!([{ "bytes": b64_encode(b.as_bytes()) }]);
    }
    json!({ "requestId": rid, "resourceType": "Fetch", "request": req })
}

#[test]
fn b64_roundtrip() {
    for s in ["", "a", "ab", "abc", "abcd", "item=book&amount=10"] {
        assert_eq!(b64_decode(&b64_encode(s.as_bytes())).unwrap(), s.as_bytes());
    }
    assert_eq!(b64_encode(b"abc"), "YWJj");
    assert_eq!(b64_encode(b"ab"), "YWI=");
    assert!(b64_decode("@@").is_none());
}

#[test]
fn hold_policy_post_held_get_continues_unless_armed() {
    let mut h = ConsentHold::default();
    let get = paused("g", "GET", "http://127.0.0.1:1/", None);
    assert_eq!(h.on_paused(None, &get, false, 1), PausedDecision::Continue);
    assert_eq!(h.on_paused(None, &get, true, 1), PausedDecision::Held(1));
    let post = paused("p", "POST", "http://127.0.0.1:1/s", Some("a=1"));
    assert_eq!(
        h.on_paused(Some("s1"), &post, false, 1),
        PausedDecision::Held(2)
    );
    assert_eq!(h.held().len(), 2);
    // Unbound headers never take part and are reported as dropped.
    let p = &h.held()[1];
    assert_eq!(
        p.dropped,
        vec!["cookie".to_string(), "user-agent".to_string()]
    );
    assert_eq!(p.canonical.body, b"a=1");
}

#[test]
fn uncanonical_request_fails_closed_not_continued() {
    let mut h = ConsentHold::default();
    let bad = paused("b", "POST", "file:///etc/passwd", Some("x"));
    assert_eq!(
        h.on_paused(None, &bad, false, 1),
        PausedDecision::Fail("CONSENT_UNCANONICAL")
    );
    assert_eq!(h.failed_closed, 1);
    assert!(h.held().is_empty());
}

#[test]
fn release_binds_digest_sends_only_bound_headers_and_key() {
    let mut auth = ConsentAuthority::new();
    let mut h = ConsentHold::default();
    let post = paused("r1", "POST", "http://127.0.0.1:1/s#frag", Some("a=1"));
    let id = match h.on_paused(None, &post, false, 10) {
        PausedDecision::Held(id) => id,
        d => panic!("{d:?}"),
    };
    let changed = paused("r2", "POST", "http://127.0.0.1:1/s", Some("a=2"));
    let id2 = match h.on_paused(None, &changed, false, 10) {
        PausedDecision::Held(id) => id,
        d => panic!("{d:?}"),
    };
    let canon = h.held()[0].canonical.clone();
    let digest = auth.preview(&canon, 10).digest;
    let ap = auth
        .issue_approval(&digest, "buy book", 60_000, ApprovalMode::Fields, 10)
        .unwrap();
    // Approval for r1 does not release the changed body.
    assert_eq!(
        h.release(id2, &ap.token, &mut auth, 11).unwrap_err(),
        "CONSENT_DIGEST_MISMATCH"
    );
    assert_eq!(h.held().len(), 2);
    let rel = h.release(id, &ap.token, &mut auth, 11).unwrap();
    assert_eq!(rel.reply.method, "Fetch.continueRequest");
    assert_eq!(rel.idempotency_key, ap.idempotency_key);
    let p = &rel.reply.params;
    assert_eq!(p["requestId"], "r1");
    assert_eq!(p["method"], "POST");
    assert_eq!(p["url"], "http://127.0.0.1:1/s");
    assert_eq!(p["postData"], b64_encode(b"a=1"));
    let names: Vec<&str> = p["headers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["content-type", "Idempotency-Key"]);
    // Same bytes held again: the used approval is a replay.
    let again = paused("r3", "POST", "http://127.0.0.1:1/s", Some("a=1"));
    let id3 = match h.on_paused(None, &again, false, 12) {
        PausedDecision::Held(id) => id,
        d => panic!("{d:?}"),
    };
    assert_eq!(
        h.release(id3, &ap.token, &mut auth, 12).unwrap_err(),
        "CONSENT_REPLAYED"
    );
    assert_eq!(h.released, 1);
}

#[test]
fn deny_expire_and_missing_body() {
    let mut auth = ConsentAuthority::new();
    let mut h = ConsentHold::new(1000);
    let post = paused("r1", "POST", "http://127.0.0.1:1/s", Some("a=1"));
    let mut nobody = paused("r2", "POST", "http://127.0.0.1:1/s", None);
    nobody["request"]["hasPostData"] = Value::from(true);
    assert_eq!(h.on_paused(None, &post, false, 0), PausedDecision::Held(1));
    assert_eq!(
        h.on_paused(None, &nobody, false, 500),
        PausedDecision::Held(2)
    );
    let digest = auth.preview(&h.held()[1].canonical, 500).digest;
    let ap = auth
        .issue_approval(&digest, "x", 60_000, ApprovalMode::RawDigest, 500)
        .unwrap();
    assert_eq!(
        h.release(2, &ap.token, &mut auth, 600).unwrap_err(),
        "CONSENT_BODY_UNAVAILABLE"
    );
    // r1 expires at 1000; r2 survives.
    let replies = h.expire(1000);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].method, "Fetch.failRequest");
    assert_eq!(replies[0].params["requestId"], "r1");
    assert_eq!(h.expired, 1);
    let r = h.deny(2).unwrap();
    assert_eq!(r.params["requestId"], "r2");
    assert_eq!(h.deny(2).unwrap_err(), "CONSENT_NOT_HELD");
    assert!(h.held().is_empty());
}

#[test]
fn hold_is_bounded() {
    let mut h = ConsentHold::default();
    for i in 0..MAX_HELD {
        let p = paused(&format!("r{i}"), "POST", "http://127.0.0.1:1/s", Some("a"));
        assert!(matches!(
            h.on_paused(None, &p, false, 0),
            PausedDecision::Held(_)
        ));
    }
    let p = paused("over", "POST", "http://127.0.0.1:1/s", Some("a"));
    assert_eq!(
        h.on_paused(None, &p, false, 0),
        PausedDecision::Fail("CONSENT_HOLD_FULL")
    );
}

#[test]
fn consent_family_is_one_grantable_bundle_action() {
    assert!(crate::bundle::KNOWN_ACTIONS.contains(&"consent"));
}

/// W4: a held request Chrome cancelled (the page navigated away) is
/// dropped; release/deny answer CONSENT_REQUEST_CANCELLED, nothing is
/// sent, and the token stays unused for an identical later request.
#[test]
fn cancelled_hold_sends_nothing_and_keeps_token_unused() {
    let mut auth = ConsentAuthority::new();
    let mut h = ConsentHold::default();
    let post = paused("r1", "POST", "http://127.0.0.1:1/s", Some("a=1"));
    let id = match h.on_paused(Some("s1"), &post, false, 10) {
        PausedDecision::Held(id) => id,
        d => panic!("{d:?}"),
    };
    assert_eq!(
        h.request_ref(id),
        Some(("r1".to_string(), Some("s1".to_string())))
    );
    let digest = auth.preview(&h.held()[0].canonical, 10).digest;
    let ap = auth
        .issue_approval(&digest, "buy", 60_000, ApprovalMode::Fields, 10)
        .unwrap();
    assert_eq!(h.on_cancelled("nope"), None);
    assert_eq!(h.on_cancelled("r1"), Some(id));
    assert!(h.held().is_empty());
    assert_eq!(h.cancelled, 1);
    assert_eq!(
        h.release(id, &ap.token, &mut auth, 11).unwrap_err(),
        "CONSENT_REQUEST_CANCELLED"
    );
    assert_eq!(h.deny(id).unwrap_err(), "CONSENT_REQUEST_CANCELLED");
    assert_eq!(h.request_ref(id), None);
    // Same bytes again (a fresh submit): the unused token releases it.
    let again = paused("r9", "POST", "http://127.0.0.1:1/s", Some("a=1"));
    let id2 = match h.on_paused(None, &again, false, 12) {
        PausedDecision::Held(id) => id,
        d => panic!("{d:?}"),
    };
    let rel = h.release(id2, &ap.token, &mut auth, 13).unwrap();
    assert_eq!(rel.reply.params["requestId"], "r9");
}

#[test]
fn probe_error_classification() {
    assert!(is_dead_interception(Some("Invalid InterceptionId.")));
    assert!(!is_dead_interception(Some(
        "Can only get response body on HeadersReceived pattern matched requests."
    )));
    assert!(!is_dead_interception(None));
}

#[test]
fn cancelled_ids_are_bounded() {
    let mut h = ConsentHold::default();
    for i in 0..(MAX_HELD * 3) {
        let rid = format!("r{i}");
        let p = paused(&rid, "POST", "http://127.0.0.1:1/s", Some("a=1"));
        assert!(matches!(
            h.on_paused(None, &p, false, 1),
            PausedDecision::Held(_)
        ));
        assert!(h.on_cancelled(&rid).is_some());
    }
    assert!(h.cancelled_ids_len() <= MAX_HELD);
    assert_eq!(h.cancelled, (MAX_HELD * 3) as u64);
}

/// W4: hold mode lost with a closed browser is remembered and re-armed
/// on the next launch; turning it off clears the memory.
#[test]
fn hold_memory_across_cold_relaunch() {
    let mut m = HoldMemory::default();
    assert_eq!(m.pending_rearm(), None);
    m.remember(Some(5000));
    assert_eq!(m.pending_rearm(), Some(5000));
    m.remember(None);
    assert_eq!(
        m.pending_rearm(),
        Some(5000),
        "None keeps an earlier memory"
    );
    m.forget();
    assert_eq!(m.pending_rearm(), None);
}

// ---------- a run that a person approved before it started ----------

fn open_run_for(fx: &human_approval::tests::Fixture, id: &str, origin: &str) -> OpenRun {
    let plan = human_approval::tests::plan(id, origin);
    let (plan, approval) = fx.approved_run(&plan);
    let mut obj = Map::new();
    obj.insert("planFile".into(), json!(plan));
    obj.insert("approvalFile".into(), json!(approval));
    open_run(&obj, consent::now_ms()).unwrap()
}

#[test]
fn approved_run_lets_only_fitting_bytes_through_and_logs_first() {
    let fx = human_approval::tests::Fixture::new();
    let mut h = ConsentHold::default();
    let now = consent::now_ms();
    let url = "http://127.0.0.1:81/submit";
    let good = |amount: &str| {
        let body = format!("item=book&amount={amount}");
        paused("r", "POST", url, Some(&body))
    };
    // Without a run even a harmless request waits.
    assert_eq!(
        h.on_paused(None, &good("5"), false, now),
        PausedDecision::Held(1)
    );
    assert_eq!(h.held()[0].run_code, None);

    h.set_run(open_run_for(&fx, "unit", "http://127.0.0.1:81"));
    assert!(h.run_active(now));
    let log = fx.home.join(".nexus/approvals/runs/unit.grant");
    let released = || {
        let text = std::fs::read_to_string(&log).unwrap();
        text.matches(" released ").count()
    };
    assert_eq!(
        h.on_paused(None, &good("5"), false, now),
        PausedDecision::Continue
    );
    assert_eq!((released(), h.run_released, h.held().len()), (1, 1, 1));

    let mut held = |params: &Value, code: &str| {
        let d = h.on_paused(None, params, false, now);
        assert!(matches!(d, PausedDecision::Held(_)), "{code}: {d:?}");
        assert_eq!(h.held().last().unwrap().run_code, Some(code));
    };
    held(&good("21"), "GRANT_FIELD_BOUND");
    held(&good("05"), "GRANT_FIELD_BOUND");
    held(
        &paused("r", "PUT", url, Some("item=book&amount=5")),
        "GRANT_METHOD",
    );
    for other in [
        "http://127.0.0.1:82/submit",
        "https://127.0.0.1:81/submit",
        "http://evil.test/submit",
    ] {
        held(
            &paused("r", "POST", other, Some("item=book&amount=5")),
            "GRANT_ORIGIN",
        );
    }
    let place = "http://127.0.0.1:81/submit/x";
    held(
        &paused("r", "POST", place, Some("item=book&amount=5")),
        "GRANT_PATH",
    );
    for body in ["item=book&amount=5&to=me", "item=book&amount=5&amount=6"] {
        held(&paused("r", "POST", url, Some(body)), "GRANT_EXTRA_FIELD");
    }
    // The same name somewhere else in the request is another field.
    let query = "http://127.0.0.1:81/submit?amount=5";
    held(
        &paused("r", "POST", query, Some("item=book&amount=5")),
        "GRANT_EXTRA_FIELD",
    );
    held(
        &paused("r", "POST", query, Some("item=book")),
        "GRANT_EXTRA_FIELD",
    );
    // A header that the page set can change what the request means.
    let mut odd = good("5");
    odd["request"]["headers"]["X-HTTP-Method-Override"] = json!("DELETE");
    held(&odd, "GRANT_EXTRA_FIELD");
    let mut packed = good("5");
    packed["request"]["headers"]["Content-Encoding"] = json!("gzip");
    held(&packed, "CONSENT_RUN_UNREADABLE");
    held(
        &paused("r", "POST", url, Some("item=book&amount=5%E2%80%8B")),
        "CONSENT_RUN_UNREADABLE",
    );
    let mut unseen = paused("r", "POST", url, None);
    unseen["request"]["hasPostData"] = json!(true);
    held(&unseen, "CONSENT_BODY_UNAVAILABLE");
    assert_eq!(released(), 1, "a held request must not be counted");

    // 5 of 25 is spent: 20 more fit, then nothing.
    assert_eq!(
        h.on_paused(None, &good("20"), false, now),
        PausedDecision::Continue
    );
    let d = h.on_paused(None, &good("1"), false, now);
    assert!(matches!(d, PausedDecision::Held(_)));
    assert_eq!(h.held().last().unwrap().run_code, Some("GRANT_CAP_AMOUNT"));
    assert_eq!(released(), 2);
}

#[test]
fn a_run_ends_with_hold_mode_and_with_its_time() {
    let fx = human_approval::tests::Fixture::new();
    let now = consent::now_ms();
    let post = paused(
        "r",
        "POST",
        "http://127.0.0.1:81/submit",
        Some("item=book&amount=1"),
    );
    let mut h = ConsentHold::default();
    h.set_run(open_run_for(&fx, "late", "http://127.0.0.1:81"));
    let late = now + 120_000;
    assert!(!h.run_active(late));
    let d = h.on_paused(None, &post, false, late);
    assert!(matches!(d, PausedDecision::Held(_)));
    assert_eq!(h.held()[0].run_code, Some("GRANT_EXPIRED"));

    let mut h = ConsentHold::default();
    h.set_run(open_run_for(&fx, "off", "http://127.0.0.1:81"));
    h.deny_all();
    let d = h.on_paused(None, &post, false, now);
    assert!(matches!(d, PausedDecision::Held(_)));
    assert_eq!(h.held()[0].run_code, Some("GRANT_REVOKED"));
    let log = fx.home.join(".nexus/approvals/runs/off.grant");
    assert!(std::fs::read_to_string(log).unwrap().contains(" revoked "));
}
