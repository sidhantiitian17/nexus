//! WARM-RESET-01: provable warm-worker reset (BROWSER-GOAL §6
//! blocker 1, §5 "Warm-pool checkout").
//!
//! `reset` used to navigate the one page to about:blank, which left
//! cookies, storage, service workers and permissions in place for the
//! next lease. It now swaps the page for a fresh blank target inside a
//! brand-new `BrowserContext` (Target.createBrowserContext) and disposes
//! every earlier context (Target.disposeBrowserContext drops its whole
//! storage partition: cookies, local/session storage, IndexedDB, Cache
//! Storage, service workers, HTTP cache, permission grants). Default-
//! context pages left from the first lease are closed. The Chrome
//! process stays warm, so checkout costs one context + one target, not
//! a launch. Renderers are never shared across BrowserContexts
//! (Chromium keeps a RenderProcessHost per BrowserContext), so no
//! renderer survives into the next lease.
//!
//! Fail closed: if any step of the swap fails, or the bundle guard
//! cannot be re-armed on the new target, the whole browser is closed
//! and the next op cold-launches a fresh one. A reset never reports a
//! reused context.

use serde_json::json;
use std::time::Instant;

use super::{elapsed_ms, Engine, EngineError, OpSuccess};

impl Engine {
    /// The `reset` op: clear engine state and give the session a fresh,
    /// isolated browsing context in the warm browser.
    pub(super) fn op_reset_isolated(&mut self, timeout_ms: u64) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        if self.chrome.is_none() {
            // No browser yet (or a prelaunch still pending): nothing
            // of an earlier lease can exist in it.
            let mut ok = self.op_reset(timeout_ms)?;
            ok.data["isolation"] = json!("no_browser");
            ok.data["resetMs"] = json!(elapsed_ms(start));
            return Ok(ok);
        }
        let mut visited = self.visited_origins.clone();
        visited.extend(self.current_url.as_deref().and_then(super::origin_string));
        self.current_host = None;
        self.current_url = None;
        self.current_loader_id = None;
        self.clear_refs();
        self.epoch += 1;
        self.doc_gen += 1;
        self.snapshot.invalidate();
        self.isolated_context_id = None;
        self.observer_ready = false;
        self.helpers_ready = false;
        self.form_ready = false;
        self.upload_stage = None;

        let Some(chrome) = self.chrome.as_mut() else {
            return Err(EngineError::new(
                "BROWSER_UNAVAILABLE",
                "Chrome is not running",
            ));
        };
        let guard_active = self.fetch_guard_installed;
        // W3: consent hold mode survives the swap (re-armed below).
        let hold_ttl = crate::consent_hold::suspend_for_reset(chrome);
        let swap = chrome
            .swap_to_fresh_context(guard_active, timeout_ms)
            .and_then(|timings| {
                // Verify, do not trust: the new context's jar must read
                // back empty before anything reports it clean.
                chrome.cookie_jar_is_empty(timeout_ms).map(|()| timings)
            });
        let result = match swap {
            Ok(timings) => {
                self.fetch_guard_installed = false;
                let rearmed = self
                    .ensure_fetch_guard(timeout_ms)
                    .map_err(|e| e.code.to_string());
                let rearmed = rearmed.and_then(|()| match (hold_ttl, self.chrome.as_mut()) {
                    (Some(ttl), Some(c)) => {
                        crate::consent_hold::rearm_after_reset(c, ttl, timeout_ms)
                            .map_err(str::to_string)
                    }
                    _ => Ok(()),
                });
                match rearmed {
                    Ok(()) => {
                        reset_success(self.epoch, "fresh_context", Some(timings), start, None)
                    }
                    Err(code) => {
                        self.close_browser_fail_closed();
                        reset_success(self.epoch, "browser_closed", None, start, Some(code))
                    }
                }
            }
            Err(code) => {
                self.close_browser_fail_closed();
                reset_success(self.epoch, "browser_closed", None, start, Some(code))
            }
        };
        let mut result = result;
        // RESET-ISOLATION-01 evidence. The new context starts with no
        // cookie, storage or cache of any origin the last lease saw; a
        // closed browser proves nothing, so it claims nothing.
        let warm = result.data["isolation"] == "fresh_context";
        result.data["browserRunning"] = json!(warm);
        result.data["clearedOrigins"] = json!(if warm { visited.len() } else { 0 });
        result.data["cookiesCleared"] = json!(warm);
        result.data["cacheCleared"] = json!(warm);
        if warm {
            self.visited_origins.clear();
        }
        if hold_ttl.is_some() {
            result.data["consentHold"] = json!(warm);
            // W4: a closed browser re-arms hold mode on its next launch.
            result.data["consentHoldOnRelaunch"] = json!(!warm);
        }
        Ok(result)
    }

    /// W4: hold mode that was on comes back on a cold-launched browser
    /// before any page op runs; failing that, the browser is closed.
    pub(super) fn ensure_consent_hold(&mut self, timeout_ms: u64) -> Result<(), EngineError> {
        let Some(chrome) = self.chrome.as_mut() else {
            return Ok(());
        };
        match crate::consent_hold::rearm_on_launch(chrome, &self.consent_hold_memory, timeout_ms) {
            Ok(_) => Ok(()),
            Err(code) => {
                self.close_browser_fail_closed();
                Err(EngineError::new(
                    code,
                    "Could not re-arm consent hold mode on the new browser",
                ))
            }
        }
    }

    fn close_browser_fail_closed(&mut self) {
        self.fetch_guard_installed = false;
        if let Some(mut chrome) = self.chrome.take() {
            chrome.close();
        }
    }
}

fn reset_success(
    epoch: u64,
    isolation: &str,
    timings: Option<serde_json::Value>,
    start: Instant,
    fallback: Option<String>,
) -> OpSuccess {
    let mut data = json!({
        "reset": true,
        "epoch": epoch,
        "isolation": isolation,
        "resetMs": elapsed_ms(start),
    });
    if let Some(t) = timings {
        data["phases"] = t;
    }
    if let Some(code) = fallback {
        data["fallbackCode"] = json!(code);
    }
    OpSuccess {
        data,
        dispatch_ms: 0.0,
        confirm_ms: 0.0,
    }
}

#[cfg(test)]
mod tests {
    //! Leak canary with real Chrome (run as non-root via
    //! /home/claude/briefs/nobody-test.sh ... warm_reset). Every marker
    //! has a same-lease positive control, so "absent after reset" is
    //! not trivially true.
    use super::super::Engine;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const DL_NAME: &str = "nx-canary-download.txt";

    #[derive(Default)]
    struct ServerLog {
        hits: BTreeMap<String, usize>,
        cookies: Vec<(String, String)>,
    }

    struct Fixture {
        port: u16,
        log: Arc<Mutex<ServerLog>>,
    }

    impl Fixture {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture");
            let port = listener.local_addr().unwrap().port();
            let log = Arc::new(Mutex::new(ServerLog::default()));
            let log2 = Arc::clone(&log);
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let log3 = Arc::clone(&log2);
                    std::thread::spawn(move || serve(stream, &log3));
                }
            });
            Fixture { port, log }
        }

        fn origin(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        fn hits(&self, path: &str) -> usize {
            *self.log.lock().unwrap().hits.get(path).unwrap_or(&0)
        }

        fn cookie_seen_since(&self, idx: usize, path: &str) -> Vec<String> {
            self.log.lock().unwrap().cookies[idx..]
                .iter()
                .filter(|(p, _)| p == path)
                .map(|(_, c)| c.clone())
                .collect()
        }

        fn cookie_mark(&self) -> usize {
            self.log.lock().unwrap().cookies.len()
        }
    }

    fn serve(stream: TcpStream, log: &Arc<Mutex<ServerLog>>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut first = String::new();
        if reader.read_line(&mut first).is_err() {
            return;
        }
        let path = first
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .split('?')
            .next()
            .unwrap_or("/")
            .to_string();
        let mut cookie = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let t = line.trim_end();
            if t.is_empty() {
                break;
            }
            if let Some((k, v)) = t.split_once(':') {
                if k.eq_ignore_ascii_case("cookie") {
                    cookie = v.trim().to_string();
                }
            }
        }
        {
            let mut l = log.lock().unwrap();
            *l.hits.entry(path.clone()).or_insert(0) += 1;
            l.cookies.push((path.clone(), cookie));
        }
        let (ctype, extra, body): (&str, String, String) = match path.as_str() {
            "/" => (
                "text/html",
                "Cache-Control: no-store\r\n".to_string(),
                format!(
                    "<!doctype html><html><head><link rel=icon href=data:,></head><body>\
                     <a id=dl href=\"/dl\" download=\"{DL_NAME}\">dl</a></body></html>"
                ),
            ),
            "/sw.js" => (
                "text/javascript",
                "Cache-Control: no-store\r\n".to_string(),
                "self.addEventListener('fetch', () => {});".to_string(),
            ),
            "/setcookie" => (
                "text/plain",
                "Set-Cookie: nxsrv=1; Path=/; Max-Age=3600; HttpOnly\r\nCache-Control: no-store\r\n"
                    .to_string(),
                "ok".to_string(),
            ),
            "/cacheable" => (
                "text/plain",
                "Cache-Control: public, max-age=3600\r\n".to_string(),
                "cached".to_string(),
            ),
            "/dl" => (
                "application/octet-stream",
                format!("Content-Disposition: attachment; filename=\"{DL_NAME}\"\r\nCache-Control: no-store\r\n"),
                "nx-canary-download".to_string(),
            ),
            _ => (
                "text/plain",
                "Cache-Control: no-store\r\n".to_string(),
                "echo".to_string(),
            ),
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}",
            body.len()
        );
        let mut s = stream;
        let _ = s.write_all(resp.as_bytes());
        let _ = s.flush();
    }

    fn eval(engine: &mut Engine, expr: &str) -> Value {
        let chrome = engine.chrome.as_mut().expect("chrome running");
        let res = chrome
            .call(
                "Runtime.evaluate",
                json!({"expression": expr, "awaitPromise": true, "returnByValue": true}),
                10_000,
            )
            .unwrap_or_else(|e| panic!("evaluate failed: {e}"));
        if res.get("exceptionDetails").is_some() {
            panic!("page exception: {res}");
        }
        res["result"]["value"].clone()
    }

    fn navigate(engine: &mut Engine, url: &str) {
        let resp = engine.execute(&json!({"op": "navigate", "url": url, "timeoutMs": 15000}));
        assert_eq!(resp["ok"], true, "navigate failed: {resp}");
    }

    fn reset(engine: &mut Engine) -> Value {
        let resp = engine.execute(&json!({"op": "reset", "timeoutMs": 15000}));
        assert_eq!(resp["ok"], true, "reset failed: {resp}");
        resp
    }

    /// The current target's BrowserContext id, or None for the
    /// default context (which CDP methods address by omission).
    fn current_ctx(engine: &mut Engine) -> Option<String> {
        let chrome = engine.chrome.as_mut().expect("chrome");
        let tid = chrome.main_target_for_test().expect("main target");
        let info = chrome
            .browser_call("Target.getTargetInfo", json!({"targetId": tid}), 5000)
            .expect("target info");
        let ctx = info["targetInfo"]["browserContextId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let list = chrome
            .browser_call("Target.getBrowserContexts", json!({}), 5000)
            .expect("contexts");
        let created = list["browserContextIds"]
            .as_array()
            .map(|a| a.iter().any(|v| v.as_str() == Some(ctx.as_str())))
            .unwrap_or(false);
        created.then_some(ctx)
    }

    const SEED_JS: &str = r#"(async () => {
  document.cookie = 'nxcanary=1; path=/; max-age=3600';
  localStorage.setItem('nxcanary', '1');
  sessionStorage.setItem('nxcanary', '1');
  await new Promise((res, rej) => {
    const r = indexedDB.open('nxcanary', 1);
    r.onupgradeneeded = () => r.result.createObjectStore('s');
    r.onerror = () => rej(r.error);
    r.onsuccess = () => {
      const tx = r.result.transaction('s', 'readwrite');
      tx.objectStore('s').put('1', 'k');
      tx.oncomplete = () => { r.result.close(); res(); };
      tx.onerror = () => rej(tx.error);
    };
  });
  const c = await caches.open('nxcanary');
  await c.put('/nxcanary-cache', new Response('1'));
  await navigator.serviceWorker.register('/sw.js');
  await navigator.serviceWorker.ready;
  await fetch('/setcookie');
  await fetch('/cacheable');
  return 'seeded';
})()"#;

    const PROBE_JS: &str = r#"(async () => {
  const out = {};
  out.cookie = document.cookie.includes('nxcanary=1');
  out.localStorage = localStorage.getItem('nxcanary') === '1';
  out.sessionStorage = sessionStorage.getItem('nxcanary') === '1';
  out.indexedDB = (await indexedDB.databases()).some(d => d.name === 'nxcanary');
  out.cacheStorage = (await caches.keys()).includes('nxcanary');
  out.serviceWorker = (await navigator.serviceWorker.getRegistrations()).length > 0;
  out.geolocation = (await navigator.permissions.query({name: 'geolocation'})).state === 'granted';
  out.notifications = Notification.permission === 'granted';
  await fetch('/echo');
  return out;
})()"#;

    const SURFACES: &[&str] = &[
        "cookie",
        "localStorage",
        "sessionStorage",
        "indexedDB",
        "cacheStorage",
        "serviceWorker",
        "geolocation",
        "notifications",
        "httpOnlyCookie",
        "httpCache",
        "download",
    ];

    fn find_named(root: &Path, name: &str, depth: usize, out: &mut Vec<PathBuf>) {
        if depth == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(root) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let fname = e.file_name().to_string_lossy().to_string();
            if fname.starts_with(name.trim_end_matches(".txt")) {
                out.push(p.clone());
            }
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                find_named(&p, name, depth - 1, out);
            }
        }
    }

    fn downloads_anywhere(engine: &Engine, dl_dir: &Path) -> usize {
        let mut roots: Vec<PathBuf> = vec![dl_dir.to_path_buf()];
        if let Some(h) = engine
            .chrome
            .as_ref()
            .and_then(|c| c.ephemeral_home_for_test())
        {
            roots.push(h);
        }
        if let Ok(h) = std::env::var("HOME") {
            roots.push(PathBuf::from(h));
        }
        let mut found = Vec::new();
        for r in roots {
            find_named(&r, DL_NAME, 6, &mut found);
        }
        found.sort();
        found.dedup();
        found.len()
    }

    /// A download navigation (attachment response never commits, the
    /// page stays put). Trusted, so no user-gesture throttling.
    fn trigger_download(engine: &mut Engine, fx: &Fixture) {
        let chrome = engine.chrome.as_mut().unwrap();
        let _ = chrome.call(
            "Page.navigate",
            json!({"url": format!("{}/dl", fx.origin())}),
            5000,
        );
    }

    /// Seed every surface in the current lease (downloads allowed into
    /// `dl_dir`). Returns whether the seeded download landed: that is
    /// the download positive control (a second download in the same
    /// tab would hit Chrome's automatic-download throttle instead).
    fn seed(engine: &mut Engine, fx: &Fixture, dl_dir: &Path) -> bool {
        assert_eq!(eval(engine, SEED_JS), "seeded");
        let ctx = current_ctx(engine);
        let chrome = engine.chrome.as_mut().unwrap();
        let mut grant = json!({
            "origin": fx.origin(),
            "permissions": ["geolocation", "notifications"],
        });
        let mut dl = json!({"behavior": "allow", "downloadPath": dl_dir.to_string_lossy()});
        if let Some(c) = &ctx {
            grant["browserContextId"] = json!(c);
            dl["browserContextId"] = json!(c);
        }
        chrome
            .browser_call("Browser.grantPermissions", grant, 5000)
            .expect("grant permissions");
        chrome
            .browser_call("Browser.setDownloadBehavior", dl, 5000)
            .expect("allow downloads");
        let before = downloads_anywhere(engine, dl_dir);
        trigger_download(engine, fx);
        let deadline = Instant::now() + Duration::from_secs(8);
        while downloads_anywhere(engine, dl_dir) <= before && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        downloads_anywhere(engine, dl_dir) > before
    }

    /// Probe every surface; true = the marker is visible in this lease.
    fn probe(
        engine: &mut Engine,
        fx: &Fixture,
        dl_dir: &Path,
        seeded_download: Option<bool>,
    ) -> BTreeMap<String, bool> {
        let mark = fx.cookie_mark();
        let cache_before = fx.hits("/cacheable");
        let v = eval(engine, PROBE_JS);
        let mut out: BTreeMap<String, bool> = BTreeMap::new();
        for k in [
            "cookie",
            "localStorage",
            "sessionStorage",
            "indexedDB",
            "cacheStorage",
            "serviceWorker",
            "geolocation",
            "notifications",
        ] {
            out.insert(k.to_string(), v[k].as_bool().expect("probe bool"));
        }
        let echo = fx.cookie_seen_since(mark, "/echo");
        out.insert(
            "httpOnlyCookie".to_string(),
            echo.iter().any(|c| c.contains("nxsrv=1")),
        );
        // HTTP cache: a cached response never reaches the server.
        eval(engine, "fetch('/cacheable').then(r => r.text())");
        out.insert(
            "httpCache".to_string(),
            fx.hits("/cacheable") == cache_before,
        );
        // Download: does this lease inherit the right to drop files?
        if let Some(landed) = seeded_download {
            out.insert("download".to_string(), landed);
            return out;
        }
        let before = downloads_anywhere(engine, dl_dir);
        trigger_download(engine, fx);
        std::thread::sleep(Duration::from_millis(1500));
        out.insert(
            "download".to_string(),
            downloads_anywhere(engine, dl_dir) > before,
        );
        out
    }

    fn assert_all(report: &BTreeMap<String, bool>, want: bool, phase: &str) {
        let bad: Vec<&String> = SURFACES
            .iter()
            .filter_map(|s| report.get_key_value(*s))
            .filter(|(_, v)| **v != want)
            // The light engine keeps no HTTP cache and cannot write a
            // download outside its own folder.
            .filter(|(k, _)| {
                !(want && crate::moli::wanted() && ["httpCache", "download"].contains(&k.as_str()))
            })
            .map(|(k, _)| k)
            .collect();
        assert_eq!(report.len(), SURFACES.len(), "{phase}: missing surfaces");
        assert!(
            bad.is_empty(),
            "{phase}: surfaces {bad:?} != {want}; full {report:?}"
        );
    }

    fn launch_engine(fx: &Fixture) -> Engine {
        let mut engine = Engine::new();
        let guard = crate::cdp::CHROME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        navigate(&mut engine, &format!("{}/", fx.origin()));
        drop(guard);
        engine
    }

    fn page_targets(engine: &mut Engine) -> Vec<Value> {
        let chrome = engine.chrome.as_mut().unwrap();
        let t = chrome
            .browser_call("Target.getTargets", json!({}), 5000)
            .expect("targets");
        t["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["type"] == "page")
            .cloned()
            .collect()
    }

    #[test]
    fn warm_reset_leak_canary_in_chrome() {
        let fx = Fixture::start();
        let url = format!("{}/", fx.origin());
        let dl1 = tempfile::tempdir().unwrap();
        let dl2 = tempfile::tempdir().unwrap();
        let mut engine = launch_engine(&fx);
        let pid = engine.chrome.as_ref().unwrap().browser_pid();

        // Lease 1 lives in the launch (default) context.
        let landed = seed(&mut engine, &fx, dl1.path());
        let control1 = probe(&mut engine, &fx, dl1.path(), Some(landed));
        assert_all(&control1, true, "lease1 positive control");

        let r = reset(&mut engine);
        assert_eq!(r["result"]["isolation"], "fresh_context", "{r}");
        let mark = fx.cookie_mark();
        navigate(&mut engine, &url);
        assert!(
            fx.cookie_seen_since(mark, "/").iter().all(|c| c.is_empty()),
            "lease2 navigation carried cookies"
        );
        let lease2 = probe(&mut engine, &fx, dl1.path(), None);
        assert_all(&lease2, false, "lease2 after default-context lease");

        // Lease 2 -> 3: fresh context to fresh context.
        // A real navigation resets Chrome's per-tab download throttle.
        navigate(&mut engine, &url);
        let landed = seed(&mut engine, &fx, dl2.path());
        let control2 = probe(&mut engine, &fx, dl2.path(), Some(landed));
        assert_all(&control2, true, "lease2 positive control");
        let r = reset(&mut engine);
        assert_eq!(r["result"]["isolation"], "fresh_context", "{r}");
        navigate(&mut engine, &url);
        let lease3 = probe(&mut engine, &fx, dl2.path(), None);
        assert_all(&lease3, false, "lease3 after fresh-context lease");

        // Same warm browser process, and only the live lease remains.
        assert_eq!(engine.chrome.as_ref().unwrap().browser_pid(), pid);
        assert_eq!(page_targets(&mut engine).len(), 1, "stale page targets");
        let ctxs = engine
            .chrome
            .as_mut()
            .unwrap()
            .browser_call("Target.getBrowserContexts", json!({}), 5000)
            .unwrap();
        assert_eq!(
            ctxs["browserContextIds"].as_array().unwrap().len(),
            1,
            "old contexts not disposed: {ctxs}"
        );
        let _ = engine.execute(&json!({"op": "exit"}));
    }

    fn gated_engine(dir: &Path) -> Engine {
        use crate::bundle::{append_bundle, Bundle, Chunk, Manifest};
        let path = dir.join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let manifest = Manifest {
            task: "Warm reset fixture".into(),
            currency: None,
            expires_unix: now + 3600,
            chunks: vec![Chunk {
                title: "Fixture".into(),
                sites: vec!["127.0.0.1".into()],
                actions: vec!["navigate".into(), "extract".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut bundle = Bundle::declare(manifest, now).unwrap();
        bundle.approve_for(&path, now).unwrap();
        append_bundle(&path, &bundle).unwrap();
        let mut engine = Engine::new();
        engine.bundle_id = Some(bundle.id.clone());
        engine.bundle_path = path;
        engine
    }

    /// Bundle mode: the swap must re-arm the Fetch guard and popup
    /// auto-attach on the new target, and the new context must stay
    /// behind the egress gate. A page-initiated request to a foreign
    /// host (localhost is outside the 127.0.0.1 bundle) must never
    /// reach the server after reset; a declared one must.
    #[test]
    fn warm_reset_rearms_bundle_guard_in_chrome() {
        let fx = Fixture::start();
        let dir = tempfile::tempdir().unwrap();
        let mut engine = gated_engine(dir.path());
        let guard = crate::cdp::CHROME_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        navigate(&mut engine, &format!("{}/", fx.origin()));
        drop(guard);
        assert!(engine.fetch_guard_installed);
        for round in 0..2 {
            let r = reset(&mut engine);
            assert_eq!(
                r["result"]["isolation"], "fresh_context",
                "round {round}: {r}"
            );
            assert!(engine.fetch_guard_installed, "guard re-armed");
            navigate(&mut engine, &format!("{}/", fx.origin()));
            let foreign = format!("http://localhost:{}/foreign{round}", fx.port);
            let declared = format!("{}/declared{round}", fx.origin());
            let js = format!(
                "(async () => {{ try {{ await fetch('{foreign}', {{mode: 'no-cors'}}); }} catch (_) {{}} \
                 await fetch('{declared}'); await new Promise(r => setTimeout(r, 500)); return 1; }})()"
            );
            let chrome = engine.chrome.as_ref().unwrap();
            let blocked_before = chrome.fetch_blocked();
            let gate_before = chrome.proxy_egress_stats().expect("egress gate").allowed;
            eval(&mut engine, &js);
            // A new page in the lease's context must hit the re-armed
            // auto-attach guard (stands in for a page-opened popup;
            // headless blocks gesture-less window.open).
            let ctx = current_ctx(&mut engine).expect("lease context");
            let chrome = engine.chrome.as_mut().unwrap();
            let _ = chrome.browser_call(
                "Target.createTarget",
                json!({"url": format!("{foreign}-popup"), "browserContextId": ctx}),
                5000,
            );
            let _ = chrome.browser_call("Target.getTargets", json!({}), 5000);
            std::thread::sleep(Duration::from_millis(500));
            let _ = chrome.browser_call("Target.getTargets", json!({}), 5000);
            let chrome = engine.chrome.as_ref().unwrap();
            let blocked_after = chrome.fetch_blocked();
            // The foreign fetch was stopped, and the new target's
            // auto-attach (armed together with Fetch.enable in
            // ensure_fetch_guard) caught the foreign page.
            assert!(
                blocked_after.egress > blocked_before.egress,
                "round {round}: foreign fetch not counted as blocked"
            );
            assert!(
                blocked_after.popup > blocked_before.popup,
                "round {round}: popup auto-attach not re-armed"
            );
            // The new context's traffic goes through the egress gate.
            assert!(
                chrome.proxy_egress_stats().unwrap().allowed > gate_before,
                "round {round}: new context bypassed the egress gate"
            );
            assert_eq!(fx.hits(&format!("/declared{round}")), 1, "declared request");
            assert_eq!(
                fx.hits(&format!("/foreign{round}")),
                0,
                "foreign fetch escaped after reset"
            );
            assert_eq!(
                fx.hits(&format!("/foreign{round}-popup")),
                0,
                "foreign popup escaped after reset"
            );
        }
        let _ = engine.execute(&json!({"op": "exit"}));
    }

    fn pct(sorted: &[f64], p: f64) -> f64 {
        let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
        sorted[idx]
    }

    /// WARM-RESET bench: lease checkout (reset op) -> page ready
    /// (navigate op returns after load) vs cold launch -> page ready,
    /// same run, same fixture. Run with --ignored --nocapture.
    #[test]
    #[ignore]
    fn warm_reset_bench_in_chrome() {
        let fx = Fixture::start();
        let url = format!("{}/", fx.origin());
        let iters: usize = std::env::var("NX_WARM_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);
        let cold_iters: usize = std::env::var("NX_COLD_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(10);
        let mut engine = launch_engine(&fx);
        let mut warm = Vec::new();
        let mut reset_only = Vec::new();
        let mut nav_only = Vec::new();
        let mut phases: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for _ in 0..iters {
            let t = Instant::now();
            let r = reset(&mut engine);
            assert_eq!(r["result"]["isolation"], "fresh_context");
            if let Some(ph) = r["result"]["phases"].as_object() {
                for (k, v) in ph {
                    if k.ends_with("Ms") || k.ends_with("Waits") {
                        phases
                            .entry(k.clone())
                            .or_default()
                            .push(v.as_f64().unwrap_or(0.0));
                    }
                }
            }
            reset_only.push(t.elapsed().as_secs_f64() * 1000.0);
            let n = Instant::now();
            navigate(&mut engine, &url);
            nav_only.push(n.elapsed().as_secs_f64() * 1000.0);
            warm.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let _ = engine.execute(&json!({"op": "exit"}));
        let mut cold = Vec::new();
        for _ in 0..cold_iters {
            let t = Instant::now();
            let mut e = Engine::new();
            navigate(&mut e, &url);
            cold.push(t.elapsed().as_secs_f64() * 1000.0);
            let _ = e.execute(&json!({"op": "exit"}));
        }
        for v in [&mut warm, &mut reset_only, &mut nav_only, &mut cold] {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        }
        for (k, v) in phases.iter_mut() {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "WARM-RESET-PHASE {k} p50={:.1}ms p95={:.1}ms",
                pct(v, 0.5),
                pct(v, 0.95)
            );
        }
        println!(
            "WARM-RESET-BENCH warm checkout->ready n={} p50={:.1}ms p95={:.1}ms | reset-only (release) p50={:.1}ms p95={:.1}ms | pooled checkout->ready (navigate after release-time reset) p50={:.1}ms p95={:.1}ms | cold launch->ready n={} p50={:.1}ms p95={:.1}ms | ratio p50 {:.1}x",
            warm.len(),
            pct(&warm, 0.5),
            pct(&warm, 0.95),
            pct(&reset_only, 0.5),
            pct(&reset_only, 0.95),
            pct(&nav_only, 0.5),
            pct(&nav_only, 0.95),
            cold.len(),
            pct(&cold, 0.5),
            pct(&cold, 0.95),
            pct(&cold, 0.5) / pct(&warm, 0.5)
        );
    }
}
