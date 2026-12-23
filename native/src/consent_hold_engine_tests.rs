//! BET1-CONSENT-02 engine tests: bundle grant of the consent family,
//! and the browser hold end-to-end in a real (sandboxed) Chrome.
use super::*;
use crate::bundle::{append_bundle, Bundle, Chunk, Manifest};
use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

fn bundle_engine(actions: &[&str]) -> (Engine, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bundles.jsonl");
    let now = crate::bundle::now_unix();
    let manifest = Manifest {
        task: "Consent fixture".into(),
        currency: None,
        expires_unix: now + 3600,
        chunks: vec![Chunk {
            title: "Fixture".into(),
            sites: vec!["127.0.0.1".into()],
            actions: actions.iter().map(|a| a.to_string()).collect(),
            budget_minor: None,
            observe_fields: None,
            sends: None,
            files: None,
        }],
    };
    let mut bundle = Bundle::declare(manifest, now).unwrap();
    bundle.approve_for(&path, now).unwrap();
    let id = bundle.id.clone();
    append_bundle(&path, &bundle).unwrap();
    let mut engine = Engine::new();
    engine.bundle_id = Some(id);
    engine.bundle_path = path;
    engine.current_host = Some("127.0.0.1".into());
    engine.current_url = Some("http://127.0.0.1:8080/".into());
    (engine, dir)
}

#[test]
fn consent_ops_denied_by_default_and_grantable_in_bundle() {
    let obj = Map::new();
    let (mut plain, _d1) = bundle_engine(&["navigate", "click"]);
    for op in [
        "consent_preview",
        "consent_approve",
        "consent_arm",
        "consent_hold",
        "consent_held",
        "consent_release",
        "consent_deny",
        "consent_run",
    ] {
        let err = plain.bundle_gate(op, &obj, 5000).unwrap_err();
        assert_eq!(err.code, "BUNDLE_NOT_ALLOWED", "op={op}");
    }
    let (mut granted, _d2) = bundle_engine(&["navigate", "consent"]);
    for op in [
        "consent_preview",
        "consent_approve",
        "consent_held",
        "consent_release",
    ] {
        assert!(granted.bundle_gate(op, &obj, 5000).is_ok(), "op={op}");
    }
    // Still origin-bound: a foreign page gets nothing.
    granted.current_host = Some("evil.example.com".into());
    granted.current_url = Some("http://evil.example.com/".into());
    assert!(granted.bundle_gate("consent_release", &obj, 5000).is_err());
}

type Effects = Arc<Mutex<Vec<(String, Option<String>)>>>;

const PAGE: &str = r#"<!doctype html><html><body>
<form id="f" action="/submit" method="post">
<input name="item" value="book"><input name="amount" value="10">
</form>
<script>
window.send = () => fetch('/submit', {method: 'POST',
  body: new URLSearchParams(new FormData(document.getElementById('f')))})
  .then(r => r.text()).then(t => { document.title = 'done:' + t; })
  .catch(() => { document.title = 'failed'; });
</script></body></html>"#;

fn serve(stream: std::net::TcpStream, effects: Effects) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut len = 0usize;
    let mut idem = None;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
            break;
        }
        if let Some((n, v)) = h.split_once(':') {
            let n = n.trim().to_ascii_lowercase();
            if n == "content-length" {
                len = v.trim().parse().unwrap_or(0);
            } else if n == "idempotency-key" {
                idem = Some(v.trim().to_string());
            }
        }
    }
    let mut body = vec![0u8; len];
    let _ = reader.read_exact(&mut body);
    let mut out = stream;
    let resp = if line.starts_with("POST /submit") {
        effects
            .lock()
            .unwrap()
            .push((String::from_utf8_lossy(&body).into_owned(), idem));
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string()
    } else if line.starts_with("GET /elsewhere ") {
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 9\r\nConnection: close\r\n\r\nelsewhere".to_string()
    } else if line.starts_with("GET / ") {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
            PAGE.len()
        )
    } else {
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
    };
    let _ = out.write_all(resp.as_bytes());
}

fn fixture() -> (u16, Effects) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let effects: Effects = Arc::new(Mutex::new(Vec::new()));
    let fx = effects.clone();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let fx = fx.clone();
            std::thread::spawn(move || serve(s, fx));
        }
    });
    (port, effects)
}

fn ok(engine: &mut Engine, cmd: Value) -> Value {
    let resp = engine.execute(&cmd);
    assert_eq!(resp["ok"], true, "cmd={cmd} resp={resp}");
    resp["result"].clone()
}

fn eval(engine: &mut Engine, js: &str) {
    engine
        .chrome
        .as_mut()
        .unwrap()
        .call("Runtime.evaluate", json!({ "expression": js }), 5000)
        .expect("evaluate");
}

fn held(engine: &mut Engine, min: usize) -> Vec<Value> {
    let r = ok(
        engine,
        json!({"id": "h", "op": "consent_held", "waitMs": 5000, "min": min, "timeoutMs": 8000}),
    );
    r["held"].as_array().unwrap().clone()
}

fn effect_count(effects: &Effects) -> usize {
    effects.lock().unwrap().len()
}

#[test]
fn consent_hold_in_chrome_releases_exactly_once_with_idempotency_key() {
    if crate::cdp::running_as_root() {
        eprintln!("skip: Chrome refuses root; run via nobody-test.sh");
        return;
    }
    let (port, effects) = fixture();
    let mut engine = Engine::new();
    {
        let _env = crate::cdp::CHROME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let url = format!("http://127.0.0.1:{port}/");
        ok(
            &mut engine,
            json!({"id": "n", "op": "navigate", "url": url}),
        );
    }
    let on = ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));
    // The send rule paused requests before; hold mode decides over it.
    assert_eq!(on["fetchOwner"], "bundle_guard");

    // 1. Without approval: held, zero server effects.
    eval(&mut engine, "send()");
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "{list:?}");
    let first = list[0].clone();
    assert_eq!(first["method"], "POST");
    assert_eq!(first["approvable"], "fields");
    let fields: Vec<(String, String)> = first["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["name"].as_str().unwrap().to_string(),
                f["value"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(
        fields.contains(&("item".into(), "book".into())),
        "{fields:?}"
    );
    assert!(
        fields.contains(&("amount".into(), "10".into())),
        "{fields:?}"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        effect_count(&effects),
        0,
        "held request must not reach the server"
    );

    let digest = first["digest"].as_str().unwrap().to_string();
    let ap = crate::consent::test_approve(&digest, "Buy book for 10", 60_000);
    let token = ap.token;
    let key = ap.idempotency_key;

    // 2. Page JS changes the body after preview: the old approval is refused.
    eval(
        &mut engine,
        "document.querySelector('[name=amount]').value='9999'; send()",
    );
    let list = held(&mut engine, 2);
    let changed = list
        .iter()
        .find(|h| h["digest"] != digest.as_str())
        .expect("changed request held")
        .clone();
    let resp = engine.execute(&json!({"id": "r", "op": "consent_release",
        "heldId": changed["heldId"], "token": token}));
    assert_eq!(resp["ok"], false, "{resp}");
    assert_eq!(resp["error"]["code"], "CONSENT_DIGEST_MISMATCH");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(effect_count(&effects), 0);

    // 3. Approve the previewed bytes: exactly one effect, with the key.
    let rel = ok(
        &mut engine,
        json!({"id": "r", "op": "consent_release", "heldId": first["heldId"], "token": token}),
    );
    assert_eq!(rel["idempotencyKey"], key.as_str());
    let deadline = Instant::now() + Duration::from_secs(5);
    while effect_count(&effects) < 1 && Instant::now() < deadline {
        // Keep reading CDP so Chrome is never blocked on us.
        ok(
            &mut engine,
            json!({"id": "p", "op": "consent_held", "waitMs": 100}),
        );
    }
    {
        let fx = effects.lock().unwrap();
        assert_eq!(fx.len(), 1, "{fx:?}");
        assert_eq!(fx[0].0, "item=book&amount=10");
        assert_eq!(fx[0].1.as_deref(), Some(key.as_str()));
    }

    // 4. Replay: same bytes again, same token -> refused, still 1.
    eval(
        &mut engine,
        "document.querySelector('[name=amount]').value='10'; send()",
    );
    let list = held(&mut engine, 2);
    let again = list
        .iter()
        .find(|h| h["digest"] == digest.as_str())
        .expect("same bytes held again")
        .clone();
    let resp = engine.execute(&json!({"id": "r", "op": "consent_release",
        "heldId": again["heldId"], "token": token}));
    assert_eq!(resp["error"]["code"], "CONSENT_REPLAYED", "{resp}");
    for h in &list {
        ok(
            &mut engine,
            json!({"id": "d", "op": "consent_deny", "heldId": h["heldId"]}),
        );
    }
    std::thread::sleep(Duration::from_millis(300));
    held(&mut engine, 0);
    assert_eq!(effect_count(&effects), 1);
    let off = ok(
        &mut engine,
        json!({"id": "o", "op": "consent_hold", "on": false}),
    );
    assert_eq!(off["hold"], false);
}

fn eval_value(engine: &mut Engine, js: &str) -> Value {
    let r = engine
        .chrome
        .as_mut()
        .unwrap()
        .call(
            "Runtime.evaluate",
            json!({ "expression": js, "returnByValue": true }),
            5000,
        )
        .expect("evaluate");
    r["result"]["value"].clone()
}

fn navigate_fixture(engine: &mut Engine, port: u16) {
    let _env = crate::cdp::CHROME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let url = format!("http://127.0.0.1:{port}/");
    ok(engine, json!({"id": "n", "op": "navigate", "url": url}));
}

/// Pump CDP (so Chrome is never blocked on us) until `cond` holds.
fn pump_until(engine: &mut Engine, ms: u64, mut cond: impl FnMut(&mut Engine) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        if cond(engine) {
            return true;
        }
        ok(
            engine,
            json!({"id": "p", "op": "consent_held", "waitMs": 100}),
        );
    }
    cond(engine)
}

/// W3: a NAVIGATING `form.submit()` POST (a Document request, not
/// fetch) is held like any other: held -> 0 effects; deny -> 0;
/// release -> exactly one effect with the Idempotency-Key, and the
/// page navigates to the response.
#[test]
fn consent_hold_navigating_form_submit_in_chrome() {
    if crate::cdp::running_as_root() {
        eprintln!("skip: Chrome refuses root; run via nobody-test.sh");
        return;
    }
    let (port, effects) = fixture();
    let mut engine = Engine::new();
    navigate_fixture(&mut engine, port);
    ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));

    // Deny: the navigation never reaches the server.
    eval(&mut engine, "document.getElementById('f').submit()");
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["method"], "POST");
    assert_eq!(list[0]["resourceType"], "Document");
    assert_eq!(list[0]["approvable"], "fields", "{:?}", list[0]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(effect_count(&effects), 0, "held navigation hit the server");
    ok(
        &mut engine,
        json!({"id": "d", "op": "consent_deny", "heldId": list[0]["heldId"]}),
    );
    std::thread::sleep(Duration::from_millis(300));
    held(&mut engine, 0);
    assert_eq!(
        effect_count(&effects),
        0,
        "denied navigation hit the server"
    );

    // Release: exactly one effect, with the key; the page navigates.
    navigate_fixture(&mut engine, port);
    eval(&mut engine, "document.getElementById('f').submit()");
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "{list:?}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(effect_count(&effects), 0);
    let ap = crate::consent::test_approve(
        list[0]["digest"].as_str().unwrap(),
        "Buy book for 10",
        60_000,
    );
    let token = ap.token;
    let key = ap.idempotency_key;
    let rel = ok(
        &mut engine,
        json!({"id": "r", "op": "consent_release", "heldId": list[0]["heldId"], "token": token}),
    );
    assert_eq!(rel["idempotencyKey"], key.as_str());
    assert!(pump_until(&mut engine, 5000, |_| effect_count(&effects) >= 1));
    let navigated = pump_until(&mut engine, 5000, |e| {
        eval_value(
            e,
            "location.pathname + '|' + (document.body ? document.body.innerText : '')",
        ) == "/submit|ok"
    });
    assert!(navigated, "page did not navigate to the POST response");
    // A second release of the same held id is refused: no double send.
    let again = engine.execute(&json!({"id": "r2", "op": "consent_release",
        "heldId": list[0]["heldId"], "token": token}));
    assert_eq!(again["error"]["code"], "CONSENT_NOT_HELD", "{again}");
    std::thread::sleep(Duration::from_millis(300));
    {
        let fx = effects.lock().unwrap();
        assert_eq!(fx.len(), 1, "{fx:?}");
        assert_eq!(fx[0].0, "item=book&amount=10");
        assert_eq!(fx[0].1.as_deref(), Some(key.as_str()));
    }
    ok(
        &mut engine,
        json!({"id": "o", "op": "consent_hold", "on": false}),
    );
}

fn hold_survives_reset(mut engine: Engine, label: &str) {
    let (port, effects) = fixture();
    navigate_fixture(&mut engine, port);
    ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));
    // Held before reset, then dropped with the old context.
    eval(&mut engine, "send()");
    assert_eq!(held(&mut engine, 1).len(), 1, "{label}: pre-reset hold");
    let r = ok(&mut engine, json!({"id": "z", "op": "reset"}));
    assert_eq!(r["isolation"], "fresh_context", "{label}: {r}");
    assert_eq!(r["consentHold"], true, "{label}: {r}");
    navigate_fixture(&mut engine, port);
    eval(&mut engine, "send()");
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "{label}: post-reset POST not held: {list:?}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        effect_count(&effects),
        0,
        "{label}: POST leaked after reset"
    );
    for h in &list {
        ok(
            &mut engine,
            json!({"id": "d", "op": "consent_deny", "heldId": h["heldId"]}),
        );
    }
    assert_eq!(effect_count(&effects), 0, "{label}");
    ok(
        &mut engine,
        json!({"id": "o", "op": "consent_hold", "on": false}),
    );
}

/// W3: a warm reset (fresh BrowserContext) keeps consent hold mode on
/// when it was on before, without and with a bundle.
#[test]
fn consent_hold_rearmed_after_warm_reset_in_chrome() {
    if crate::cdp::running_as_root() {
        eprintln!("skip: Chrome refuses root; run via nobody-test.sh");
        return;
    }
    hold_survives_reset(Engine::new(), "no bundle");
    let (mut engine, _dir) = bundle_engine(&["navigate", "consent", "extract"]);
    engine.current_host = None;
    engine.current_url = None;
    hold_survives_reset(engine, "bundle");
}

/// W4: a held navigating `form.submit()` POST that the page then
/// abandons (a new `location.href` navigation cancels it inside
/// Chrome). A later release with a valid token sends nothing, answers
/// `CONSENT_REQUEST_CANCELLED`, and leaves the token unused: the same
/// token then releases a fresh, identical submit exactly once.
#[test]
fn consent_hold_cancelled_navigation_release_sends_nothing_in_chrome() {
    if crate::cdp::running_as_root() {
        eprintln!("skip: Chrome refuses root; run via nobody-test.sh");
        return;
    }
    let (port, effects) = fixture();
    let mut engine = Engine::new();
    navigate_fixture(&mut engine, port);
    ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));
    // The page's own timer navigates away after the submit, so Chrome
    // cancels the held POST navigation.
    eval(
        &mut engine,
        "setTimeout(() => { location.href = '/elsewhere'; }, 400); \
         document.getElementById('f').submit()",
    );
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "{list:?}");
    let held_id = list[0]["heldId"].clone();
    let digest = list[0]["digest"].clone();

    // The page navigated elsewhere: Chrome cancelled the held POST.
    let moved = pump_until(&mut engine, 5000, |e| {
        eval_value(e, "location.pathname") == "/elsewhere"
    });
    assert!(moved, "page did not navigate away");

    let ap = crate::consent::test_approve(digest.as_str().unwrap(), "Buy book for 10", 60_000);
    let token = ap.token;
    let rel = engine.execute(&json!({"id": "r", "op": "consent_release",
        "heldId": held_id, "token": token}));
    assert_eq!(rel["error"]["code"], "CONSENT_REQUEST_CANCELLED", "{rel}");
    std::thread::sleep(Duration::from_millis(300));
    held(&mut engine, 0);
    assert_eq!(
        effect_count(&effects),
        0,
        "cancelled request reached the server"
    );
    // Asking again keeps the clear code (never a silent send).
    let again = engine.execute(&json!({"id": "r2", "op": "consent_release",
        "heldId": held_id, "token": token}));
    assert_eq!(
        again["error"]["code"], "CONSENT_REQUEST_CANCELLED",
        "{again}"
    );

    // The token was not consumed: it releases an identical submit once.
    navigate_fixture(&mut engine, port);
    eval(&mut engine, "document.getElementById('f').submit()");
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["digest"], digest, "fixture submit not identical");
    ok(
        &mut engine,
        json!({"id": "r3", "op": "consent_release", "heldId": list[0]["heldId"], "token": token}),
    );
    assert!(pump_until(&mut engine, 5000, |_| effect_count(&effects) >= 1));
    std::thread::sleep(Duration::from_millis(300));
    held(&mut engine, 0);
    assert_eq!(effect_count(&effects), 1);
    ok(
        &mut engine,
        json!({"id": "o", "op": "consent_hold", "on": false}),
    );
}

/// W4: hold mode survives a reset that falls back to closing the
/// browser (forced here by closing Chrome under the engine, as a
/// crash would): the next op cold-launches and hold mode is on again
/// before the page runs, so a POST is held, never sent.
#[test]
fn consent_hold_rearmed_after_cold_relaunch_in_chrome() {
    if crate::cdp::running_as_root() {
        eprintln!("skip: Chrome refuses root; run via nobody-test.sh");
        return;
    }
    let (port, effects) = fixture();
    let mut engine = Engine::new();
    navigate_fixture(&mut engine, port);
    ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));
    eval(&mut engine, "send()");
    assert_eq!(held(&mut engine, 1).len(), 1);
    // Chrome goes away under the engine.
    let _ = engine
        .chrome
        .as_mut()
        .unwrap()
        .call("Browser.close", json!({}), 3000);
    std::thread::sleep(Duration::from_millis(300));
    let r = ok(&mut engine, json!({"id": "z", "op": "reset"}));
    assert_eq!(r["isolation"], "browser_closed", "{r}");
    assert_eq!(r["consentHold"], false, "{r}");
    assert_eq!(r["consentHoldOnRelaunch"], true, "{r}");
    assert!(engine.chrome.is_none());

    // Cold relaunch: hold mode is back before the page runs.
    navigate_fixture(&mut engine, port);
    eval(&mut engine, "send()");
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "POST not held after relaunch: {list:?}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(effect_count(&effects), 0, "POST leaked after relaunch");
    ok(
        &mut engine,
        json!({"id": "d", "op": "consent_deny", "heldId": list[0]["heldId"]}),
    );
    // Off clears the memory: no re-arm on the next relaunch.
    ok(
        &mut engine,
        json!({"id": "o", "op": "consent_hold", "on": false}),
    );
    engine.chrome.take().unwrap().close();
    navigate_fixture(&mut engine, port);
    assert!(engine.chrome.as_ref().unwrap().consent_hold().is_none());
}

/// A person approves a whole run before it starts. In-plan requests reach
/// the server with no hold and no token; the others wait as always.
#[test]
fn consent_run_in_chrome_releases_in_plan_requests_without_waiting() {
    if crate::cdp::running_as_root() {
        eprintln!("skip: Chrome refuses root; run via nobody-test.sh");
        return;
    }
    use crate::human_approval::{self, tests::Fixture};
    let fx = Fixture::new();
    let (port, effects) = fixture();
    let (other_port, other_effects) = fixture();
    let mut engine = Engine::new();
    navigate_fixture(&mut engine, port);
    ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));

    let plan = human_approval::tests::plan("chrome", &format!("http://127.0.0.1:{port}"));
    let (plan_file, approval) = fx.approved_run(&plan);
    let run =
        json!({"id": "g", "op": "consent_run", "planFile": plan_file, "approvalFile": approval});
    // An agent's own signature opens nothing.
    let forged = fx.home.join("forged.json");
    let key = human_approval::SigningKey::throwaway();
    let by_agent = human_approval::RunApprovalFile::sign(&plan, &key).unwrap();
    std::fs::write(&forged, serde_json::to_vec(&by_agent).unwrap()).unwrap();
    let mut bad = run.clone();
    bad["approvalFile"] = json!(forged);
    let r = engine.execute(&bad);
    assert_eq!(r["error"]["code"], "GRANT_BAD_SIGNATURE", "{r}");
    eval(&mut engine, "send()");
    let list = held(&mut engine, 1);
    assert_eq!(list.len(), 1, "a refused run must change nothing");
    ok(
        &mut engine,
        json!({"id": "d", "op": "consent_deny", "heldId": list[0]["heldId"]}),
    );

    let opened = ok(&mut engine, run.clone());
    assert_eq!(opened["run"]["runId"], "chrome");
    let set =
        |amount: &str| format!("document.querySelector('[name=amount]').value='{amount}'; send()");
    for (n, amount) in ["10", "12"].into_iter().enumerate() {
        eval(&mut engine, &set(amount));
        assert!(pump_until(&mut engine, 5000, |_| effect_count(&effects) > n));
        let r = ok(&mut engine, json!({"id": "h", "op": "consent_held"}));
        assert_eq!(r["count"], 0, "an in-plan request had to wait: {r}");
        assert_eq!(r["run"]["released"], n + 1);
    }
    let bodies: Vec<String> = effects
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.0.clone())
        .collect();
    assert_eq!(bodies, ["item=book&amount=10", "item=book&amount=12"]);

    // Over the cap (22 of 25 is spent), and to another origin.
    eval(&mut engine, &set("4"));
    eval(
        &mut engine,
        &format!(
            "fetch('http://127.0.0.1:{other_port}/submit', {{method: 'POST', \
             body: new URLSearchParams('item=book&amount=1')}}).catch(() => {{}})"
        ),
    );
    let list = held(&mut engine, 2);
    let codes: Vec<&str> = list.iter().filter_map(|h| h["runCode"].as_str()).collect();
    assert_eq!(codes, ["GRANT_CAP_AMOUNT", "GRANT_ORIGIN"], "{list:?}");
    std::thread::sleep(Duration::from_millis(300));
    held(&mut engine, 2);
    assert_eq!(
        (effect_count(&effects), effect_count(&other_effects)),
        (2, 0)
    );

    let r = engine.execute(&run);
    assert_eq!(r["error"]["code"], "CONSENT_RUN_ACTIVE", "{r}");
    ok(
        &mut engine,
        json!({"id": "o", "op": "consent_hold", "on": false}),
    );
    ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));
    let r = engine.execute(&run);
    assert_eq!(r["error"]["code"], "GRANT_REPLAYED", "{r}");
    eval(&mut engine, &set("1"));
    assert_eq!(
        held(&mut engine, 1).len(),
        1,
        "a closed run let a request go"
    );
    assert_eq!(effect_count(&effects), 2);
}

/// An approved run is no way round the permission bundle.
#[test]
fn consent_run_in_chrome_never_beats_the_bundle_guard() {
    if crate::cdp::running_as_root() {
        eprintln!("skip: Chrome refuses root; run via nobody-test.sh");
        return;
    }
    use crate::human_approval::{self, tests::Fixture};
    let fx = Fixture::new();
    let (port, effects) = fixture();
    let (mut engine, _dir) = bundle_engine(&["navigate", "consent"]);
    engine.current_host = None;
    engine.current_url = None;
    navigate_fixture(&mut engine, port);
    ok(&mut engine, json!({"id": "c", "op": "consent_hold"}));
    // The bundle covers 127.0.0.1 only; the person approved localhost.
    let plan = human_approval::tests::plan("bundle", &format!("http://localhost:{port}"));
    let (plan_file, approval) = fx.approved_run(&plan);
    ok(
        &mut engine,
        json!({"id": "g", "op": "consent_run", "planFile": plan_file, "approvalFile": approval}),
    );
    eval(
        &mut engine,
        &format!(
            "fetch('http://localhost:{port}/submit', {{method: 'POST', \
             body: new URLSearchParams('item=book&amount=1')}}) \
             .catch(() => {{ document.title = 'blocked'; }})"
        ),
    );
    let blocked = pump_until(&mut engine, 5000, |e| {
        eval_value(e, "document.title") == "blocked"
    });
    assert!(blocked, "the foreign request was not blocked");
    let r = ok(&mut engine, json!({"id": "h", "op": "consent_held"}));
    assert_eq!(
        (&r["count"], &r["run"]["released"]),
        (&json!(0), &json!(0)),
        "{r}"
    );
    assert_eq!(effect_count(&effects), 0);
}
