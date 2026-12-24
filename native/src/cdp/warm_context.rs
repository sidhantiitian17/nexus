//! WARM-RESET-01: per-lease fresh BrowserContext on a warm Chrome.
//! See engine/warm_reset.rs for the contract and the leak canary.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::{remaining_ms, Chrome};

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

impl Chrome {
    /// The driven context's cookie jar, read back: Ok only when it is empty.
    pub(crate) fn cookie_jar_is_empty(&mut self, timeout_ms: u64) -> Result<(), String> {
        let all = self.call("Network.getAllCookies", json!({}), timeout_ms)?;
        match all.get("cookies").and_then(Value::as_array) {
            Some(c) if c.is_empty() => Ok(()),
            _ => Err("RESET_COOKIES_REMAIN".to_string()),
        }
    }

    /// Replace the driven page with a blank target in a brand-new
    /// BrowserContext and tear down every earlier lease: all created
    /// contexts are disposed (their whole storage partition goes) and
    /// every default-context page (the launch target) is closed.
    /// The browser process stays warm. Fails closed: any error leaves
    /// the caller to close the whole browser.
    ///
    /// `guard_active`: the engine armed bundle mode (Fetch guard +
    /// browser-level auto-attach). Auto-attach is switched off for the
    /// swap so the new main target is not treated as a popup; the
    /// engine re-arms both on the new session right after. During the
    /// window the only live page is the new about:blank target, which
    /// nothing navigates.
    pub(crate) fn swap_to_fresh_context(
        &mut self,
        guard_active: bool,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        if self.closed {
            return Err("CDP_CLOSED".to_string());
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
        let rem = || remaining_ms(deadline).max(1);
        let t0 = Instant::now();
        if let Some(old) = self.session_id.take() {
            // Fire-and-forget: the old target is closed or disposed
            // below either way; its late response is ignored by id.
            let _ =
                self.write_detached("Target.detachFromTarget", json!({ "sessionId": old }), None);
        }
        self.main_target_id = None;
        self.guarded_sessions.clear();
        self.pending_guarded_release.clear();
        self.main_frame_id = None;
        self.events.clear();

        // Round trip 1: (guard off) + new context + inventory of
        // earlier leases. Chrome runs one session's commands in order,
        // so auto-attach is off before the createTarget of RT2.
        let t_ctx = Instant::now();
        let mut ctx_params = json!({ "disposeOnDetach": false });
        if let Some(gate) = self.egress_gate.as_ref() {
            // Never rely on inheritance for the egress gate: pin the
            // new context to the same SOCKS gate as the launch flags.
            ctx_params["proxyServer"] = json!(format!("socks5://127.0.0.1:{}", gate.port));
            ctx_params["proxyBypassList"] = json!("<-loopback>");
        }
        let mut cmds: Vec<(&str, Value)> = Vec::with_capacity(4);
        if guard_active {
            cmds.push((
                "Target.setAutoAttach",
                json!({ "autoAttach": false, "waitForDebuggerOnStart": false, "flatten": true }),
            ));
        }
        let skip = cmds.len();
        cmds.push(("Target.createBrowserContext", ctx_params));
        cmds.push(("Target.getBrowserContexts", json!({})));
        cmds.push(("Target.getTargets", json!({})));
        let first = self.browser_batch(&cmds, rem())?;
        let first = &first[skip..];
        let ctx = first[0]
            .get("browserContextId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CDP_PROTOCOL_ERROR".to_string())?
            .to_string();
        let old_ctxs: Vec<String> = first[1]
            .get("browserContextIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|c| *c != ctx)
            .map(str::to_string)
            .collect();
        // Only default-context pages need closing: pages of created
        // contexts go with their context's disposal.
        let old_pages: Vec<String> = default_pages(&first[2], &ctx, &old_ctxs);
        let ctx_ms = ms(t_ctx);

        // Round trip 2: the new target and its download deny,
        // pipelined with the teardown of every earlier lease.
        // disposeBrowserContext answers once the context is gone;
        // closeTarget answers before the page is gone (async).
        let t_target = Instant::now();
        let mut cmds: Vec<(&str, Value)> = vec![
            (
                "Target.createTarget",
                json!({ "url": "about:blank", "browserContextId": ctx }),
            ),
            // Nexus has no download feature: a warm lease never gets
            // to drop files on the worker's disk, whatever the default.
            (
                "Browser.setDownloadBehavior",
                json!({ "behavior": "deny", "browserContextId": ctx }),
            ),
        ];
        for c in &old_ctxs {
            cmds.push((
                "Target.disposeBrowserContext",
                json!({ "browserContextId": c }),
            ));
        }
        for t in &old_pages {
            cmds.push(("Target.closeTarget", json!({ "targetId": t })));
        }
        let results = self.browser_batch(&cmds, rem())?;
        let target_id = results[0]
            .get("targetId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CDP_PROTOCOL_ERROR".to_string())?
            .to_string();
        let disposed = old_ctxs.len() as u64;
        let closed_pages = old_pages.len() as u64;
        let target_ms = ms(t_target);

        // Round trip 3: the teardown proof (only the new context
        // listed, no page outside it), pipelined with the attach.
        // The proof still gates the lease: any failure returns Err
        // and the caller closes the browser.
        let t_dispose = Instant::now();
        let proof = self.browser_batch(
            &[
                ("Target.getTargets", json!({})),
                ("Target.getBrowserContexts", json!({})),
                (
                    "Target.attachToTarget",
                    json!({ "targetId": target_id, "flatten": true }),
                ),
            ],
            rem(),
        )?;
        let session_id = proof[2]
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CDP_PROTOCOL_ERROR".to_string())?
            .to_string();
        let mut targets = proof[0].clone();
        let mut contexts = proof[1].clone();
        let mut waits = 0u64;
        if !pages_outside(&targets, &ctx).is_empty() {
            // Event-driven wait (no sleep-poll): a closed page is
            // still listed until Chrome emits Target.targetDestroyed.
            waits += 1;
            self.await_pages_destroyed(&ctx, deadline)?;
            let again = self.browser_batch(
                &[
                    ("Target.getTargets", json!({})),
                    ("Target.getBrowserContexts", json!({})),
                    ("Target.setDiscoverTargets", json!({ "discover": false })),
                ],
                rem(),
            )?;
            targets = again[0].clone();
            contexts = again[1].clone();
        }
        prove_teardown(&targets, &contexts, &ctx)?;
        let dispose_ms = ms(t_dispose);

        let t_attach = Instant::now();
        self.session_id = Some(session_id);
        self.main_target_id = Some(target_id);
        self.call_batch(
            &[
                ("Page.enable", json!({})),
                ("Page.setLifecycleEventsEnabled", json!({ "enabled": true })),
                ("Runtime.enable", json!({})),
                ("DOM.enable", json!({})),
                ("Network.enable", json!({})),
            ],
            rem(),
        )?;
        self.state_identity()?;
        let attach_ms = ms(t_attach);
        self.events.clear();
        Ok(json!({
            "contextAndInventoryMs": ctx_ms,
            "targetAndTeardownMs": target_ms,
            "verifyTeardownMs": dispose_ms,
            "attachEnableMs": attach_ms,
            "totalMs": ms(t0),
            "disposedContexts": disposed,
            "closedPages": closed_pages,
            "teardownWaits": waits,
        }))
    }

    /// Switch target discovery on, take a fresh inventory in the same
    /// round trip (so no destruction can fall between the two), then
    /// read frames until every page outside `ctx` in that inventory has
    /// a Target.targetDestroyed event. Discovery stays on: the caller's
    /// next batch switches it off. Bounded by `deadline`.
    fn await_pages_destroyed(&mut self, ctx: &str, deadline: Instant) -> Result<(), String> {
        let res = self.browser_batch(
            &[
                ("Target.setDiscoverTargets", json!({ "discover": true })),
                ("Target.getTargets", json!({})),
            ],
            remaining_ms(deadline).max(1),
        )?;
        let mut waiting: HashSet<String> = pages_outside(&res[1], ctx).into_iter().collect();
        while !waiting.is_empty() {
            let msg = self.read_frame_deadline(deadline).map_err(|e| {
                if e == "CDP_TIMEOUT" {
                    "RESET_STALE_TARGET".to_string()
                } else {
                    e
                }
            })?;
            if msg.get("method").and_then(Value::as_str) == Some("Target.targetDestroyed") {
                if let Some(id) = msg
                    .get("params")
                    .and_then(|p| p.get("targetId"))
                    .and_then(Value::as_str)
                {
                    waiting.remove(id);
                }
                continue;
            }
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    self.push_event(ev);
                }
            }
        }
        Ok(())
    }

    /// Browser-level pipelined batch: all commands in one write, all
    /// responses awaited; any error fails the whole batch.
    fn browser_batch(
        &mut self,
        cmds: &[(&str, Value)],
        timeout_ms: u64,
    ) -> Result<Vec<Value>, String> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut ids = Vec::with_capacity(cmds.len());
        let mut wire = Vec::new();
        for (method, params) in cmds {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            ids.push(id);
            let frame = json!({ "id": id, "method": method, "params": params });
            let mut bytes =
                serde_json::to_vec(&frame).map_err(|_| "CDP_SERIALIZE_ERROR".to_string())?;
            bytes.push(0);
            wire.extend_from_slice(&bytes);
        }
        self.write_all_deadline(&wire, deadline)?;
        let mut results: Vec<Option<Value>> = ids.iter().map(|_| None).collect();
        let mut remaining = ids.len();
        while remaining > 0 {
            let mut msg = self.read_frame_deadline(deadline)?;
            if let Some(msg_id) = msg.get("id").and_then(Value::as_u64) {
                if let Some(pos) = ids.iter().position(|&i| i == msg_id) {
                    if results[pos].is_none() {
                        if msg.get("error").is_some_and(|e| !e.is_null()) {
                            return Err("CDP_REMOTE_ERROR".to_string());
                        }
                        results[pos] =
                            Some(msg.get_mut("result").map(Value::take).unwrap_or(json!({})));
                        remaining -= 1;
                    }
                }
                continue;
            }
            if msg.get("method").is_some() {
                if let Some(ev) = self.handle_incoming(msg) {
                    self.push_event(ev);
                }
            }
        }
        Ok(results.into_iter().map(Option::unwrap_or_default).collect())
    }

    #[cfg(test)]
    pub(crate) fn main_target_for_test(&self) -> Option<String> {
        self.main_target_id.clone()
    }

    #[cfg(test)]
    pub(crate) fn ephemeral_home_for_test(&self) -> Option<std::path::PathBuf> {
        self.ephemeral_home.clone()
    }
}

/// The teardown proof: no page target outside `ctx`, and `ctx` is
/// the only created BrowserContext left.
fn prove_teardown(targets: &Value, contexts: &Value, ctx: &str) -> Result<(), String> {
    if !pages_outside(targets, ctx).is_empty() {
        return Err("RESET_STALE_TARGET".to_string());
    }
    let ids: Vec<&str> = contexts
        .get("browserContextIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if ids != [ctx] {
        return Err("RESET_STALE_CONTEXT".to_string());
    }
    Ok(())
}

/// Page target ids in a Target.getTargets result outside `ctx`.
fn pages_outside(res: &Value, ctx: &str) -> Vec<String> {
    res.get("targetInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|i| i.get("type").and_then(Value::as_str) == Some("page"))
        .filter(|i| i.get("browserContextId").and_then(Value::as_str) != Some(ctx))
        .filter_map(|i| i.get("targetId").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// Page targets in neither `ctx` nor any of `created` (i.e. the
/// default context, which cannot be disposed).
fn default_pages(res: &Value, ctx: &str, created: &[String]) -> Vec<String> {
    res.get("targetInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|i| i.get("type").and_then(Value::as_str) == Some("page"))
        .filter(|i| {
            let c = i
                .get("browserContextId")
                .and_then(Value::as_str)
                .unwrap_or("");
            c != ctx && !created.iter().any(|k| k == c)
        })
        .filter_map(|i| i.get("targetId").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    //! Scripted-peer tests for the swap's round-trip shape and the
    //! event-driven teardown wait (no Chrome needed).
    use super::super::chrome_discovery_tests::{init_test_chrome, peer_read_frame, peer_write};
    use serde_json::{json, Value};
    use std::os::unix::io::RawFd;

    fn read_batch(peer: RawFd, buf: &mut Vec<u8>, n: usize) -> Vec<Value> {
        (0..n).map(|_| peer_read_frame(peer, buf)).collect()
    }

    fn methods(frames: &[Value]) -> Vec<String> {
        frames
            .iter()
            .map(|f| f["method"].as_str().unwrap().to_string())
            .collect()
    }

    fn page(id: &str, ctx: &str) -> Value {
        json!({"targetId": id, "type": "page", "browserContextId": ctx, "url": "about:blank"})
    }

    /// RT1 + RT2 of a first-lease swap: the launch page T-OLD lives in
    /// the default context D0 (never listed by getBrowserContexts).
    fn answer_rt1_rt2(peer: RawFd, buf: &mut Vec<u8>) {
        let f = read_batch(peer, buf, 3);
        assert_eq!(
            methods(&f),
            [
                "Target.createBrowserContext",
                "Target.getBrowserContexts",
                "Target.getTargets"
            ]
        );
        peer_write(
            peer,
            &[
                json!({"id": f[0]["id"], "result": {"browserContextId": "C2"}}),
                json!({"id": f[1]["id"], "result": {"browserContextIds": ["C2"]}}),
                json!({"id": f[2]["id"], "result": {"targetInfos": [page("T-OLD", "D0")]}}),
            ],
        );
        let f = read_batch(peer, buf, 3);
        assert_eq!(
            methods(&f),
            [
                "Target.createTarget",
                "Browser.setDownloadBehavior",
                "Target.closeTarget"
            ]
        );
        assert_eq!(f[1]["params"]["behavior"], "deny");
        assert_eq!(f[1]["params"]["browserContextId"], "C2");
        assert_eq!(f[2]["params"]["targetId"], "T-OLD");
        peer_write(
            peer,
            &[
                json!({"id": f[0]["id"], "result": {"targetId": "T-NEW"}}),
                json!({"id": f[1]["id"], "result": {}}),
                json!({"id": f[2]["id"], "result": {"success": true}}),
            ],
        );
    }

    /// RT3: teardown proof pipelined with attach.
    fn answer_rt3(peer: RawFd, buf: &mut Vec<u8>, targets: Value, ctxs: Value) {
        let f = read_batch(peer, buf, 3);
        assert_eq!(
            methods(&f),
            [
                "Target.getTargets",
                "Target.getBrowserContexts",
                "Target.attachToTarget"
            ]
        );
        assert_eq!(f[2]["params"]["targetId"], "T-NEW");
        peer_write(
            peer,
            &[
                json!({"id": f[0]["id"], "result": {"targetInfos": targets}}),
                json!({"id": f[1]["id"], "result": {"browserContextIds": ctxs}}),
                json!({"id": f[2]["id"], "result": {"sessionId": "S2"}}),
            ],
        );
    }

    fn answer_enables(peer: RawFd, buf: &mut Vec<u8>) {
        let f = read_batch(peer, buf, 5);
        assert_eq!(f[0]["method"], "Page.enable");
        assert!(f.iter().all(|x| x["sessionId"] == "S2"));
        let resp: Vec<Value> = f
            .iter()
            .map(|x| json!({"id": x["id"], "sessionId": "S2", "result": {}}))
            .collect();
        peer_write(peer, &resp);
    }

    #[test]
    fn swap_fast_path_is_four_round_trips_with_one_proof() {
        let (mut chrome, peer) = init_test_chrome();
        let t = std::thread::spawn(move || {
            let mut buf = Vec::new();
            answer_rt1_rt2(peer, &mut buf);
            answer_rt3(peer, &mut buf, json!([page("T-NEW", "C2")]), json!(["C2"]));
            answer_enables(peer, &mut buf);
            std::thread::sleep(std::time::Duration::from_millis(100));
            unsafe { libc::close(peer) };
        });
        let out = chrome.swap_to_fresh_context(false, 5000).expect("swap ok");
        t.join().unwrap();
        assert_eq!(out["teardownWaits"], 0, "{out}");
        assert_eq!(out["closedPages"], 1);
        assert_eq!(chrome.main_target_for_test().as_deref(), Some("T-NEW"));
    }

    /// closeTarget is asynchronous: the launch page can still be
    /// listed at proof time. The swap must wait for its
    /// Target.targetDestroyed event (not sleep-poll), then prove again.
    #[test]
    fn swap_waits_for_target_destroyed_event_then_proves_again() {
        let (mut chrome, peer) = init_test_chrome();
        let t = std::thread::spawn(move || {
            let mut buf = Vec::new();
            answer_rt1_rt2(peer, &mut buf);
            answer_rt3(
                peer,
                &mut buf,
                json!([page("T-OLD", "D0"), page("T-NEW", "C2")]),
                json!(["C2"]),
            );
            let f = read_batch(peer, &mut buf, 2);
            assert_eq!(
                methods(&f),
                ["Target.setDiscoverTargets", "Target.getTargets"]
            );
            assert_eq!(f[0]["params"]["discover"], true);
            peer_write(
                peer,
                &[
                    json!({"id": f[0]["id"], "result": {}}),
                    json!({"id": f[1]["id"], "result": {"targetInfos": [page("T-OLD", "D0"), page("T-NEW", "C2")]}}),
                ],
            );
            std::thread::sleep(std::time::Duration::from_millis(40));
            peer_write(
                peer,
                &[json!({"method": "Target.targetDestroyed", "params": {"targetId": "T-OLD"}})],
            );
            let f = read_batch(peer, &mut buf, 3);
            assert_eq!(
                methods(&f),
                [
                    "Target.getTargets",
                    "Target.getBrowserContexts",
                    "Target.setDiscoverTargets"
                ]
            );
            assert_eq!(f[2]["params"]["discover"], false);
            peer_write(
                peer,
                &[
                    json!({"id": f[0]["id"], "result": {"targetInfos": [page("T-NEW", "C2")]}}),
                    json!({"id": f[1]["id"], "result": {"browserContextIds": ["C2"]}}),
                    json!({"id": f[2]["id"], "result": {}}),
                ],
            );
            answer_enables(peer, &mut buf);
            std::thread::sleep(std::time::Duration::from_millis(100));
            unsafe { libc::close(peer) };
        });
        let out = chrome.swap_to_fresh_context(false, 5000).expect("swap ok");
        t.join().unwrap();
        assert_eq!(out["teardownWaits"], 1, "{out}");
    }

    #[test]
    fn swap_fails_closed_when_destroy_event_never_comes() {
        let (mut chrome, peer) = init_test_chrome();
        let _t = std::thread::spawn(move || {
            let mut buf = Vec::new();
            answer_rt1_rt2(peer, &mut buf);
            answer_rt3(
                peer,
                &mut buf,
                json!([page("T-OLD", "D0"), page("T-NEW", "C2")]),
                json!(["C2"]),
            );
            let f = read_batch(peer, &mut buf, 2);
            peer_write(
                peer,
                &[
                    json!({"id": f[0]["id"], "result": {}}),
                    json!({"id": f[1]["id"], "result": {"targetInfos": [page("T-OLD", "D0"), page("T-NEW", "C2")]}}),
                ],
            );
            std::thread::sleep(std::time::Duration::from_millis(2000));
            unsafe { libc::close(peer) };
        });
        let t0 = std::time::Instant::now();
        let err = chrome.swap_to_fresh_context(false, 600).unwrap_err();
        assert_eq!(err, "RESET_STALE_TARGET");
        assert!(t0.elapsed().as_millis() < 1500, "bounded by the deadline");
    }

    #[test]
    fn swap_fails_closed_when_old_context_survives() {
        let (mut chrome, peer) = init_test_chrome();
        let _t = std::thread::spawn(move || {
            let mut buf = Vec::new();
            answer_rt1_rt2(peer, &mut buf);
            answer_rt3(
                peer,
                &mut buf,
                json!([page("T-NEW", "C2")]),
                json!(["C1", "C2"]),
            );
            std::thread::sleep(std::time::Duration::from_millis(500));
            unsafe { libc::close(peer) };
        });
        let err = chrome.swap_to_fresh_context(false, 2000).unwrap_err();
        assert_eq!(err, "RESET_STALE_CONTEXT");
    }
}
