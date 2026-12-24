//! `select`, date and time `fill`, `upload`, `drag` and `scroll`.
//!
//! Each one is checked before it touches the page and read back after it, so
//! an answer is either a confirmed effect or a refusal with its reason. What a
//! page sends because of them goes through the same guard as after a click
//! (`bundle::send_allowed`). `upload` reads only files that the signed
//! permission lists by name, path and hash; see docs/PAGE-ACTIONS.md.

use serde_json::{json, Map, Value};
use std::io::Read as _;
use std::path::PathBuf;
use std::time::Instant;

use super::{
    elapsed_ms, extract_target_value, fill_prepare_error, map_cdp_error, normalize_target,
    object_call_params, sanitize_page_text_with, static_error_code, Engine, EngineError, OpSuccess,
    ResolvedTarget, SecretRegistry,
};

const JS: &str = include_str!("page_actions.js");
const MAX_ITEMS: usize = 64;
const MAX_UPLOAD_BYTES: u64 = 100 << 20;
/// A shorter way is a click with a shaking hand, not a drag.
const MIN_DRAG: f64 = 4.0;
const MAX_WAY: f64 = 100_000.0;

fn malformed(message: &str) -> EngineError {
    EngineError::new("MALFORMED_INPUT", message)
}

fn unconfirmed(op: &str, reason: &str) -> EngineError {
    EngineError::with_details(
        "EFFECT_NOT_CONFIRMED",
        format!("{op} was carried out, but the page does not show its effect"),
        json!({ "reason": reason }),
    )
}

fn unusable(op: &str, reason: &str) -> EngineError {
    if reason == "detached" {
        return EngineError::new("STALE_REF", format!("{op} target is detached"));
    }
    EngineError::with_details(
        "TARGET_NOT_USABLE",
        format!("{op} target cannot be used now ({reason})"),
        json!({ "reason": reason }),
    )
}

fn wrong_control(op: &str, use_op: &str) -> EngineError {
    EngineError::with_details(
        "WRONG_CONTROL",
        format!("This control does not take {op}; use {use_op}"),
        json!({ "useOp": use_op }),
    )
}

/// `fill` on a control that takes no typed text.
pub(super) fn fill_wrong_control(reason: &str) -> Option<EngineError> {
    let use_op = match reason {
        "use_select" => "select",
        "use_upload" => "upload",
        "use_click" => "click",
        _ => return None,
    };
    Some(wrong_control("fill", use_op))
}

/// One string or a list of them.
fn strings(v: &Value) -> Option<Vec<String>> {
    let list = match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().map(str::to_string))
            .collect::<Option<_>>()?,
        _ => return None,
    };
    (list.len() <= MAX_ITEMS && list.iter().all(|s| s.len() <= 4096)).then_some(list)
}

fn offset(v: &Value) -> Option<(f64, f64)> {
    let o = v.as_object()?;
    if o.is_empty() || o.keys().any(|k| k != "x" && k != "y") {
        return None;
    }
    let one = |k: &str| match o.get(k) {
        None => Some(0.0),
        Some(v) => v.as_f64().filter(|n| n.is_finite() && n.abs() <= MAX_WAY),
    };
    Some((one("x")?, one("y")?))
}

struct Choice {
    by: &'static str,
    items: Vec<String>,
}

fn select_args(obj: &Map<String, Value>) -> Result<Choice, EngineError> {
    let bad = || malformed("select requires exactly one of \"value\" or \"label\": text or a list");
    let (by, v) = match (obj.get("value"), obj.get("label")) {
        (Some(v), None) => ("value", v),
        (None, Some(v)) => ("label", v),
        _ => return Err(bad()),
    };
    let items = strings(v).ok_or_else(bad)?;
    Ok(Choice { by, items })
}

fn upload_args(obj: &Map<String, Value>) -> Result<Vec<String>, EngineError> {
    obj.get("file")
        .and_then(strings)
        .filter(|l| !l.is_empty())
        .ok_or_else(|| {
            malformed("upload requires \"file\": a name from the permission, or a list of them")
        })
}

enum Goal {
    To(Value),
    By(f64, f64),
}

fn drag_args(obj: &Map<String, Value>) -> Result<Goal, EngineError> {
    match (obj.get("to"), obj.get("by")) {
        (Some(to), None) => {
            normalize_target(to)?;
            Ok(Goal::To(to.clone()))
        }
        (None, Some(by)) => {
            let (x, y) = offset(by)
                .filter(|(x, y)| x.hypot(*y) >= MIN_DRAG)
                .ok_or_else(|| malformed("drag \"by\" needs x and y in pixels, 4 or more"))?;
            Ok(Goal::By(x, y))
        }
        _ => Err(malformed(
            "drag requires exactly one of \"to\" (a target) or \"by\" ({x, y})",
        )),
    }
}

fn scroll_args(obj: &Map<String, Value>) -> Result<Value, EngineError> {
    let whole = !["target", "ref", "selector"]
        .iter()
        .any(|k| obj.contains_key(*k));
    match (obj.get("to"), obj.get("by")) {
        (None, None) if !whole => Ok(json!({ "whole": false })),
        (Some(to), None) => match to.as_str() {
            Some(t @ ("top" | "bottom" | "left" | "right")) => {
                Ok(json!({ "whole": whole, "to": t }))
            }
            _ => Err(malformed("scroll \"to\" is top, bottom, left or right")),
        },
        (None, Some(by)) => offset(by)
            .filter(|(x, y)| *x != 0.0 || *y != 0.0)
            .map(|(x, y)| json!({ "whole": whole, "by": { "x": x, "y": y } }))
            .ok_or_else(|| malformed("scroll \"by\" needs x or y in pixels")),
        _ => Err(malformed(
            "scroll requires a target, \"to\" (top, bottom, left, right) or \"by\" ({x, y})",
        )),
    }
}

/// The part of a replay check that needs no page.
pub(super) fn check_step(op: &str, obj: &Map<String, Value>) -> Result<(), EngineError> {
    match op {
        "select" => select_args(obj).map(|_| ())?,
        "upload" => upload_args(obj).map(|_| ())?,
        "drag" => drag_args(obj).map(|_| ())?,
        _ => {
            if scroll_args(obj)?["whole"] == true {
                return Ok(());
            }
        }
    }
    normalize_target(extract_target_value(obj)?).map(|_| ())
}

/// Page text inside an error: cleaned, redacted and short.
fn clean(v: &mut Value, secrets: &SecretRegistry) {
    match v {
        Value::String(s) => *s = sanitize_page_text_with(s, 120, true, secrets).0,
        Value::Array(a) => a.iter_mut().for_each(|x| clean(x, secrets)),
        Value::Object(o) => o.values_mut().for_each(|x| clean(x, secrets)),
        _ => {}
    }
}

impl Engine {
    fn act(&mut self, on: &str, act: &str, arg: Value, ms: u64) -> Result<Value, EngineError> {
        let r = self.call_on_object(on, JS, vec![json!(act), arg], true, ms)?;
        Ok(r["result"]["value"].clone())
    }

    /// Two turns of the page's own loop, so that its handlers have run.
    fn page_turn(&mut self) {
        self.let_page_send();
    }

    /// Resolves the target, asks the permission again right before the act and
    /// always gives the handle back.
    fn on_target<T>(
        &mut self,
        op: &str,
        target: &Value,
        ms: u64,
        go: impl FnOnce(&mut Self, &str) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let target = normalize_target(target)?;
        self.ensure_ready(ms)?;
        let ResolvedTarget { object_id, owned } = self.resolve_target(&target, ms)?;
        let epoch = self.epoch;
        let r = match self.reauthorize_before_dispatch(op, ms) {
            Err(e) => Err(e),
            Ok(()) if self.epoch != epoch => Err(EngineError::new(
                "STALE_REF",
                format!("Document changed before {op} dispatch"),
            )),
            Ok(()) => go(self, &object_id),
        };
        if owned {
            self.release_object(&object_id);
        }
        r
    }

    /// Follows a navigation that the action caused. Returns (url, navigated).
    fn after_action(&mut self, on: &str, blocked: u64, ms: u64) -> Result<Value, EngineError> {
        let gone = !self
            .call_on_object(on, super::JS_IS_CONNECTED, vec![], true, ms)
            .is_ok_and(|r| r["result"]["value"] == true);
        let (url, navigated) = self.reconcile_after_action(ms, false, gone, blocked)?;
        if navigated {
            self.authorize_landing()?;
        }
        Ok(json!({ "url": url, "navigated": navigated, "epoch": self.epoch }))
    }

    fn start_watching(&mut self) -> u64 {
        let blocked = self.fetch_blocked_main();
        if let Some(c) = self.chrome.as_mut() {
            c.clear_events();
        }
        blocked
    }

    pub(super) fn op_select(
        &mut self,
        obj: &Map<String, Value>,
        ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let choice = select_args(obj)?;
        let target = extract_target_value(obj)?.clone();
        self.on_target("select", &target, ms, |e, on| {
            let start = Instant::now();
            let blocked = e.start_watching();
            let arg = json!({ "by": choice.by, "items": choice.items });
            let mut r = e.act(on, "select", arg, ms)?;
            if r["ok"] != true {
                let reason = r["reason"].as_str().unwrap_or("unavailable").to_string();
                return Err(match reason.as_str() {
                    "wrong_control" => {
                        wrong_control("select", r["useOp"].as_str().unwrap_or("click"))
                    }
                    "not_found" | "ambiguous" | "disabled" | "single_choice"
                        if r["options"].is_array() =>
                    {
                        let mut options = r["options"].take();
                        clean(&mut options, &e.secrets);
                        EngineError::with_details(
                            "OPTION_NOT_AVAILABLE",
                            "The list has no such single, enabled option; nothing was chosen",
                            json!({ "reason": reason, "options": options, "optionCount": r["count"] }),
                        )
                    }
                    other => unusable("select", other),
                });
            }
            let dispatch_ms = elapsed_ms(start);
            let after = Instant::now();
            let changed = r["changed"] == true;
            let mut data = json!({ "selected": true, "changed": changed, "confirmed": true });
            if changed {
                e.page_turn();
                let held = e.act(on, "selected", Value::Null, ms);
                let landed = e.after_action(on, blocked, ms)?;
                let held = held.is_ok_and(|v| v["ok"] == true);
                if !held && landed["navigated"] != true {
                    return Err(unconfirmed("select", "choice_not_kept"));
                }
                data["confirmed"] = json!(held);
                merge(&mut data, landed);
            }
            Ok(OpSuccess {
                data,
                dispatch_ms,
                confirm_ms: elapsed_ms(after),
            })
        })
    }

    /// `fill` on a date, time, month, week, slider or color control.
    pub(super) fn fill_typed(
        &mut self,
        on: &str,
        value: &str,
        ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        let mut r = self.act(on, "typed", json!(value), ms)?;
        if r["ok"] != true {
            if r["reason"] != "value" {
                return Err(fill_prepare_error(r["reason"].as_str().unwrap_or("")));
            }
            let kind = r["inputType"].as_str().unwrap_or("").to_string();
            let mut rule = r["rule"].take();
            clean(&mut rule, &self.secrets);
            return Err(EngineError::with_details(
                "INVALID_FIELD_VALUE",
                "The field does not take this value; it was left as it was",
                json!({
                    "reason": r["why"],
                    "inputType": kind,
                    "expected": match kind.as_str() {
                        "date" => "YYYY-MM-DD",
                        "time" => "HH:MM (24 hours)",
                        "datetime-local" => "YYYY-MM-DDTHH:MM",
                        "month" => "YYYY-MM",
                        "week" => "YYYY-Www",
                        "color" => "#rrggbb",
                        _ => "a number",
                    },
                    "allowed": rule,
                }),
            ));
        }
        let holds = r["value"].as_str().unwrap_or_default().to_string();
        let dispatch_ms = elapsed_ms(start);
        let after = Instant::now();
        self.page_turn();
        // A field that is gone was replaced by the page or left behind with it.
        if !self
            .fill_confirm_once(on, &holds, ms)
            .is_ok_and(|(same, _)| same)
        {
            return Err(unconfirmed("fill", "value_not_kept"));
        }
        Ok(OpSuccess {
            data: json!({ "filled": true, "confirmed": true, "length": holds.len(),
                          "inputType": r["inputType"] }),
            dispatch_ms,
            confirm_ms: elapsed_ms(after),
        })
    }

    /// Checks the named files against the permission and copies them into the
    /// session's private folder. The page gets the copies, so it cannot get
    /// anything but the bytes whose hash the person signed.
    fn stage(&mut self, names: &[String]) -> Result<Vec<(PathBuf, u64)>, EngineError> {
        let not_approved = || {
            EngineError::new(
                "UPLOAD_NOT_APPROVED",
                "No approved permission names this file for this page; nothing was read",
            )
        };
        if self.bundle_id.is_none() {
            return Err(not_approved());
        }
        let origin = self
            .current_url
            .as_deref()
            .and_then(super::origin_from_url)
            .ok_or_else(not_approved)?;
        let bundle = self.load_gate_bundle()?;
        let files = names
            .iter()
            .map(|n| {
                bundle
                    .upload_file(n, &origin.0, &origin.1, origin.2, crate::bundle::now_unix())
                    .cloned()
                    .map_err(|code| match code.as_str() {
                        "UPLOAD_NOT_APPROVED" => not_approved(),
                        other => EngineError::new(static_error_code(other), "Upload refused"),
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::new();
        for f in files {
            let changed = |reason: &str| {
                EngineError::with_details(
                    "UPLOAD_FILE_CHANGED",
                    "The file is not the one that the person approved; nothing was uploaded",
                    json!({ "file": f.name, "reason": reason }),
                )
            };
            let bytes = read_file(&f.path).map_err(changed)?;
            if crate::bundle::sha256_hex(&bytes) != f.sha256 {
                return Err(changed("content"));
            }
            let private = |_| EngineError::new("INTERNAL_ERROR", "No private folder for uploads");
            if self.upload_stage.is_none() {
                // Made 0700 by tempfile.
                let mut b = tempfile::Builder::new();
                b.prefix("nexus-upload-");
                // The light engine reads nothing outside its own folder.
                let dir = match self.chrome.as_ref().and_then(crate::cdp::Chrome::own_dir) {
                    Some(own) => b.tempdir_in(own),
                    None => b.tempdir(),
                };
                self.upload_stage = Some(dir.map_err(private)?);
            }
            let stage = self.upload_stage.as_ref().expect("made above").path();
            // By hash, so that naming a file twice does not copy it twice.
            let dir = stage.join(&f.sha256);
            let _ = std::fs::create_dir(&dir);
            let base = f.path.rsplit('/').next().unwrap_or("file");
            let copy = dir.join(base);
            // Chrome gives up a chosen file that is written again.
            let there = copy
                .to_str()
                .is_some_and(|c| read_file(c).as_ref() == Ok(&bytes));
            if !there {
                std::fs::write(&copy, &bytes).map_err(private)?;
            }
            out.push((copy, bytes.len() as u64));
        }
        Ok(out)
    }

    #[cfg(test)]
    pub(super) fn upload_stage_path(&self) -> Option<PathBuf> {
        self.upload_stage.as_ref().map(|d| d.path().to_path_buf())
    }

    pub(super) fn op_upload(
        &mut self,
        obj: &Map<String, Value>,
        ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let names = upload_args(obj)?;
        let target = extract_target_value(obj)?.clone();
        self.on_target("upload", &target, ms, |e, on| {
            let start = Instant::now();
            let staged = e.stage(&names)?;
            let r = e.act(on, "file", json!(staged.len()), ms)?;
            if r["ok"] != true {
                return Err(match r["reason"].as_str().unwrap_or("unavailable") {
                    "wrong_control" => {
                        wrong_control("upload", r["useOp"].as_str().unwrap_or("click"))
                    }
                    "single_file" => EngineError::with_details(
                        "WRONG_CONTROL",
                        "This control takes one file at a time",
                        json!({ "reason": "single_file" }),
                    ),
                    other => unusable("upload", other),
                });
            }
            let blocked = e.start_watching();
            let paths: Vec<_> = staged.iter().map(|(p, _)| p).collect();
            e.chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?
                .call(
                    "DOM.setFileInputFiles",
                    json!({ "objectId": on, "files": paths }),
                    ms,
                )
                .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to hand over the file"))?;
            let dispatch_ms = elapsed_ms(start);
            let after = Instant::now();
            let want: Vec<_> = staged
                .iter()
                .map(|(p, n)| json!([p.file_name().and_then(|f| f.to_str()), n]))
                .collect();
            let held = e.act(on, "filed", json!(want), ms);
            e.page_turn();
            let landed = e.after_action(on, blocked, ms)?;
            let held = held.is_ok_and(|v| v["ok"] == true);
            if !held && landed["navigated"] != true {
                return Err(unconfirmed("upload", "file_not_taken"));
            }
            let mut data = json!({ "uploaded": true, "confirmed": held, "files": names,
                                   "bytes": staged.iter().map(|(_, n)| n).sum::<u64>() });
            merge(&mut data, landed);
            Ok(OpSuccess {
                data,
                dispatch_ms,
                confirm_ms: elapsed_ms(after),
            })
        })
    }

    pub(super) fn op_drag(
        &mut self,
        obj: &Map<String, Value>,
        ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let goal = drag_args(obj)?;
        let target = extract_target_value(obj)?.clone();
        match goal {
            Goal::By(x, y) => self.on_target("drag", &target, ms, |e, on| {
                e.drag(on, None, json!({ "x": x, "y": y }), ms)
            }),
            Goal::To(to) => self.on_target("drag", &to, ms, |e, end| {
                let end = end.to_string();
                e.on_target("drag", &target, ms, |e, on| {
                    e.act(&end, "dragEnd", Value::Null, ms)?;
                    e.drag(on, Some(&end), Value::Null, ms)
                })
            }),
        }
    }

    fn drag(
        &mut self,
        on: &str,
        end: Option<&str>,
        by: Value,
        ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let start = Instant::now();
        let r = self.act(on, "drag", by, ms)?;
        if r["ok"] != true {
            return Err(unusable("drag", r["reason"].as_str().unwrap_or("hidden")));
        }
        let at = |k: &str| r[k].as_f64().unwrap_or(-1.0);
        let (from, to) = ((at("x"), at("y")), (at("tx"), at("ty")));
        let blocked = self.start_watching();
        let done = self.drag_mouse(on, end, from, to, ms);
        // Always, so that the page is not left without its clicks.
        self.page_turn();
        let seen = self.act(on, "dragged", Value::Null, ms);
        let how = done?;
        let dispatch_ms = elapsed_ms(start);
        let after = Instant::now();
        let landed = self.after_action(on, blocked, ms)?;
        let seen = seen.unwrap_or_default();
        let changed = seen["changed"].as_array().cloned().unwrap_or_default();
        if landed["navigated"] != true {
            if how == "dragdrop" && seen["drop"] != true {
                return Err(unconfirmed("drag", "drop_not_taken"));
            }
            if changed.is_empty() {
                return Err(unconfirmed("drag", "nothing_changed"));
            }
        }
        let mut data = json!({ "dragged": true, "confirmed": !changed.is_empty(), "how": how,
                               "changed": changed });
        merge(&mut data, landed);
        Ok(OpSuccess {
            data,
            dispatch_ms,
            confirm_ms: elapsed_ms(after),
        })
    }

    fn input(&mut self, method: &str, params: Value, ms: u64) -> Result<(), EngineError> {
        self.chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?
            .call(method, params, ms)
            .map(|_| ())
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch drag input"))
    }

    fn drag_mouse(
        &mut self,
        on: &str,
        end: Option<&str>,
        from: (f64, f64),
        to: (f64, f64),
        ms: u64,
    ) -> Result<&'static str, EngineError> {
        self.dispatch_mouse("mouseMoved", from.0, from.1, ms)?;
        if let Some(end) = end {
            // Looked at before the press: afterwards the dragged thing itself
            // may lie on top.
            let over = self.act(end, "over", json!({ "x": to.0, "y": to.1 }), ms)?;
            if over["ok"] != true {
                return Err(unusable("drag", "covered"));
            }
        }
        if !self.click_hit_ok(on, from.0, from.1, ms) || self.click_closed_shadow_blocked(on, ms) {
            return Err(unusable("drag", "covered"));
        }
        self.input("Input.setInterceptDrags", json!({ "enabled": true }), ms)?;
        let moved = self.drag_moves(on, from, to, ms);
        // Let go in every case; back where it began if something failed.
        let up = match &moved {
            Ok(None) => self.dispatch_mouse("mouseReleased", to.0, to.1, ms),
            Ok(Some(data)) => self.drop_at(data, to, ms),
            Err(_) => {
                let _ = self.held_move(from, ms);
                self.dispatch_mouse("mouseReleased", from.0, from.1, ms)
            }
        };
        let off = self.input("Input.setInterceptDrags", json!({ "enabled": false }), ms);
        let moved = moved?;
        up?;
        off?;
        Ok(if moved.is_some() {
            "dragdrop"
        } else {
            "pointer"
        })
    }

    fn held_move(&mut self, p: (f64, f64), ms: u64) -> Result<(), EngineError> {
        let params =
            json!({ "type": "mouseMoved", "x": p.0, "y": p.1, "button": "left", "buttons": 1 });
        self.input("Input.dispatchMouseEvent", params, ms)
    }

    /// Presses and moves. The page may take it as its own pointer drag, or
    /// Chrome starts a native one and hands over what is being carried.
    fn drag_moves(
        &mut self,
        on: &str,
        from: (f64, f64),
        to: (f64, f64),
        ms: u64,
    ) -> Result<Option<Value>, EngineError> {
        self.dispatch_mouse("mousePressed", from.0, from.1, ms)?;
        if self.act(on, "dragging", Value::Null, ms)?["down"] != true {
            return Err(unusable("drag", "press_not_received"));
        }
        const STEPS: u32 = 8;
        for i in 1..=STEPS {
            let k = f64::from(i) / f64::from(STEPS);
            let p = (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k);
            self.held_move(p, ms)?;
            if i <= 2 && self.act(on, "dragging", Value::Null, ms)?["start"] == true {
                let chrome = self.chrome.as_mut().expect("moved above");
                let ev = chrome
                    .wait_event("Input.dragIntercepted", ms.min(2000))
                    .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Drag did not start"))?;
                return Ok(Some(ev["data"].clone()));
            }
        }
        // Drag libraries act on the next frame.
        self.page_turn();
        self.held_move(to, ms)?;
        Ok(None)
    }

    fn drop_at(&mut self, data: &Value, to: (f64, f64), ms: u64) -> Result<(), EngineError> {
        for kind in ["dragEnter", "dragOver", "dragOver", "drop"] {
            let params = json!({ "type": kind, "x": to.0, "y": to.1, "data": data });
            self.input("Input.dispatchDragEvent", params, ms)?;
        }
        Ok(())
    }

    pub(super) fn op_scroll(
        &mut self,
        obj: &Map<String, Value>,
        ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let arg = scroll_args(obj)?;
        let start = Instant::now();
        let mut r = if arg["whole"] == true {
            self.ensure_ready(ms)?;
            self.reauthorize_before_dispatch("scroll", ms)?;
            let args = vec![json!("scroll"), arg];
            let r = self.call_in_world(JS, args, true, true, None, ms)?;
            r["result"]["value"].clone()
        } else {
            let target = extract_target_value(obj)?.clone();
            self.on_target("scroll", &target, ms, |e, on| {
                let mut p = object_call_params(on, JS, vec![json!("scroll"), arg], true);
                p["awaitPromise"] = json!(true);
                let chrome = e.chrome.as_mut().ok_or_else(|| {
                    EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                })?;
                chrome
                    .call("Runtime.callFunctionOn", p, ms)
                    .map(|r| r["result"]["value"].clone())
                    .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Scroll failed"))
            })?
        };
        if r["ok"] != true {
            return Err(unusable("scroll", r["reason"].as_str().unwrap_or("hidden")));
        }
        if r["inView"] == false {
            return Err(unconfirmed("scroll", "not_in_view"));
        }
        if let Some(o) = r.as_object_mut() {
            o.remove("ok");
            o.insert("scrolled".into(), json!(true));
        }
        Ok(OpSuccess {
            data: r,
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }
}

fn merge(data: &mut Value, more: Value) {
    if let (Some(d), Value::Object(m)) = (data.as_object_mut(), more) {
        d.extend(m);
    }
}

fn read_file(path: &str) -> Result<Vec<u8>, &'static str> {
    use std::os::unix::fs::OpenOptionsExt as _;
    // NONBLOCK, so that a pipe put there cannot hold the session.
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| "unreadable")?;
    let meta = f.metadata().map_err(|_| "unreadable")?;
    if !meta.is_file() {
        return Err("not_a_file");
    }
    let mut bytes = Vec::new();
    f.take(MAX_UPLOAD_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "unreadable")?;
    if bytes.len() as u64 > MAX_UPLOAD_BYTES {
        return Err("too_large");
    }
    Ok(bytes)
}
