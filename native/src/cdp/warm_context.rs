//! WARM-RESET-01: per-lease fresh BrowserContext on a warm Chrome.
//! See engine/warm_reset.rs for the contract and the leak canary.

use serde_json::{json, Value};
use std::time::{Duration, Instant};

use super::{remaining_ms, Chrome};

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

impl Chrome {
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
        if guard_active {
            self.browser_call(
                "Target.setAutoAttach",
                json!({ "autoAttach": false, "waitForDebuggerOnStart": false, "flatten": true }),
                rem(),
            )?;
        }
        if let Some(old) = self.session_id.take() {
            // Best effort: the old target is closed or disposed below.
            let _ = self.browser_call(
                "Target.detachFromTarget",
                json!({ "sessionId": old }),
                rem(),
            );
        }
        self.main_target_id = None;
        self.guarded_sessions.clear();
        self.pending_guarded_release.clear();
        self.main_frame_id = None;
        self.events.clear();

        // Round trip 1: new context + inventory of earlier leases.
        let t_ctx = Instant::now();
        let mut ctx_params = json!({ "disposeOnDetach": false });
        if let Some(gate) = self.egress_gate.as_ref() {
            // Never rely on inheritance for the egress gate: pin the
            // new context to the same SOCKS gate as the launch flags.
            ctx_params["proxyServer"] = json!(format!("socks5://127.0.0.1:{}", gate.port));
            ctx_params["proxyBypassList"] = json!("<-loopback>");
        }
        let first = self.browser_batch(
            &[
                ("Target.createBrowserContext", ctx_params),
                ("Target.getBrowserContexts", json!({})),
                ("Target.getTargets", json!({})),
            ],
            rem(),
        )?;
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

        // Round trip 2: the new target, pipelined with the teardown of
        // every earlier lease (createTarget overlaps disposal).
        let t_target = Instant::now();
        let mut cmds: Vec<(&str, Value)> = vec![(
            "Target.createTarget",
            json!({ "url": "about:blank", "browserContextId": ctx }),
        )];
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
        let t_dispose = Instant::now();
        // Target.closeTarget is asynchronous: poll until the pages are
        // gone or the deadline passes.
        while !self.foreign_pages(&ctx, rem())?.is_empty() {
            if remaining_ms(deadline) == 0 {
                return Err("RESET_STALE_TARGET".to_string());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let after = self.browser_call("Target.getBrowserContexts", json!({}), rem())?;
        let ids: Vec<&str> = after
            .get("browserContextIds")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if ids != [ctx.as_str()] {
            return Err("RESET_STALE_CONTEXT".to_string());
        }
        let dispose_ms = ms(t_dispose);

        let t_attach = Instant::now();
        let attach = self.browser_call(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
            rem(),
        )?;
        let session_id = attach
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "CDP_PROTOCOL_ERROR".to_string())?
            .to_string();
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
        // Nexus has no download feature: a warm lease never gets to
        // drop files on the worker's disk, whatever the default is.
        self.browser_call(
            "Browser.setDownloadBehavior",
            json!({ "behavior": "deny", "browserContextId": ctx }),
            rem(),
        )?;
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
        }))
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

    /// Page targets that do not belong to `ctx`.
    fn foreign_pages(&mut self, ctx: &str, timeout_ms: u64) -> Result<Vec<String>, String> {
        let res = self.browser_call("Target.getTargets", json!({}), timeout_ms)?;
        Ok(pages_outside(&res, ctx))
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
