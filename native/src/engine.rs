use std::collections::HashMap;
use std::time::Instant;

use serde_json::{json, Map, Value};
use url::Url;

use crate::cdp::Chrome;

const DEFAULT_TIMEOUT_MS: u64 = 5000;
const MIN_TIMEOUT_MS: u64 = 10;
const MAX_TIMEOUT_MS: u64 = 60000;

const DEFAULT_DISCOVER_LIMIT: usize = 64;
const MAX_DISCOVER_LIMIT: usize = 250;

const DEFAULT_EXTRACT_MAX_BYTES: usize = 4096;
const MIN_EXTRACT_MAX_BYTES: usize = 16;
const MAX_EXTRACT_MAX_BYTES: usize = 65536;

const REF_OBJECT_GROUP: &str = "nexus-refs";
const TMP_OBJECT_GROUP: &str = "nexus-tmp";

const JS_GET_URL_TITLE: &str = r#"function() {
  return {
    url: String(window.location && window.location.href ? window.location.href : ''),
    title: String(document && document.title ? document.title : '')
  };
}"#;

const JS_DISCOVER_ELEMENTS: &str = r#"function(opts) {
  const maxItems = (opts && typeof opts.maxItems === 'number') ? opts.maxItems : 64;
  const showHidden = Boolean(opts && opts.showHidden);
  const selector = [
    'a[href]',
    'button',
    'input:not([type="hidden"])',
    'select',
    'textarea',
    '[role="button"]',
    '[role="link"]',
    '[role="textbox"]',
    '[role="checkbox"]',
    '[role="radio"]',
    '[contenteditable="true"]',
    '[tabindex]'
  ].join(',');
  const root = opts?.root || document;
  const nodes = Array.from(root.querySelectorAll(selector));
  if (root.nodeType===1 && root.matches(selector)) nodes.unshift(root);
  const visible = [];
  for (let i = 0; i < nodes.length; i++) {
    if (visible.length >= maxItems + 1) break;
    const el = nodes[i];
    if (!showHidden) {
      const style = window.getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      if (
        style.display === 'none' ||
        style.visibility === 'hidden' ||
        (rect.width === 0 && rect.height === 0)
      ) {
        continue;
      }
    }
    visible.push(el);
  }
  return visible;
}"#;

const JS_COLLECT_DISCOVER_META: &str = r#"function(maxItems) {
  const arr = Array.isArray(this) ? this : [];
  const truncated = arr.length > maxItems;
  const capped = arr.slice(0, maxItems);
  const metadata = capped.map(function(el) {
    const tag = el.tagName.toLowerCase();
    const role = el.getAttribute('role') || (tag === 'a' ? 'link' : (tag === 'button' ? 'button' : tag));
    const typeAttr = el.getAttribute('type') || null;
    const id = el.id || null;
    const ariaLabel = el.getAttribute('aria-label') || '';
    const placeholder = el.getAttribute('placeholder') || '';
    let labelText = ariaLabel;
    if (!labelText && id) {
      try {
        const escaped = (typeof CSS !== 'undefined' && CSS.escape) ? CSS.escape(id) : id.replace(/["\\]/g, '\\$&');
        const assoc = document.querySelector('label[for="' + escaped + '"]');
        if (assoc) labelText = assoc.textContent || '';
      } catch (_) {}
    }
    if (!labelText && tag !== 'input' && tag !== 'textarea' && tag !== 'select' && !el.isContentEditable) {
      labelText = el.textContent || '';
    }
    if (!labelText) {
      labelText = placeholder || el.getAttribute('name') || '';
    }
    return {
      tag: tag,
      type: typeAttr,
      role: role,
      id: id,
      name: String(labelText || ''),
      disabled: Boolean(el.disabled || el.getAttribute('aria-disabled') === 'true')
    };
  });
  return {
    truncated: truncated,
    metadata: metadata,
    url: String(window.location && window.location.href ? window.location.href : '')
  };
}"#;

const JS_IS_CONNECTED: &str = r#"function() {
  return Boolean(this && this.isConnected);
}"#;

const JS_RESOLVE_TARGET_LIST: &str = r#"function(spec) {
  if (!spec || typeof spec !== 'object') return [];

  if (spec.kind === 'text') {
    const needle = String(spec.text || '');
    if (!needle) return [];
    const all = Array.from(document.querySelectorAll('*'));
    const candidates = [];
    for (let i = 0; i < all.length; i++) {
      const el = all[i];
      const tag = el.tagName ? el.tagName.toLowerCase() : '';
      if (tag === 'script' || tag === 'style' || tag === 'noscript') continue;
      const txt = el.textContent || '';
      if (txt.indexOf(needle) === -1) continue;
      let childMatches = false;
      for (let j = 0; j < el.children.length; j++) {
        const c = el.children[j];
        const ctag = c.tagName ? c.tagName.toLowerCase() : '';
        if (ctag === 'script' || ctag === 'style' || ctag === 'noscript') continue;
        if ((c.textContent || '').indexOf(needle) !== -1) {
          childMatches = true;
          break;
        }
      }
      if (!childMatches) {
        candidates.push(el);
      }
    }
    return candidates;
  }
  if (spec.kind === 'role') {
    const wantedRole = String(spec.role || '').toLowerCase();
    const wantedName = spec.name !== undefined && spec.name !== null ? String(spec.name) : null;
    const all = Array.from(document.querySelectorAll('*'));
    const out = [];
    for (let i = 0; i < all.length; i++) {
      const el = all[i];
      const tag = el.tagName ? el.tagName.toLowerCase() : '';
      let role = (el.getAttribute('role') || '').toLowerCase();
      if (!role) {
        if (tag === 'a' && el.hasAttribute('href')) role = 'link';
        else if (tag === 'button') role = 'button';
        else if (tag === 'select') role = 'combobox';
        else if (tag === 'textarea') role = 'textbox';
        else if (tag === 'input') {
          const t = (el.getAttribute('type') || 'text').toLowerCase();
          if (t === 'button' || t === 'submit' || t === 'reset') role = 'button';
          else if (t === 'checkbox') role = 'checkbox';
          else if (t === 'radio') role = 'radio';
          else if (t !== 'hidden') role = 'textbox';
        }
      }
      if (role !== wantedRole) continue;
      if (wantedName !== null) {
        let name = el.getAttribute('aria-label') || '';
        if (!name && el.id) {
          try {
            const escaped = (typeof CSS !== 'undefined' && CSS.escape) ? CSS.escape(el.id) : el.id.replace(/["\\]/g, '\\$&');
            const assoc = document.querySelector('label[for="' + escaped + '"]');
            if (assoc) name = assoc.textContent || '';
          } catch (_) {}
        }
        if (!name && tag !== 'input' && tag !== 'textarea' && tag !== 'select') {
          name = el.textContent || '';
        }
        if (!name) name = el.getAttribute('placeholder') || el.getAttribute('title') || '';
        if (name.trim().indexOf(wantedName) === -1) continue;
      }
      out.push(el);
    }
    return out;
  }
  return [];
}"#;

const JS_ARRAY_LEN: &str = r#"function() {
  return Array.isArray(this) ? this.length : 0;
}"#;

const JS_PREPARE_CLICK: &str = r#"function() {
  if (!this || !this.isConnected) return { ok: false, reason: 'detached' };
  if (typeof this.scrollIntoView === 'function') {
    this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  }
  const rect = this.getBoundingClientRect();
  if (rect.width === 0 && rect.height === 0) {
    return { ok: false, reason: 'zero_box' };
  }
  return {
    ok: true,
    x: rect.left + rect.width / 2,
    y: rect.top + rect.height / 2
  };
}"#;

const JS_PREPARE_FILL: &str = r#"function() {
  if (!this || !this.isConnected) return { ok: false, reason: 'detached' };
  if (this.disabled || this.getAttribute('aria-disabled') === 'true') {
    return { ok: false, reason: 'disabled' };
  }
  if (this.readOnly) {
    return { ok: false, reason: 'readonly' };
  }
  if (typeof this.scrollIntoView === 'function') {
    this.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  }
  if (typeof this.focus === 'function') {
    this.focus();
  }
  let hadText = false;
  if ('value' in this && typeof this.value === 'string') {
    hadText = this.value.length > 0;
    if (typeof this.select === 'function') {
      this.select();
    }
    if (typeof this.setSelectionRange === 'function') {
      try {
        this.setSelectionRange(0, this.value.length);
      } catch (_) {}
    }
  } else if (this.isContentEditable) {
    hadText = (this.textContent || '').length > 0;
    try {
      const sel = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(this);
      sel.removeAllRanges();
      sel.addRange(range);
    } catch (_) {}
  } else {
    return { ok: false, reason: 'not_editable' };
  }
  return { ok: true, hadText: hadText };
}"#;

const JS_CONFIRM_FILL: &str = r#"function(expected) {
  const actual = ('value' in this && typeof this.value === 'string')
    ? this.value
    : (this.textContent || '');
  return {
    confirmed: actual === String(expected),
    actualLength: actual.length
  };
}"#;

const JS_FOCUS_ELEMENT: &str = r#"function() {
  if (!this || !this.isConnected) return false;
  if (typeof this.focus === 'function') this.focus();
  return true;
}"#;

const JS_EXTRACT_ELEMENT: &str = r#"function(mode) {
  const isSensitive = function(node) {
    if (!node || typeof node.getAttribute !== 'function') return false;
    const attrType = (node.getAttribute('type') || '').trim().toLowerCase();
    const propType = typeof node.type === 'string' ? node.type.trim().toLowerCase() : '';
    if (attrType === 'password' || propType === 'password') return true;
    const ac = (node.getAttribute('autocomplete') || '').trim().toLowerCase();
    if (!ac) return false;
    const tokens = ac.split(/\s+/);
    return (
      tokens.indexOf('current-password') !== -1 ||
      tokens.indexOf('new-password') !== -1 ||
      tokens.indexOf('one-time-code') !== -1
    );
  };
  if (isSensitive(this)) {
    return { blocked: true, value: '' };
  }
  if (mode === 'value') {
    const val = ('value' in this && typeof this.value === 'string') ? this.value : (this.textContent || '');
    return { blocked: false, value: String(val) };
  }
  const hasSensitiveDesc = typeof this.querySelector === 'function' && Boolean(
    this.querySelector('input[type="password"], [type="password"], [autocomplete*="one-time-code"], [autocomplete*="current-password"], [autocomplete*="new-password"]')
  );
  if (hasSensitiveDesc) {
    const clone = this.cloneNode(true);
    const candidates = clone.querySelectorAll('input, textarea, [contenteditable], [autocomplete]');
    for (let i = 0; i < candidates.length; i++) {
      const desc = candidates[i];
      if (isSensitive(desc)) {
        desc.removeAttribute('value');
        const tag = desc.tagName ? desc.tagName.toLowerCase() : '';
        if (tag === 'textarea' || desc.isContentEditable) {
          desc.textContent = '';
        }
      }
    }
    return {
      blocked: false,
      value: mode === 'html' ? (clone.innerHTML || '') : (clone.textContent || '')
    };
  }
  if (mode === 'html') {
    return { blocked: false, value: this.innerHTML || '' };
  }
  return { blocked: false, value: this.textContent || '' };
}"#;

const JS_ASSERT_SNAPSHOT: &str = r#"function(opts) {
  const attrType = (this.getAttribute('type') || '').trim().toLowerCase();
  const propType = typeof this.type === 'string' ? this.type.trim().toLowerCase() : '';
  const ac = (this.getAttribute('autocomplete') || '').trim().toLowerCase();
  const tokens = ac ? ac.split(/\s+/) : [];
  const isSensitive = (
    attrType === 'password' ||
    propType === 'password' ||
    tokens.indexOf('current-password') !== -1 ||
    tokens.indexOf('new-password') !== -1 ||
    tokens.indexOf('one-time-code') !== -1
  );
  if (isSensitive && (opts.mode === 'value' || opts.needsText)) {
    return { blocked: true, visible: false, text: '' };
  }
  const style = window.getComputedStyle(this);
  const rect = this.getBoundingClientRect();
  const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
  const text = opts.needsText
    ? ((opts.mode === 'value' && 'value' in this && typeof this.value === 'string') ? this.value : (this.textContent || ''))
    : '';
  return { blocked: false, visible: visible, text: String(text) };
}"#;

const JS_WAIT_TEXT: &str = r#"function(opts) {
  return new Promise(function(resolve, reject) {
    const sel = opts.sel || null;
    const expected = String(opts.text || '');
    const timeout = Number(opts.timeout || 5000);
    const readText = function() {
      const root = sel ? document.querySelector(sel) : document.body;
      return root ? (root.textContent || '') : '';
    };
    if (readText().indexOf(expected) !== -1) {
      resolve(true);
      return;
    }
    let done = false;
    let observer = null;
    let timer = null;
    const finish = function(ok, msg) {
      if (done) return;
      done = true;
      if (observer) observer.disconnect();
      if (timer) clearTimeout(timer);
      if (ok) resolve(true);
      else reject(new Error(msg));
    };
    observer = new MutationObserver(function() {
      if (readText().indexOf(expected) !== -1) {
        finish(true);
      }
    });
    observer.observe(document.documentElement || document, {
      childList: true,
      subtree: true,
      characterData: true
    });
    timer = setTimeout(function() {
      finish(false, 'TIMEOUT');
    }, timeout);
  });
}"#;

const JS_WAIT_DOM_CHANGE: &str = r#"function(opts) {
  return new Promise(function(resolve, reject) {
    const sel = opts.sel || null;
    const timeout = Number(opts.timeout || 5000);
    const root = sel ? document.querySelector(sel) : document.body;
    if (!root) {
      reject(new Error('TARGET_NOT_FOUND'));
      return;
    }
    let done = false;
    let observer = null;
    let timer = null;
    const finish = function(ok, msg) {
      if (done) return;
      done = true;
      if (observer) observer.disconnect();
      if (timer) clearTimeout(timer);
      if (ok) resolve(true);
      else reject(new Error(msg));
    };
    observer = new MutationObserver(function() {
      finish(true);
    });
    observer.observe(root, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true
    });
    timer = setTimeout(function() {
      finish(false, 'TIMEOUT');
    }, timeout);
  });
}"#;

const JS_WAIT_SELECTOR: &str = r#"function(opts) {
  return new Promise(function(resolve, reject) {
    const sel = String(opts.sel || '');
    const state = String(opts.state || 'visible');
    const timeout = Number(opts.timeout || 5000);
    const check = function() {
      let el = null;
      try {
        el = document.querySelector(sel);
      } catch (e) {
        return { error: 'MALFORMED_INPUT' };
      }
      if (state === 'detached') {
        return { satisfied: !el };
      }
      if (state === 'attached') {
        return { satisfied: Boolean(el) };
      }
      if (!el) {
        return { satisfied: state === 'hidden' };
      }
      const style = window.getComputedStyle(el);
      const rect = el.getBoundingClientRect();
      const visible = style.display !== 'none' && style.visibility !== 'hidden' && (rect.width > 0 || rect.height > 0);
      if (state === 'hidden') return { satisfied: !visible };
      return { satisfied: visible };
    };
    const initial = check();
    if (initial.error) {
      reject(new Error(initial.error));
      return;
    }
    if (initial.satisfied) {
      resolve(true);
      return;
    }
    let done = false;
    let observer = null;
    let timer = null;
    const finish = function(ok, msg) {
      if (done) return;
      done = true;
      if (observer) observer.disconnect();
      if (timer) clearTimeout(timer);
      if (ok) resolve(true);
      else reject(new Error(msg));
    };
    observer = new MutationObserver(function() {
      const res = check();
      if (res.error) finish(false, res.error);
      else if (res.satisfied) finish(true);
    });
    observer.observe(document.documentElement || document, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true
    });
    timer = setTimeout(function() {
      finish(false, 'TIMEOUT');
    }, timeout);
  });
}"#;

const JS_READY_STATE: &str = r#"function() {
  return document ? String(document.readyState || '') : '';
}"#;

const JS_SANDBOX_TEXT: &str = r#"function() {
  return document && document.body ? String(document.body.innerText || document.body.textContent || '') : '';
}"#;

#[derive(Debug, Clone)]
struct EngineError {
    code: &'static str,
    message: String,
    details: Option<Value>,
}

impl EngineError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    fn with_details(code: &'static str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    fn to_json(&self) -> Value {
        let truncated = truncate_utf8(&self.message, 512).0;
        let mut obj = Map::new();
        obj.insert("code".to_string(), Value::String(self.code.to_string()));
        obj.insert("message".to_string(), Value::String(truncated));
        obj.insert("retryable".to_string(), Value::Bool(false));
        if let Some(ref details) = self.details {
            obj.insert("details".to_string(), details.clone());
        }
        Value::Object(obj)
    }
}

#[derive(Debug, Clone)]
enum TargetSpec {
    Ref(String),
    Selector(String),
    Text(String),
    Role { role: String, name: Option<String> },
}

#[derive(Debug, Clone)]
struct RefEntry {
    object_id: String,
    epoch: u64,
}

struct ResolvedTarget {
    object_id: String,
    owned: bool,
}

struct OpSuccess {
    data: Value,
    dispatch_ms: f64,
    confirm_ms: f64,
}

pub struct Engine {
    pub(crate) store: crate::artifact::Store,
    pub(crate) policy: Option<crate::protection::Policy>,
    pub(crate) precision: bool,
    pub(crate) eager: bool,
    pub(crate) paused: Option<crate::workflow::Checkpoint>,
    pub(crate) fixture_api: Option<crate::worker::FixtureServer>,
    snapshot: crate::ir::Snapshot,
    chrome: Option<Chrome>,
    closed: bool,
    epoch: u64,
    last_ref_num: u64,
    ref_map: HashMap<String, RefEntry>,
    has_ref_group: bool,
    isolated_context_id: Option<i64>,
    observer_ready: bool,
    helpers_ready: bool,
    form_ready: bool,
    cold_start_ms: Option<f64>,
}

impl Engine {
    /// Creates a lazy Engine instance; Chrome is launched on the first browser operation.
    pub fn new() -> Self {
        Self {
            chrome: None,
            closed: false,
            epoch: 0,
            store: Default::default(),
            policy: None,
            precision: false,
            eager: false,
            paused: None,
            fixture_api: None,
            snapshot: Default::default(),
            last_ref_num: 0,
            ref_map: HashMap::new(),
            has_ref_group: false,
            isolated_context_id: None,
            observer_ready: false,
            helpers_ready: false,
            form_ready: false,
            cold_start_ms: None,
        }
    }

    /// Executes a single Nexus command JSON object and returns the protocol envelope.
    pub fn execute(&mut self, cmd: &Value) -> Value {
        let total_start = Instant::now();
        let cmd_id = extract_cmd_id(cmd);
        let mut op_name: Option<String> = None;

        let outcome = self.execute_inner(cmd, &mut op_name, total_start);
        let total_ms = elapsed_ms(total_start);

        match outcome {
            Ok(success) => {
                let mut out = Map::new();
                out.insert("id".to_string(), cmd_id);
                out.insert(
                    "op".to_string(),
                    op_name.map(Value::String).unwrap_or(Value::Null),
                );
                out.insert("ok".to_string(), Value::Bool(true));
                if let Some(policy) = &self.policy {
                    out.insert("policy".into(), policy.report());
                }
                out.insert("result".to_string(), success.data);
                out.insert("modelCalls".to_string(), json!(0));
                out.insert(
                    "timing".to_string(),
                    json!({
                        "totalMs": total_ms,
                        "dispatchMs": success.dispatch_ms,
                        "confirmMs": success.confirm_ms,
                    }),
                );
                Value::Object(out)
            }
            Err(err) => {
                let mut out = Map::new();
                out.insert("id".to_string(), cmd_id);
                out.insert(
                    "op".to_string(),
                    op_name.map(Value::String).unwrap_or(Value::Null),
                );
                out.insert("ok".to_string(), Value::Bool(false));
                out.insert("error".to_string(), err.to_json());
                out.insert("modelCalls".to_string(), json!(0));
                out.insert(
                    "timing".to_string(),
                    json!({
                        "totalMs": total_ms,
                        "dispatchMs": Value::Null,
                        "confirmMs": Value::Null,
                    }),
                );
                Value::Object(out)
            }
        }
    }

    /// Initializes Chrome on a fresh Engine, verifies native Chrome sandboxing via
    /// `verify_probe_sandbox`, enables required CDP domains, resets to `about:blank`
    /// with events cleared, and retains the verified browser for future actions.
    /// Closes the browser and session on any failure.
    pub fn sandbox(&mut self) -> Result<Value, String> {
        if self.closed {
            return Err("SESSION_CLOSED".to_string());
        }
        if self.chrome.is_some() {
            self.close();
            return Err("INTERNAL_ERROR".to_string());
        }

        let start = Instant::now();
        let mut chrome = match Chrome::launch(self.eager) {
            Ok(c) => c,
            Err(e) => {
                self.close();
                return Err(e);
            }
        };

        let res = (|| -> Result<Value, String> {
            let diag = self.verify_probe_sandbox(&mut chrome)?;
            chrome.call("DOM.enable", json!({}), 5000)?;
            chrome.call("Network.enable", json!({}), 5000)?;
            chrome.clear_events();
            chrome.call("Page.navigate", json!({ "url": "about:blank" }), 5000)?;
            chrome.wait_event("Page.domContentEventFired", 5000)?;
            chrome.clear_events();
            Ok(diag)
        })();

        match res {
            Ok(diag) => {
                self.cold_start_ms = Some(elapsed_ms(start));
                self.chrome = Some(chrome);
                Ok(diag)
            }
            Err(e) => {
                chrome.close();
                self.close();
                Err(e)
            }
        }
    }

    fn verify_probe_sandbox(&self, probe: &mut Chrome) -> Result<Value, String> {
        probe.call("Page.enable", json!({}), 5000)?;
        probe.call("Runtime.enable", json!({}), 5000)?;
        probe.clear_events();

        probe.call("Page.navigate", json!({ "url": "chrome://sandbox" }), 5000)?;
        let _ = probe.wait_event("Page.loadEventFired", 5000);

        let frame_tree = probe.call("Page.getFrameTree", json!({}), 5000)?;
        let frame_id = frame_tree
            .get("frameTree")
            .and_then(|ft| ft.get("frame"))
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| "INTERNAL_ERROR".to_string())?
            .to_string();

        let world = probe.call(
            "Page.createIsolatedWorld",
            json!({
                "frameId": frame_id,
                "worldName": "nexus-sandbox-probe"
            }),
            5000,
        )?;
        let ctx_id = world
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| "INTERNAL_ERROR".to_string())?;

        let eval = probe.call(
            "Runtime.callFunctionOn",
            json!({
                "executionContextId": ctx_id,
                "functionDeclaration": JS_SANDBOX_TEXT,
                "arguments": [],
                "returnByValue": true
            }),
            5000,
        )?;
        let page_text = eval
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let chrome_sandbox_ok = page_text.contains("adequately sandboxed")
            && !page_text.contains("not adequately sandboxed");

        let proc_info = probe.browser_call("SystemInfo.getProcessInfo", json!({}), 5000)?;
        let processes = proc_info
            .get("processInfo")
            .and_then(Value::as_array)
            .ok_or_else(|| "INTERNAL_ERROR".to_string())?;

        let mut renderer_count: u64 = 0;
        let mut verified_renderers: u64 = 0;
        let mut all_nnp = true;
        let mut all_seccomp = true;
        let mut min_filters: Option<u64> = None;

        for proc_entry in processes {
            let ptype = proc_entry.get("type").and_then(Value::as_str).unwrap_or("");
            if ptype != "renderer" {
                continue;
            }
            let pid = match proc_entry.get("id").and_then(Value::as_u64) {
                Some(p) if p > 0 => p,
                _ => continue,
            };
            renderer_count += 1;

            let status_path = format!("/proc/{}/status", pid);
            if let Ok(status_text) = std::fs::read_to_string(&status_path) {
                let (nnp, seccomp, filters) = parse_proc_sandbox_status(&status_text);
                let nnp_ok = nnp == Some(1);
                let seccomp_ok = seccomp == Some(2);
                let filters_ok = filters.unwrap_or(0) >= 1;
                if !nnp_ok {
                    all_nnp = false;
                }
                if !seccomp_ok || !filters_ok {
                    all_seccomp = false;
                }
                if let Some(f) = filters {
                    min_filters = Some(match min_filters {
                        Some(prev) => prev.min(f),
                        None => f,
                    });
                } else {
                    min_filters = Some(0);
                }
                if nnp_ok && seccomp_ok && filters_ok {
                    verified_renderers += 1;
                }
            } else {
                all_nnp = false;
                all_seccomp = false;
            }
        }

        let proc_ok =
            renderer_count > 0 && verified_renderers == renderer_count && all_nnp && all_seccomp;
        let overall_ok = chrome_sandbox_ok && proc_ok;
        if !overall_ok {
            return Err("SANDBOX_FAILED".to_string());
        }

        Ok(json!({
            "ok": overall_ok,
            "sandboxed": overall_ok,
            "chromeSandboxOk": chrome_sandbox_ok,
            "procVerified": proc_ok,
            "rendererCount": renderer_count,
            "verifiedRenderers": verified_renderers,
            "noNewPrivs": if renderer_count > 0 && all_nnp { 1 } else { 0 },
            "seccomp": if renderer_count > 0 && all_seccomp { 2 } else { 0 },
            "seccompFilters": min_filters.unwrap_or(0),
        }))
    }

    fn execute_inner(
        &mut self,
        raw_cmd: &Value,
        op_name: &mut Option<String>,
        _total_start: Instant,
    ) -> Result<OpSuccess, EngineError> {
        let obj = raw_cmd
            .as_object()
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "Command must be a JSON object"))?;

        #[cfg(test)]
        let validation = timeline::span("validate");
        let raw_op = obj
            .get("op")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();

        let canonical_op = match raw_op.as_str() {
            "open" | "goto" => "navigate",
            "scan" => "discover",
            "quit" => "exit",
            other => other,
        };

        if canonical_op.is_empty() || !is_supported_op(canonical_op) {
            return Err(EngineError::new(
                "UNSUPPORTED_OP",
                format!("Unsupported operation \"{}\"", raw_op),
            ));
        }

        *op_name = Some(canonical_op.to_string());
        let timeout_ms = normalize_timeout_ms(obj.get("timeoutMs"))?;

        if self.closed && canonical_op != "exit" {
            return Err(EngineError::new(
                "SESSION_CLOSED",
                "Executor session is closed",
            ));
        }

        let route = match canonical_op {
            "api" => "api",
            "discover" | "observe" | "extract" | "assert" | "wait" => "semantic",
            "click" | "press" | "fill" | "navigate" => "browser",
            _ => "control",
        };
        if obj.get("path").is_some_and(|p| p != route) {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "Operation path mismatch",
            ));
        }
        #[cfg(test)]
        drop(validation);
        if route == "browser" || matches!(canonical_op, "reset" | "exit") {
            self.paused = None;
        }
        let protected = self.policy.is_some() && route == "browser";
        let guarded;
        let obj = if protected {
            self.policy
                .as_mut()
                .unwrap()
                .begin(canonical_op, obj)
                .map_err(|code| EngineError::new(code, "Account policy stopped action"))?;
            if canonical_op != "navigate" && !self.safe_page(timeout_ms) {
                self.policy.as_mut().unwrap().finish(false, true);
                return Err(EngineError::new(
                    "HANDOFF_REQUIRED",
                    "Check page and authorization",
                ));
            }
            guarded = if canonical_op == "fill" {
                let mut args = obj.clone();
                args.insert("browse".into(), json!(true));
                Some(args)
            } else {
                None
            };
            guarded.as_ref().unwrap_or(obj)
        } else {
            obj
        };
        let outcome = (|| match canonical_op {
            "ping" => Ok(OpSuccess {
                data: json!({
                    "pong": true,
                    "backend": "cdp-native",
                    "mode": "launch-sandboxed-pipe",
                    "chromiumSandbox": true,
                    "coldStartMs": self.cold_start_ms,
                    "warm": self.chrome.is_some() && !self.closed,
                    "epoch": self.epoch,
                    "modelCalls": 0,
                }),
                dispatch_ms: 0.0,
                confirm_ms: 0.0,
            }),
            "exit" => {
                let d_start = Instant::now();
                self.close();
                Ok(OpSuccess {
                    data: json!({ "exited": true }),
                    dispatch_ms: elapsed_ms(d_start),
                    confirm_ms: 0.0,
                })
            }
            "observe" => self.observe(obj, timeout_ms),
            "api" => {
                if obj.get("contract").and_then(Value::as_str) != Some("fixture.health")
                    || obj
                        .keys()
                        .any(|k| !matches!(k.as_str(), "id" | "op" | "path" | "contract"))
                {
                    return Err(EngineError::new("MALFORMED_INPUT", "Invalid API contract"));
                }
                let grant = self
                    .fixture_api
                    .as_ref()
                    .ok_or_else(|| EngineError::new("ACCESS_DENIED", "API grant required"))?;
                let start = Instant::now();
                if !grant.health().unwrap_or(false) {
                    return Err(EngineError::new("API_ERROR", "Health check failed"));
                }
                Ok(OpSuccess {
                    data: json!({"healthy":true}),
                    dispatch_ms: elapsed_ms(start),
                    confirm_ms: 0.0,
                })
            }
            "reset" => self.op_reset(timeout_ms),
            "navigate" => self.op_navigate(obj, timeout_ms),
            "discover" => self.op_discover(obj, timeout_ms),
            "click" => self.op_click(obj, timeout_ms),
            "fill" => self.op_fill(obj, timeout_ms),
            "press" => self.op_press(obj, timeout_ms),
            "extract" => self.op_extract(obj, timeout_ms),
            "wait" => self.op_wait(obj, timeout_ms),
            "assert" => self.op_assert(obj, timeout_ms),
            "replay" => self.op_replay(obj),
            _ => Err(EngineError::new("UNSUPPORTED_OP", "Unsupported operation")),
        })();
        if protected {
            let blocked = outcome
                .as_ref()
                .is_err_and(|e| e.code == "HANDOFF_REQUIRED")
                || outcome
                    .as_ref()
                    .is_ok_and(|v| v.data["status"].as_u64().is_some_and(|n| n >= 400))
                || !self.safe_page(timeout_ms);
            self.policy
                .as_mut()
                .unwrap()
                .finish(outcome.is_ok(), blocked);
            if blocked {
                return Err(EngineError::new(
                    "HANDOFF_REQUIRED",
                    "Review challenge, destination or response",
                ));
            }
        }
        outcome
    }

    fn safe_page(&mut self, timeout: u64) -> bool {
        let Some(page) = self.policy.as_ref().and_then(|p| p.page.clone()) else {
            return false;
        };
        self.chrome.is_some()
            && self
                .call_in_world(
                    include_str!("guard.js"),
                    vec![json!(page)],
                    true,
                    false,
                    None,
                    timeout,
                )
                .is_ok_and(|r| r["result"]["value"] == true)
    }

    fn ensure_ready(&mut self, timeout_ms: u64) -> Result<(), EngineError> {
        if self.closed {
            return Err(EngineError::new(
                "SESSION_CLOSED",
                "Browser session is already closed",
            ));
        }
        if self.chrome.is_some() {
            return Ok(());
        }
        let start = Instant::now();
        let mut chrome = Chrome::launch(self.eager).map_err(|code| {
            map_cdp_error(
                &code,
                "BROWSER_LAUNCH_FAILED",
                "Failed to initialize Chrome",
            )
        })?;

        if let Err(code) = chrome
            .call("Page.enable", json!({}), timeout_ms)
            .and_then(|_| chrome.call("Runtime.enable", json!({}), timeout_ms))
            .and_then(|_| chrome.call("DOM.enable", json!({}), timeout_ms))
            .and_then(|_| chrome.call("Network.enable", json!({}), timeout_ms))
        {
            chrome.close();
            return Err(map_cdp_error(
                &code,
                "BROWSER_LAUNCH_FAILED",
                "Failed to enable CDP domains",
            ));
        }

        self.cold_start_ms = Some(elapsed_ms(start));
        self.chrome = Some(chrome);
        Ok(())
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.ref_map.clear();
        self.has_ref_group = false;
        self.snapshot.invalidate();
        self.isolated_context_id = None;
        if let Some(mut chrome) = self.chrome.take() {
            chrome.close();
        }
    }

    fn clear_refs(&mut self) {
        self.ref_map.clear();
        if self.has_ref_group {
            self.has_ref_group = false;
            if let Some(ref mut chrome) = self.chrome {
                let _ = chrome.call(
                    "Runtime.releaseObjectGroup",
                    json!({ "objectGroup": REF_OBJECT_GROUP }),
                    1000,
                );
            }
        }
    }

    fn release_tmp_objects(&mut self) {
        if let Some(ref mut chrome) = self.chrome {
            let _ = chrome.call(
                "Runtime.releaseObjectGroup",
                json!({ "objectGroup": TMP_OBJECT_GROUP }),
                1000,
            );
        }
    }

    fn release_object(&mut self, object_id: &str) {
        if let Some(ref mut chrome) = self.chrome {
            let _ = chrome.call(
                "Runtime.releaseObject",
                json!({ "objectId": object_id }),
                1000,
            );
        }
    }

    fn ensure_isolated_world(&mut self, timeout_ms: u64) -> Result<i64, EngineError> {
        if let Some(ctx_id) = self.isolated_context_id {
            return Ok(ctx_id);
        }
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let frame_tree = chrome
            .call("Page.getFrameTree", json!({}), timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read frame tree"))?;
        let frame_id = frame_tree
            .get("frameTree")
            .and_then(|ft| ft.get("frame"))
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing main frame id"))?
            .to_string();

        let world = chrome
            .call(
                "Page.createIsolatedWorld",
                json!({
                    "frameId": frame_id,
                    "worldName": "nexus-isolated"
                }),
                timeout_ms,
            )
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to create isolated world"))?;

        let ctx_id = world
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing executionContextId"))?;

        self.observer_ready = false;
        self.helpers_ready = false;
        self.form_ready = false;
        self.isolated_context_id = Some(ctx_id);
        Ok(ctx_id)
    }

    fn call_in_world(
        &mut self,
        fn_decl: &str,
        args: Vec<Value>,
        return_by_value: bool,
        await_promise: bool,
        object_group: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Value, EngineError> {
        let ctx_id = self.ensure_isolated_world(timeout_ms)?;
        let call_args: Vec<Value> = args.into_iter().map(|v| json!({ "value": v })).collect();
        let mut params = json!({
            "executionContextId": ctx_id,
            "functionDeclaration": fn_decl,
            "arguments": call_args,
            "returnByValue": return_by_value,
            "awaitPromise": await_promise,
        });
        if let Some(group) = object_group {
            if let Some(map) = params.as_object_mut() {
                map.insert("objectGroup".to_string(), Value::String(group.to_string()));
            }
        }

        let res = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome.call("Runtime.callFunctionOn", params, timeout_ms)
        };

        let res = match res {
            Ok(v) => v,
            Err(code) => {
                // Retry once only on CDP remote error (e.g. invalidated isolated context after navigation).
                // Never retry on timed-out calls or transport/session failures.
                if code == "CDP_REMOTE_ERROR" {
                    self.snapshot.invalidate();
                    self.isolated_context_id = None;
                    let new_ctx = self.ensure_isolated_world(timeout_ms)?;
                    // An unsolicited document replacement invalidates the old isolated world.
                    // Only rehydrate read-only helpers here, never redispatch an input action.
                    if fn_decl == crate::browse::DISCOVER
                        || fn_decl == crate::browse::INSTALL.as_str()
                    {
                        self.browse_ready(false, timeout_ms)?;
                    }
                    let retry_args: Vec<Value> = call_args;
                    let mut retry_params = json!({
                        "executionContextId": new_ctx,
                        "functionDeclaration": fn_decl,
                        "arguments": retry_args,
                        "returnByValue": return_by_value,
                        "awaitPromise": await_promise,
                    });
                    if let Some(group) = object_group {
                        if let Some(map) = retry_params.as_object_mut() {
                            map.insert("objectGroup".to_string(), Value::String(group.to_string()));
                        }
                    }
                    let chrome = self.chrome.as_mut().ok_or_else(|| {
                        EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                    })?;
                    chrome
                        .call("Runtime.callFunctionOn", retry_params, timeout_ms)
                        .map_err(|c| {
                            map_cdp_error(&c, "INTERNAL_ERROR", "CDP Runtime call failed")
                        })?
                } else {
                    return Err(map_cdp_error(
                        &code,
                        "INTERNAL_ERROR",
                        "CDP Runtime call failed",
                    ));
                }
            }
        };

        if let Some(exc) = res.get("exceptionDetails") {
            let exc_text = exc
                .get("exception")
                .and_then(|e| e.get("description").or_else(|| e.get("value")))
                .and_then(Value::as_str)
                .or_else(|| exc.get("text").and_then(Value::as_str))
                .unwrap_or("Execution error");
            if exc_text.contains("TIMEOUT") {
                return Err(EngineError::new("TIMEOUT", "Operation timed out"));
            }
            if exc_text.contains("TARGET_NOT_FOUND") {
                return Err(EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Wait root element not found",
                ));
            }
            if exc_text.contains("MALFORMED_INPUT") {
                return Err(EngineError::new(
                    "MALFORMED_INPUT",
                    "Invalid selector syntax",
                ));
            }
            return Err(EngineError::new("INTERNAL_ERROR", exc_text));
        }

        Ok(res)
    }

    fn call_on_object(
        &mut self,
        object_id: &str,
        fn_decl: &str,
        args: Vec<Value>,
        return_by_value: bool,
        timeout_ms: u64,
    ) -> Result<Value, EngineError> {
        let call_args: Vec<Value> = args.into_iter().map(|v| json!({ "value": v })).collect();
        let params = json!({
            "awaitPromise": fn_decl == crate::browse::PREPARE,
            "objectId": object_id,
            "functionDeclaration": fn_decl,
            "arguments": call_args,
            "returnByValue": return_by_value,
        });
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
        let res = chrome
            .call("Runtime.callFunctionOn", params, timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "CDP object call failed"))?;

        if let Some(exc) = res.get("exceptionDetails") {
            let msg = exc
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("Object call exception");
            return Err(EngineError::new("INTERNAL_ERROR", msg));
        }
        Ok(res)
    }

    fn get_url_and_title(
        &mut self,
        timeout_ms: u64,
    ) -> Result<(String, (String, usize, bool)), EngineError> {
        let res = self.call_in_world(JS_GET_URL_TITLE, vec![], true, false, None, timeout_ms)?;
        let val = res.get("result").and_then(|r| r.get("value"));
        let raw_url = val
            .and_then(|v| v.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_title = val
            .and_then(|v| v.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let safe_url = sanitize_observation_url(raw_url);
        let safe_title = sanitize_page_text(raw_title, 256, true);
        Ok((safe_url, safe_title))
    }

    fn op_reset(&mut self, timeout_ms: u64) -> Result<OpSuccess, EngineError> {
        self.clear_refs();
        self.epoch += 1;
        self.snapshot.invalidate();
        self.isolated_context_id = None;
        if let Some(ref mut chrome) = self.chrome {
            chrome.clear_events();
            let _ = chrome.call("Page.navigate", json!({ "url": "about:blank" }), timeout_ms);
            let _ = chrome.wait_event("Page.domContentEventFired", timeout_ms.min(2000));
        }
        Ok(OpSuccess {
            data: json!({
                "reset": true,
                "epoch": self.epoch,
            }),
            dispatch_ms: 0.0,
            confirm_ms: 0.0,
        })
    }

    fn op_navigate(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let raw_url = obj
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                EngineError::new("MALFORMED_INPUT", "navigate requires a non-empty \"url\"")
            })?;

        let safe_url = validate_navigation_url(raw_url)?;
        let wait_until = obj
            .get("waitUntil")
            .and_then(Value::as_str)
            .unwrap_or("domcontentloaded");

        self.ensure_ready(timeout_ms)?;
        self.clear_refs();
        self.epoch += 1;
        self.snapshot.invalidate();
        self.isolated_context_id = None;

        let d_start = Instant::now();
        let status = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome.clear_events();
            let nav_res = chrome
                .call("Page.navigate", json!({ "url": safe_url }), timeout_ms)
                .map_err(|c| map_cdp_error(&c, "NAVIGATION_FAILED", "Navigation failed"))?;
            if let Some(err_text) = nav_res.get("errorText").and_then(Value::as_str) {
                if !err_text.is_empty() {
                    return Err(EngineError::new("NAVIGATION_FAILED", "Navigation failed"));
                }
            }
            let nav_frame_id = nav_res
                .get("frameId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let nav_loader_id = nav_res
                .get("loaderId")
                .and_then(Value::as_str)
                .map(str::to_string);

            let remaining = timeout_ms
                .saturating_sub(elapsed_ms(d_start) as u64)
                .max(10);
            let event_name = match wait_until {
                "load" | "networkidle" => "Page.loadEventFired",
                _ => "Page.domContentEventFired",
            };
            chrome.wait_event(event_name, remaining).map_err(|c| {
                map_cdp_error(&c, "NAVIGATION_FAILED", "Timed out waiting for navigation")
            })?;

            chrome.take_document_status(nav_frame_id.as_deref(), nav_loader_id.as_deref())
        };
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        let (final_url, (title_text, title_bytes, title_truncated)) =
            self.get_url_and_title(timeout_ms)?;
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "url": final_url,
                "status": status.map(Value::from).unwrap_or(Value::Null),
                "title": {
                    "text": title_text,
                    "bytes": title_bytes,
                    "truncated": title_truncated,
                    "untrusted": true,
                },
                "epoch": self.epoch,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn browse_ready(&mut self, form: bool, timeout: u64) -> Result<(), EngineError> {
        self.ensure_isolated_world(timeout)?;
        if !self.helpers_ready {
            self.call_in_world(&crate::browse::BOOT, vec![], true, false, None, timeout)
                .map_err(|_| {
                    EngineError::new("INTERNAL_ERROR", "Semantic helper initialization failed")
                })?;
            self.helpers_ready = true;
        }
        if form && !self.form_ready {
            self.call_in_world(&crate::browse::INSTALL, vec![], true, false, None, timeout)
                .map_err(|_| {
                    EngineError::new("INTERNAL_ERROR", "Form helper initialization failed")
                })?;
            self.form_ready = true;
        }
        Ok(())
    }

    // Return the sole node directly. No cached selector result can outlive a mutation.
    fn unique_selector(
        &mut self,
        selector: &str,
        timeout: u64,
    ) -> Result<ResolvedTarget, EngineError> {
        let reply = self.call_in_world(
            crate::browse::UNIQUE,
            vec![json!(selector)],
            false,
            false,
            Some(TMP_OBJECT_GROUP),
            timeout,
        )?;
        let value = &reply["result"];
        if let Some(n) = value["value"].as_u64() {
            if n == 0 {
                return Err(EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Target element not found",
                ));
            }
            return Err(EngineError::with_details(
                "AMBIGUOUS_TARGET",
                format!(
                    "Ambiguous target matched {} elements; refine target or use discover ref",
                    n
                ),
                json!({"count":n}),
            ));
        }
        let id = value["objectId"]
            .as_str()
            .filter(|_| value["subtype"] == "node")
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Expected node handle"))?;
        Ok(ResolvedTarget {
            object_id: id.to_owned(),
            owned: true,
        })
    }

    fn observe(
        &mut self,
        obj: &Map<String, Value>,
        timeout: u64,
    ) -> Result<OpSuccess, EngineError> {
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "op" | "id" | "path" | "since" | "force" | "timeoutMs"
            )
        }) || obj.get("force").is_some_and(|v| !v.is_boolean())
            || obj
                .get("since")
                .is_some_and(|v| !v.as_str().is_some_and(|s| s.len() <= 64))
        {
            return Err(EngineError::new("MALFORMED_INPUT", "Invalid observation"));
        }
        static SCRIPT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let script = SCRIPT.get_or_init(|| {
            include_str!("observe.js").replace("__COLLECT__", JS_DISCOVER_ELEMENTS)
        });
        self.ensure_ready(timeout)?;
        let start = Instant::now();
        self.ensure_isolated_world(timeout)?;
        let args = vec![
            obj.get("since").cloned().unwrap_or(Value::Null),
            json!(obj.get("force").and_then(Value::as_bool).unwrap_or(false)),
        ];
        let mut res = if self.observer_ready {
            self.call_in_world(
                "function(s,f){return globalThis.__nxObserve?.(s,f)}",
                args.clone(),
                true,
                false,
                None,
                timeout,
            )?
        } else {
            Value::Null
        };
        if !self.observer_ready {
            res = self.call_in_world(script, args, true, false, None, timeout)?;
        }
        if !res["result"]["value"].is_object() {
            self.observer_ready = false;
            return Err(EngineError::new(
                "INTERNAL_ERROR",
                "Observation unavailable",
            ));
        }
        self.observer_ready = true;
        Ok(OpSuccess {
            data: res["result"]["value"].take(),
            dispatch_ms: elapsed_ms(start),
            confirm_ms: 0.0,
        })
    }

    fn op_discover(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let limit = match obj.get("limit") {
            None | Some(Value::Null) => DEFAULT_DISCOVER_LIMIT,
            Some(v) => {
                let n = v
                    .as_u64()
                    .or_else(|| {
                        v.as_f64()
                            .filter(|f| f.is_finite() && *f >= 1.0)
                            .map(|f| f as u64)
                    })
                    .ok_or_else(|| {
                        EngineError::new(
                            "MALFORMED_INPUT",
                            format!(
                                "discover limit must be between 1 and {}",
                                MAX_DISCOVER_LIMIT
                            ),
                        )
                    })?;
                if n < 1 || n > MAX_DISCOVER_LIMIT as u64 {
                    return Err(EngineError::new(
                        "MALFORMED_INPUT",
                        format!(
                            "discover limit must be between 1 and {}",
                            MAX_DISCOVER_LIMIT
                        ),
                    ));
                }
                n as usize
            }
        };
        let delta = match obj.get("delta") {
            None => false,
            Some(Value::Bool(v)) => *v,
            _ => return Err(EngineError::new("MALFORMED_INPUT", "delta must be boolean")),
        };
        let include_hidden = obj
            .get("includeHidden")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let browse = browse_requested(obj)?;
        if browse && include_hidden {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "Semantic capture requires visible targets",
            ));
        }
        self.ensure_ready(timeout_ms)?;
        self.clear_refs();
        self.epoch += 1;
        let current_epoch = self.epoch;

        let d_start = Instant::now();
        if browse {
            self.browse_ready(false, timeout_ms)?;
        }
        self.has_ref_group = true;
        // Keep metadata and handles from one synchronous DOM snapshot.
        static PACKED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let script = if browse {
            crate::browse::DISCOVER
        } else {
            PACKED.get_or_init(||format!(
            "function(opts){{const a=({})(opts);a.__nxMeta=JSON.stringify(({}).call(a,opts.maxItems));return a}}",
            JS_DISCOVER_ELEMENTS,JS_COLLECT_DISCOVER_META))
        };
        let array_res = self.call_in_world(
            script,
            vec![json!({ "maxItems": limit, "showHidden": include_hidden })],
            false,
            false,
            Some(REF_OBJECT_GROUP),
            timeout_ms,
        )?;
        let array_object_id = array_res
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing discovered array objectId"))?
            .to_string();
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        let mut metadata: Option<Value> = None;

        let props_res = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome
                .call(
                    "Runtime.getProperties",
                    json!({
                        "objectId": array_object_id,
                        "ownProperties": true
                    }),
                    timeout_ms,
                )
                .map_err(|c| {
                    map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read element properties")
                })
        };
        // The reference group owns the array until the next discovery.
        let props_val = props_res?;

        let mut index_to_oid: HashMap<usize, String> = HashMap::new();
        if let Some(prop_list) = props_val.get("result").and_then(Value::as_array) {
            for prop in prop_list {
                let name = match prop.get("name").and_then(Value::as_str) {
                    Some(n) => n,
                    None => continue,
                };
                if name == "__nxMeta" {
                    metadata = prop["value"]["value"]
                        .as_str()
                        .and_then(|raw| serde_json::from_str(raw).ok());
                }
                if let Ok(idx) = name.parse::<usize>() {
                    if let Some(oid) = prop
                        .get("value")
                        .and_then(|v| v.get("objectId"))
                        .and_then(Value::as_str)
                    {
                        index_to_oid.insert(idx, oid.to_string());
                    }
                }
            }
        }

        let mut meta_payload = metadata
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing semantic metadata"))?;
        let truncated = meta_payload["truncated"].as_bool().unwrap_or(false);
        let Value::Array(metadata_arr) = meta_payload["metadata"].take() else {
            return Err(EngineError::new(
                "INTERNAL_ERROR",
                "Malformed semantic metadata",
            ));
        };
        if metadata_arr.len() > limit || (browse && metadata_arr.len() != index_to_oid.len()) {
            return Err(EngineError::new(
                "INTERNAL_ERROR",
                "Semantic handle mismatch",
            ));
        }
        let mut elements = Vec::with_capacity(metadata_arr.len());
        for (i, meta) in metadata_arr.iter().enumerate() {
            let oid = match index_to_oid.remove(&i) {
                Some(o) => o,
                None => continue,
            };
            self.last_ref_num += 1;
            let ref_id = format!("e{}", self.last_ref_num);
            self.ref_map.insert(
                ref_id.clone(),
                RefEntry {
                    object_id: oid,
                    epoch: current_epoch,
                },
            );

            let raw_name = meta.get("name").and_then(Value::as_str).unwrap_or("");
            let (label_text, _, _) = sanitize_page_text(raw_name, 120, true);

            elements.push(json!({
                "ref": ref_id,
                "tag": meta.get("tag").cloned().unwrap_or(Value::Null),
                "type": meta.get("type").cloned().unwrap_or(Value::Null),
                "role": meta.get("role").cloned().unwrap_or(Value::Null),
                "id": meta.get("id").cloned().unwrap_or(Value::Null),
                "label": label_text,
                "disabled": meta.get("disabled").and_then(Value::as_bool).unwrap_or(false),
            }));
        }

        let raw_url = meta_payload
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("");
        let current_url = sanitize_observation_url(raw_url);
        if delta {
            let world = self
                .isolated_context_id
                .ok_or_else(|| EngineError::new("STALE_REF", "Document changed"))?;
            let count = elements.len();
            let patch = self.snapshot.update(
                world,
                if browse {
                    limit + MAX_DISCOVER_LIMIT
                } else {
                    limit
                },
                include_hidden,
                current_epoch,
                elements,
            );
            return Ok(OpSuccess {
                data: json!({"epoch":current_epoch,"count":count,"truncated":truncated,"delta":patch}),
                dispatch_ms,
                confirm_ms: elapsed_ms(c_start),
            });
        }
        self.snapshot.invalidate();
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "epoch": current_epoch,
                "url": current_url,
                "count": elements.len(),
                "truncated": truncated,
                "elements": elements,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn was_issued_ref(&self, ref_id: &str) -> bool {
        if let Some(rest) = ref_id.strip_prefix('e') {
            if !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
                && !rest.starts_with('0')
            {
                if let Ok(num) = rest.parse::<u64>() {
                    return num <= self.last_ref_num;
                }
            }
        }
        false
    }

    fn resolve_target(
        &mut self,
        target: &TargetSpec,
        timeout_ms: u64,
    ) -> Result<ResolvedTarget, EngineError> {
        #[cfg(test)]
        let _span = timeline::span("resolve");
        match target {
            TargetSpec::Ref(ref_id) => {
                let entry = match self.ref_map.get(ref_id) {
                    Some(e) => e.clone(),
                    None => {
                        if self.was_issued_ref(ref_id) {
                            return Err(EngineError::with_details(
                                "STALE_REF",
                                format!("Reference \"{}\" is stale", ref_id),
                                json!({ "ref": ref_id, "epoch": self.epoch }),
                            ));
                        }
                        return Err(EngineError::with_details(
                            "UNKNOWN_REF",
                            format!("Unknown reference \"{}\"", ref_id),
                            json!({ "ref": ref_id }),
                        ));
                    }
                };
                if entry.epoch != self.epoch {
                    return Err(EngineError::with_details(
                        "STALE_REF",
                        format!("Reference \"{}\" belongs to old epoch", ref_id),
                        json!({
                            "ref": ref_id,
                            "refEpoch": entry.epoch,
                            "currentEpoch": self.epoch,
                        }),
                    ));
                }

                let connected = match self.call_on_object(
                    &entry.object_id,
                    JS_IS_CONNECTED,
                    vec![],
                    true,
                    timeout_ms,
                ) {
                    Ok(v) => v
                        .get("result")
                        .and_then(|r| r.get("value"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    Err(e)
                        if e.code == "TIMEOUT"
                            || e.code == "BROWSER_UNAVAILABLE"
                            || e.code == "SESSION_CLOSED" =>
                    {
                        return Err(e);
                    }
                    Err(_) => false,
                };

                if !connected {
                    self.ref_map.remove(ref_id);
                    self.release_object(&entry.object_id);
                    return Err(EngineError::with_details(
                        "STALE_REF",
                        format!("Reference \"{}\" is detached from DOM", ref_id),
                        json!({ "ref": ref_id }),
                    ));
                }

                Ok(ResolvedTarget {
                    object_id: entry.object_id,
                    owned: false,
                })
            }
            TargetSpec::Selector(sel) => self.unique_selector(sel, timeout_ms),
            TargetSpec::Text(txt) => {
                self.resolve_query_target(json!({ "kind": "text", "text": txt }), timeout_ms)
            }
            TargetSpec::Role { role, name } => self.resolve_query_target(
                json!({ "kind": "role", "role": role, "name": name }),
                timeout_ms,
            ),
        }
    }

    fn resolve_query_target(
        &mut self,
        spec: Value,
        timeout_ms: u64,
    ) -> Result<ResolvedTarget, EngineError> {
        let arr_res = self.call_in_world(
            JS_RESOLVE_TARGET_LIST,
            vec![spec],
            false,
            false,
            Some(TMP_OBJECT_GROUP),
            timeout_ms,
        )?;
        let arr_oid = arr_res
            .get("result")
            .and_then(|r| r.get("objectId"))
            .and_then(Value::as_str)
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing target list objectId"))?
            .to_string();

        let len_res = self.call_on_object(&arr_oid, JS_ARRAY_LEN, vec![], true, timeout_ms);
        let count = match len_res {
            Ok(v) => v
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            Err(e) => {
                self.release_object(&arr_oid);
                return Err(e);
            }
        };

        if count == 0 {
            self.release_object(&arr_oid);
            return Err(EngineError::new(
                "TARGET_NOT_FOUND",
                "Target element not found",
            ));
        }
        if count > 1 {
            self.release_object(&arr_oid);
            return Err(EngineError::with_details(
                "AMBIGUOUS_TARGET",
                format!(
                    "Ambiguous target matched {} elements; refine target or use discover ref",
                    count
                ),
                json!({ "count": count }),
            ));
        }

        let props_res = {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;
            chrome
                .call(
                    "Runtime.getProperties",
                    json!({ "objectId": arr_oid, "ownProperties": true }),
                    timeout_ms,
                )
                .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to read target element"))
        };
        self.release_object(&arr_oid);
        let props = props_res?;

        let el_oid = props
            .get("result")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find_map(|p| {
                    if p.get("name").and_then(Value::as_str) == Some("0") {
                        p.get("value")
                            .and_then(|v| v.get("objectId"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    } else {
                        None
                    }
                })
            })
            .ok_or_else(|| {
                EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Target element vanished before acquisition",
                )
            })?;

        Ok(ResolvedTarget {
            object_id: el_oid,
            owned: true,
        })
    }

    fn op_click(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let target = normalize_target(extract_target_value(obj)?)?;
        self.ensure_ready(timeout_ms)?;
        let resolved = self.resolve_target(&target, timeout_ms)?;

        let result = self.op_click_inner(&resolved.object_id, timeout_ms);
        if resolved.owned {
            self.release_object(&resolved.object_id);
        }
        result
    }

    fn op_click_inner(
        &mut self,
        object_id: &str,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let d_start = Instant::now();
        let prep = self.call_on_object(object_id, JS_PREPARE_CLICK, vec![], true, timeout_ms)?;
        let prep_val = prep
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Failed to inspect click target"))?;

        if !prep_val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let reason = prep_val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            return Err(EngineError::new(
                if reason == "detached" {
                    "STALE_REF"
                } else {
                    "TARGET_NOT_FOUND"
                },
                format!("Target cannot be clicked ({})", reason),
            ));
        }

        let x = prep_val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = prep_val.get("y").and_then(Value::as_f64).unwrap_or(0.0);

        {
            for (evt_type, button, click_count) in [
                ("mouseMoved", "none", 0),
                ("mousePressed", "left", 1),
                ("mouseReleased", "left", 1),
            ] {
                if self.policy.is_some() && evt_type == "mousePressed" {
                    let hit=self.call_on_object(object_id,
                        "function(x,y){return this.isConnected&&!this.matches(':disabled,[aria-disabled=true]')&&this.contains(document.elementFromPoint(x,y))}",
                        vec![json!(x),json!(y)],true,timeout_ms)?;
                    if hit["result"]["value"] != true || !self.safe_page(timeout_ms) {
                        return Err(EngineError::new(
                            "HANDOFF_REQUIRED",
                            "Target changed before press",
                        ));
                    }
                }
                let chrome = self.chrome.as_mut().ok_or_else(|| {
                    EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                })?;
                let mut params = json!({
                    "type": evt_type,
                    "x": x,
                    "y": y,
                    "button": button,
                });
                if click_count > 0 {
                    if let Some(m) = params.as_object_mut() {
                        m.insert("clickCount".to_string(), json!(click_count));
                    }
                }
                chrome
                    .call("Input.dispatchMouseEvent", params, timeout_ms)
                    .map_err(|c| {
                        map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch mouse event")
                    })?;
            }
        }
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        let still_connected = self
            .call_on_object(object_id, JS_IS_CONNECTED, vec![], true, timeout_ms)
            .ok()
            .and_then(|v| v.get("result")?.get("value")?.as_bool())
            .unwrap_or(false);
        let (url, _) = self.get_url_and_title(timeout_ms)?;
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "clicked": true,
                "stillConnected": still_connected,
                "url": url,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_fill(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let raw_val = obj
            .get("value")
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "fill requires \"value\""))?;
        if raw_val.is_null() {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "fill requires \"value\"",
            ));
        }
        let value = value_to_string(raw_val);
        let target = normalize_target(extract_target_value(obj)?)?;

        let browse = browse_requested(obj)?;
        self.ensure_ready(timeout_ms)?;
        if self.policy.is_some() {
            self.chrome
                .as_mut()
                .unwrap()
                .call("Page.bringToFront", json!({}), timeout_ms)
                .map_err(|_| EngineError::new("HANDOFF_REQUIRED", "Unable to activate page"))?;
        }
        if browse {
            self.browse_ready(true, timeout_ms)?;
        }
        let resolved = self.resolve_target(&target, timeout_ms)?;

        // The lookup may itself have observed a document replacement.
        if browse && !self.form_ready {
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            return Err(EngineError::new(
                "STALE_REF",
                "Document changed before fill",
            ));
        }
        let result = self.op_fill_inner(&resolved.object_id, &value, browse, timeout_ms);
        if resolved.owned {
            self.release_object(&resolved.object_id);
        }
        result.map_err(|mut err| {
            err.message = redact_secret(&err.message, &value);
            err
        })
    }

    fn op_fill_inner(
        &mut self,
        object_id: &str,
        value: &str,
        browse: bool,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let d_start = Instant::now();
        let prep = self.call_on_object(
            object_id,
            if browse {
                crate::browse::PREPARE
            } else {
                JS_PREPARE_FILL
            },
            vec![],
            true,
            timeout_ms,
        )?;
        let prep_val = prep
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Failed to prepare fill target"))?;

        if !prep_val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let reason = prep_val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            return Err(EngineError::new(
                if reason == "detached" {
                    "STALE_REF"
                } else {
                    "UNSUPPORTED_OP"
                },
                format!("Target cannot be filled ({})", reason),
            ));
        }

        let had_text = prep_val
            .get("hadText")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if self.policy.is_some() {
            let focused=self.call_on_object(object_id,
                "function(){return document.hasFocus() && this.isConnected && document.activeElement===this && !this.matches(':disabled,[readonly],[type=password i],[autocomplete*=one-time-code i]')}",
                vec![],true,timeout_ms)?;
            if focused["result"]["value"] != true || !self.safe_page(timeout_ms) {
                return Err(EngineError::new(
                    "HANDOFF_REQUIRED",
                    "Field changed before input",
                ));
            }
        }

        {
            let chrome = self
                .chrome
                .as_mut()
                .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;

            if value.is_empty() && had_text {
                for evt_type in ["keyDown", "keyUp"] {
                    chrome
                        .call(
                            "Input.dispatchKeyEvent",
                            json!({
                                "type": evt_type,
                                "key": "Backspace",
                                "code": "Backspace",
                                "windowsVirtualKeyCode": 8,
                            }),
                            timeout_ms,
                        )
                        .map_err(|c| {
                            map_cdp_error(&c, "INTERNAL_ERROR", "Failed to clear input")
                        })?;
                }
            } else if !value.is_empty() {
                chrome
                    .call("Input.insertText", json!({ "text": value }), timeout_ms)
                    .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to insert text"))?;
            }
        }
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        let conf_res = self.call_on_object(
            object_id,
            JS_CONFIRM_FILL,
            vec![Value::String(value.to_string())],
            true,
            timeout_ms,
        )?;
        let conf_val = conf_res
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing fill confirmation"))?;
        let confirmed = conf_val
            .get("confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let actual_len = conf_val
            .get("actualLength")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let confirm_ms = elapsed_ms(c_start);

        let expected_len = value.encode_utf16().count() as u64;
        if !confirmed {
            return Err(EngineError::with_details(
                "ASSERTION_FAILED",
                "Fill confirmation mismatch",
                json!({
                    "expectedLength": expected_len,
                    "actualLength": actual_len,
                }),
            ));
        }

        Ok(OpSuccess {
            data: json!({
                "filled": true,
                "confirmed": true,
                "length": expected_len,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_press(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let key = obj
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| EngineError::new("MALFORMED_INPUT", "press requires non-empty \"key\""))?
            .to_string();

        let has_target =
            obj.contains_key("target") || obj.contains_key("ref") || obj.contains_key("selector");
        self.ensure_ready(timeout_ms)?;

        let mut resolved_owned: Option<String> = None;
        if has_target {
            let target = normalize_target(extract_target_value(obj)?)?;
            let resolved = self.resolve_target(&target, timeout_ms)?;
            let focus_res = self.call_on_object(
                &resolved.object_id,
                JS_FOCUS_ELEMENT,
                vec![],
                true,
                timeout_ms,
            );
            if resolved.owned {
                resolved_owned = Some(resolved.object_id);
            }
            if let Err(e) = focus_res {
                if let Some(oid) = resolved_owned {
                    self.release_object(&oid);
                }
                return Err(e);
            }
        }

        let d_start = Instant::now();
        let dispatch_res = self.dispatch_key_press(&key, timeout_ms);
        if let Some(oid) = resolved_owned {
            self.release_object(&oid);
        }
        dispatch_res?;
        let dispatch_ms = elapsed_ms(d_start);

        let c_start = Instant::now();
        let (url, (title_text, _, _)) = self.get_url_and_title(timeout_ms)?;
        let (safe_title, _, _) = sanitize_page_text(&title_text, 128, true);
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "pressed": key,
                "url": url,
                "title": safe_title,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn dispatch_key_press(&mut self, key: &str, timeout_ms: u64) -> Result<(), EngineError> {
        let chrome = self
            .chrome
            .as_mut()
            .ok_or_else(|| EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running"))?;

        let (cdp_key, code, vk, text) = map_key_spec(key);
        let mut down_params = json!({
            "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
            "key": cdp_key,
            "code": code,
            "windowsVirtualKeyCode": vk,
        });
        if let Some(ref t) = text {
            if let Some(m) = down_params.as_object_mut() {
                m.insert("text".to_string(), Value::String(t.clone()));
                m.insert("unmodifiedText".to_string(), Value::String(t.clone()));
            }
        }
        chrome
            .call("Input.dispatchKeyEvent", down_params, timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch keyDown"))?;

        let up_params = json!({
            "type": "keyUp",
            "key": cdp_key,
            "code": code,
            "windowsVirtualKeyCode": vk,
        });
        chrome
            .call("Input.dispatchKeyEvent", up_params, timeout_ms)
            .map_err(|c| map_cdp_error(&c, "INTERNAL_ERROR", "Failed to dispatch keyUp"))?;
        Ok(())
    }

    fn op_extract(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let mode = obj
            .get("mode")
            .and_then(Value::as_str)
            .or_else(|| obj.get("attr").and_then(Value::as_str))
            .unwrap_or("text");
        if !matches!(mode, "text" | "value" | "html") {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "extract mode must be text, value, or html",
            ));
        }

        let max_bytes = match obj.get("maxBytes") {
            None | Some(Value::Null) => DEFAULT_EXTRACT_MAX_BYTES,
            Some(v) => {
                let n = v
                    .as_u64()
                    .or_else(|| {
                        v.as_f64()
                            .filter(|f| f.is_finite() && *f >= 1.0)
                            .map(|f| f as u64)
                    })
                    .ok_or_else(|| {
                        EngineError::new(
                            "MALFORMED_INPUT",
                            format!(
                                "extract maxBytes must be between {} and {}",
                                MIN_EXTRACT_MAX_BYTES, MAX_EXTRACT_MAX_BYTES
                            ),
                        )
                    })?;
                if n < MIN_EXTRACT_MAX_BYTES as u64 || n > MAX_EXTRACT_MAX_BYTES as u64 {
                    return Err(EngineError::new(
                        "MALFORMED_INPUT",
                        format!(
                            "extract maxBytes must be between {} and {}",
                            MIN_EXTRACT_MAX_BYTES, MAX_EXTRACT_MAX_BYTES
                        ),
                    ));
                }
                n as usize
            }
        };

        let target = normalize_target(extract_target_value(obj)?)?;
        self.ensure_ready(timeout_ms)?;
        let d_start = Instant::now();
        let ext_val = if let TargetSpec::Selector(selector) = &target {
            // Query and read in a single isolated-world turn. Only static source is
            // composed here. The selector is always a structured CDP argument.
            static READ: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
                format!("function(sel,mode) {{ const nodes=document.querySelectorAll(sel); if(nodes.length!==1) return {{matches:nodes.length}}; return ({}).call(nodes[0],mode); }}",JS_EXTRACT_ELEMENT)
            });
            self.call_in_world(
                &READ,
                vec![json!(selector), json!(mode)],
                true,
                false,
                None,
                timeout_ms,
            )?
        } else {
            let resolved = self.resolve_target(&target, timeout_ms)?;
            let read = self.call_on_object(
                &resolved.object_id,
                JS_EXTRACT_ELEMENT,
                vec![json!(mode)],
                true,
                timeout_ms,
            );
            if resolved.owned {
                self.release_object(&resolved.object_id);
            }
            read?
        };
        let dispatch_ms = elapsed_ms(d_start);

        let payload = ext_val
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing extract result"))?;
        if let Some(n) = payload.get("matches").and_then(Value::as_u64) {
            if n == 0 {
                return Err(EngineError::new(
                    "TARGET_NOT_FOUND",
                    "Target element not found",
                ));
            }
            return Err(EngineError::with_details(
                "AMBIGUOUS_TARGET",
                format!(
                    "Ambiguous target matched {} elements; refine target or use discover ref",
                    n
                ),
                json!({"count":n}),
            ));
        }
        if payload
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(EngineError::new(
                "UNSUPPORTED_OP",
                "Extraction is blocked for password and one-time-code fields",
            ));
        }

        let raw_text = payload.get("value").and_then(Value::as_str).unwrap_or("");
        let c_start = Instant::now();
        let (text, bytes, truncated) = sanitize_page_text(raw_text, max_bytes, mode == "text");
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "mode": mode,
                "text": text,
                "bytes": bytes,
                "truncated": truncated,
                "untrusted": true,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_wait(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let event = obj
            .get("event")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("selector");
        if !matches!(
            event,
            "selector" | "text" | "load" | "domcontentloaded" | "networkidle" | "dom_change"
        ) {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                format!("Unsupported wait event \"{}\"", event),
            ));
        }

        let has_target =
            obj.contains_key("target") || obj.contains_key("ref") || obj.contains_key("selector");
        let target = if has_target {
            Some(normalize_target(extract_target_value(obj)?)?)
        } else {
            None
        };
        let text = obj.get("text").and_then(Value::as_str).map(str::to_string);
        let state = obj
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("visible");

        if event == "selector" && target.is_none() {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "wait event \"selector\" requires a target",
            ));
        }
        if event == "text" && text.as_deref().map(str::is_empty).unwrap_or(true) {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "wait event \"text\" requires \"text\"",
            ));
        }

        self.ensure_ready(timeout_ms)?;
        let d_start = Instant::now();

        match event {
            "load" | "networkidle" => {
                let rs = self
                    .call_in_world(JS_READY_STATE, vec![], true, false, None, timeout_ms)?
                    .get("result")
                    .and_then(|r| r.get("value"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if rs != "complete" {
                    let chrome = self.chrome.as_mut().ok_or_else(|| {
                        EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                    })?;
                    chrome
                        .wait_event("Page.loadEventFired", timeout_ms)
                        .map_err(|c| map_cdp_error(&c, "TIMEOUT", "Timed out waiting for load"))?;
                }
            }
            "domcontentloaded" => {
                let rs = self
                    .call_in_world(JS_READY_STATE, vec![], true, false, None, timeout_ms)?
                    .get("result")
                    .and_then(|r| r.get("value"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if rs == "loading" || rs.is_empty() {
                    let chrome = self.chrome.as_mut().ok_or_else(|| {
                        EngineError::new("BROWSER_UNAVAILABLE", "Chrome is not running")
                    })?;
                    chrome
                        .wait_event("Page.domContentEventFired", timeout_ms)
                        .map_err(|c| {
                            map_cdp_error(&c, "TIMEOUT", "Timed out waiting for domcontentloaded")
                        })?;
                }
            }
            "selector" => {
                let sel = match target {
                    Some(TargetSpec::Selector(s)) => s,
                    _ => {
                        return Err(EngineError::new(
                            "MALFORMED_INPUT",
                            "wait event \"selector\" requires a CSS selector",
                        ))
                    }
                };
                self.call_in_world(
                    JS_WAIT_SELECTOR,
                    vec![json!({ "sel": sel, "state": state, "timeout": timeout_ms })],
                    true,
                    true,
                    None,
                    timeout_ms.saturating_add(500),
                )?;
            }
            "text" => {
                let sel = match target {
                    Some(TargetSpec::Selector(s)) => Some(s),
                    _ => None,
                };
                let expected = text.unwrap_or_default();
                self.call_in_world(
                    JS_WAIT_TEXT,
                    vec![json!({ "sel": sel, "text": expected, "timeout": timeout_ms })],
                    true,
                    true,
                    None,
                    timeout_ms.saturating_add(500),
                )?;
            }
            "dom_change" => {
                let sel = match target {
                    Some(TargetSpec::Selector(s)) => Some(s),
                    _ => None,
                };
                self.call_in_world(
                    JS_WAIT_DOM_CHANGE,
                    vec![json!({ "sel": sel, "timeout": timeout_ms })],
                    true,
                    true,
                    None,
                    timeout_ms.saturating_add(500),
                )?;
            }
            _ => {}
        }

        let dispatch_ms = elapsed_ms(d_start);
        Ok(OpSuccess {
            data: json!({
                "waited": event,
                "satisfied": true,
            }),
            dispatch_ms,
            confirm_ms: 0.0,
        })
    }

    fn op_assert(
        &mut self,
        obj: &Map<String, Value>,
        timeout_ms: u64,
    ) -> Result<OpSuccess, EngineError> {
        let target = normalize_target(extract_target_value(obj)?)?;
        let equals = obj
            .get("equals")
            .filter(|v| !v.is_null())
            .map(value_to_string);
        let contains = obj
            .get("contains")
            .filter(|v| !v.is_null())
            .map(value_to_string);
        let matches = obj
            .get("matches")
            .filter(|v| !v.is_null())
            .map(value_to_string);
        let visible = obj.get("visible").and_then(Value::as_bool);

        if equals.is_none() && contains.is_none() && matches.is_none() && visible.is_none() {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "assert requires at least one of equals, contains, matches, or visible",
            ));
        }

        let mode = obj.get("mode").and_then(Value::as_str).unwrap_or("text");
        let needs_text = equals.is_some() || contains.is_some() || matches.is_some();

        self.ensure_ready(timeout_ms)?;
        let resolved = self.resolve_target(&target, timeout_ms)?;

        let d_start = Instant::now();
        let snap_res = self.call_on_object(
            &resolved.object_id,
            JS_ASSERT_SNAPSHOT,
            vec![json!({ "mode": mode, "needsText": needs_text })],
            true,
            timeout_ms,
        );
        if resolved.owned {
            self.release_object(&resolved.object_id);
        }
        let snap_val = snap_res?;
        let dispatch_ms = elapsed_ms(d_start);

        let payload = snap_val
            .get("result")
            .and_then(|r| r.get("value"))
            .ok_or_else(|| EngineError::new("INTERNAL_ERROR", "Missing assert snapshot"))?;

        if payload
            .get("blocked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(EngineError::new(
                "UNSUPPORTED_OP",
                "Value assertion is blocked for password and one-time-code fields",
            ));
        }

        let actual_visible = payload
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let raw_text = payload.get("text").and_then(Value::as_str).unwrap_or("");

        let c_start = Instant::now();
        let (actual_text, actual_bytes, actual_truncated) =
            sanitize_page_text(raw_text, 1024, true);
        let actual_obj = json!({
            "text": actual_text,
            "bytes": actual_bytes,
            "truncated": actual_truncated,
            "untrusted": true,
        });

        if let Some(exp_vis) = visible {
            if actual_visible != exp_vis {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected visible={} but got {}", exp_vis, actual_visible),
                    json!({ "expectedVisible": exp_vis, "actualVisible": actual_visible }),
                ));
            }
        }
        if let Some(ref exp_eq) = equals {
            if &actual_text != exp_eq {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected equals \"{}\" but got \"{}\"", exp_eq, actual_text),
                    json!({ "expected": exp_eq, "actual": actual_obj }),
                ));
            }
        }
        if let Some(ref exp_sub) = contains {
            if !actual_text.contains(exp_sub.as_str()) {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected text to contain \"{}\"", exp_sub),
                    json!({ "expectedContains": exp_sub, "actual": actual_obj }),
                ));
            }
        }
        if let Some(ref pattern) = matches {
            if !regex_matches(pattern, &actual_text)? {
                return Err(EngineError::with_details(
                    "ASSERTION_FAILED",
                    format!("Expected text to match /{}/", pattern),
                    json!({ "pattern": pattern, "actual": actual_obj }),
                ));
            }
        }
        let confirm_ms = elapsed_ms(c_start);

        Ok(OpSuccess {
            data: json!({
                "passed": true,
                "visible": actual_visible,
                "actual": actual_obj,
            }),
            dispatch_ms,
            confirm_ms,
        })
    }

    fn op_replay(&mut self, obj: &Map<String, Value>) -> Result<OpSuccess, EngineError> {
        let steps = obj
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                EngineError::new("MALFORMED_INPUT", "replay requires a \"steps\" array")
            })?
            .clone();

        let empty_params = Map::new();
        let params = obj
            .get("params")
            .and_then(Value::as_object)
            .unwrap_or(&empty_params);
        let stop_on_failure = obj
            .get("stopOnFailure")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let mut step_results = Vec::with_capacity(steps.len());

        for (i, raw_step) in steps.iter().enumerate() {
            let step_num = i + 1;
            let materialized = match substitute_params(raw_step, params) {
                Ok(m) => {
                    let is_nested_replay = m
                        .as_object()
                        .and_then(|o| o.get("op"))
                        .and_then(Value::as_str)
                        .map(|s| s.trim().eq_ignore_ascii_case("replay"))
                        .unwrap_or(false);
                    if is_nested_replay {
                        Err(EngineError::new(
                            "MALFORMED_INPUT",
                            "Nested replay steps are not allowed",
                        ))
                    } else {
                        Ok(m)
                    }
                }
                Err(e) => Err(e),
            };

            let materialized = match materialized {
                Ok(m) => m,
                Err(e) => {
                    let err_json = e.to_json();
                    if stop_on_failure {
                        return Err(EngineError::with_details(
                            e.code,
                            format!("Replay stopped at step {}: {}", step_num, e.message),
                            json!({
                                "failedStep": step_num,
                                "cause": err_json,
                                "completedSteps": i,
                            }),
                        ));
                    }
                    step_results.push(json!({
                        "step": step_num,
                        "ok": false,
                        "error": err_json,
                    }));
                    continue;
                }
            };

            let res = self.execute(&materialized);
            let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let mut merged = Map::new();
            merged.insert("step".to_string(), json!(step_num));
            if let Some(res_obj) = res.as_object() {
                for (k, v) in res_obj {
                    merged.insert(k.clone(), v.clone());
                }
            }
            step_results.push(Value::Object(merged));

            if !ok && stop_on_failure {
                let step_op = res
                    .get("op")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let err_obj = res.get("error").cloned().unwrap_or_else(|| json!({}));
                let err_code_str = err_obj
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("INTERNAL_ERROR");
                let err_code = static_error_code(err_code_str);
                let err_msg = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Step failed");

                return Err(EngineError::with_details(
                    err_code,
                    format!(
                        "Replay stopped at step {} ({}): {}",
                        step_num, step_op, err_msg
                    ),
                    json!({
                        "failedStep": step_num,
                        "op": res.get("op").cloned().unwrap_or(Value::Null),
                        "cause": err_obj,
                        "completedSteps": i,
                    }),
                ));
            }
        }

        Ok(OpSuccess {
            data: json!({
                "stepsTotal": steps.len(),
                "stepsCompleted": step_results.len(),
                "modelCalls": 0,
                "steps": step_results,
            }),
            dispatch_ms: 0.0,
            confirm_ms: 0.0,
        })
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.close();
    }
}

fn is_supported_op(op: &str) -> bool {
    matches!(
        op,
        "ping"
            | "navigate"
            | "observe"
            | "api"
            | "discover"
            | "click"
            | "fill"
            | "press"
            | "extract"
            | "wait"
            | "assert"
            | "replay"
            | "reset"
            | "exit"
    )
}

fn static_error_code(code: &str) -> &'static str {
    match code {
        "MALFORMED_INPUT" => "MALFORMED_INPUT",
        "UNSUPPORTED_OP" => "UNSUPPORTED_OP",
        "INVALID_URL" => "INVALID_URL",
        "INVALID_CDP_URL" => "INVALID_CDP_URL",
        "MISSING_PARAM" => "MISSING_PARAM",
        "UNKNOWN_REF" => "UNKNOWN_REF",
        "STALE_REF" => "STALE_REF",
        "AMBIGUOUS_TARGET" => "AMBIGUOUS_TARGET",
        "TARGET_NOT_FOUND" => "TARGET_NOT_FOUND",
        "TIMEOUT" => "TIMEOUT",
        "ASSERTION_FAILED" => "ASSERTION_FAILED",
        "NAVIGATION_FAILED" => "NAVIGATION_FAILED",
        "BROWSER_UNAVAILABLE" => "BROWSER_UNAVAILABLE",
        "BROWSER_LAUNCH_FAILED" => "BROWSER_LAUNCH_FAILED",
        "SESSION_CLOSED" => "SESSION_CLOSED",
        _ => "INTERNAL_ERROR",
    }
}

fn map_cdp_error(cdp_code: &str, fallback: &'static str, message: &str) -> EngineError {
    let trimmed = cdp_code.trim();
    let code = match trimmed {
        "TIMEOUT" | "CDP_TIMEOUT" => "TIMEOUT",
        "BROWSER_LAUNCH_FAILED" => "BROWSER_LAUNCH_FAILED",
        "BROWSER_UNAVAILABLE" | "CDP_EOF" | "CDP_NO_SESSION" => "BROWSER_UNAVAILABLE",
        "SESSION_CLOSED" | "CDP_CLOSED" => "SESSION_CLOSED",
        "NAVIGATION_FAILED" => "NAVIGATION_FAILED",
        _ => fallback,
    };
    EngineError::new(code, format!("{}: {}", message, trimmed))
}

fn extract_cmd_id(cmd: &Value) -> Value {
    match cmd.as_object().and_then(|o| o.get("id")) {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(other) => Value::String(value_to_string(other)),
    }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

fn normalize_timeout_ms(raw: Option<&Value>) -> Result<u64, EngineError> {
    match raw {
        None | Some(Value::Null) => Ok(DEFAULT_TIMEOUT_MS),
        Some(v) => {
            let n = v
                .as_u64()
                .or_else(|| {
                    v.as_f64()
                        .filter(|f| f.is_finite() && *f >= 0.0)
                        .map(|f| f as u64)
                })
                .ok_or_else(|| {
                    EngineError::new(
                        "MALFORMED_INPUT",
                        format!(
                            "timeoutMs must be between {} and {}",
                            MIN_TIMEOUT_MS, MAX_TIMEOUT_MS
                        ),
                    )
                })?;
            if n < MIN_TIMEOUT_MS || n > MAX_TIMEOUT_MS {
                return Err(EngineError::new(
                    "MALFORMED_INPUT",
                    format!(
                        "timeoutMs must be between {} and {}",
                        MIN_TIMEOUT_MS, MAX_TIMEOUT_MS
                    ),
                ));
            }
            Ok(n)
        }
    }
}

fn extract_target_value(obj: &Map<String, Value>) -> Result<&Value, EngineError> {
    obj.get("target")
        .or_else(|| obj.get("ref"))
        .or_else(|| obj.get("selector"))
        .ok_or_else(|| {
            EngineError::new(
                "MALFORMED_INPUT",
                "Target must be a ref (e.g. \"e1\"), CSS selector, or { ref | selector | text | role } object",
            )
        })
}

fn normalize_target(raw: &Value) -> Result<TargetSpec, EngineError> {
    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(EngineError::new(
                "MALFORMED_INPUT",
                "Target cannot be empty",
            ));
        }
        if is_ref_syntax(trimmed) {
            return Ok(TargetSpec::Ref(trimmed.to_string()));
        }
        return Ok(TargetSpec::Selector(trimmed.to_string()));
    }

    if let Some(obj) = raw.as_object() {
        if let Some(r) = obj
            .get("ref")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(TargetSpec::Ref(r.to_string()));
        }
        if let Some(sel) = obj
            .get("selector")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(TargetSpec::Selector(sel.to_string()));
        }
        if let Some(txt) = obj
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Ok(TargetSpec::Text(txt.to_string()));
        }
        if let Some(role) = obj
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let name = obj.get("name").and_then(Value::as_str).map(str::to_string);
            return Ok(TargetSpec::Role {
                role: role.to_string(),
                name,
            });
        }
    }

    Err(EngineError::new(
        "MALFORMED_INPUT",
        "Target must be a ref (e.g. \"e1\"), CSS selector, or { ref | selector | text | role } object",
    ))
}

fn is_ref_syntax(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix('e') {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    } else {
        false
    }
}

fn validate_navigation_url(raw: &str) -> Result<String, EngineError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EngineError::new(
            "INVALID_URL",
            "Navigation URL must be a non-empty string",
        ));
    }

    if has_authority_userinfo(trimmed) {
        return Err(EngineError::new(
            "INVALID_URL",
            "Navigation URL must not include userinfo credentials",
        ));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|_| EngineError::new("INVALID_URL", "Malformed navigation URL"))?;

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::new(
            "INVALID_URL",
            "Navigation URL must not include userinfo credentials",
        ));
    }

    let scheme = parsed.scheme();
    if !matches!(scheme, "http" | "https" | "about") {
        return Err(EngineError::with_details(
            "INVALID_URL",
            format!("Disallowed URL scheme \"{scheme}:\""),
            json!({ "protocol": format!("{}:", scheme) }),
        ));
    }

    if scheme == "about" && trimmed != "about:blank" {
        return Err(EngineError::new(
            "INVALID_URL",
            "Only about:blank is permitted for about: URLs",
        ));
    }

    Ok(parsed.to_string())
}

fn has_authority_userinfo(raw: &str) -> bool {
    if let Some(pos) = raw.find("://") {
        let after = &raw[pos + 3..];
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        return after[..end].contains('@');
    }
    false
}

fn is_sensitive_query_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "token"
            | "access_token"
            | "id_token"
            | "refresh_token"
            | "auth"
            | "secret"
            | "password"
            | "passwd"
            | "pwd"
            | "key"
            | "apikey"
            | "api_key"
            | "access_key"
            | "credential"
            | "session"
            | "sid"
            | "cookie"
            | "jwt"
            | "bearer"
            | "sig"
            | "signature"
            | "oauth"
    ) || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.ends_with("_key")
        || lower.starts_with("key_")
}

fn sanitize_observation_url(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let Ok(mut parsed) = Url::parse(raw) else {
        return String::new();
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
    }
    parsed.set_fragment(None);
    if parsed.query().is_some() {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| !is_sensitive_query_key(k))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if kept.is_empty() {
            parsed.set_query(None);
        } else {
            parsed.query_pairs_mut().clear().extend_pairs(kept);
        }
    }
    parsed.to_string()
}

fn sanitize_page_text(raw: &str, max_bytes: usize, collapse_ws: bool) -> (String, usize, bool) {
    let mut cleaned = String::with_capacity(raw.len().min(max_bytes + 64));
    for ch in raw.chars() {
        let code = ch as u32;
        let is_disallowed_ctrl =
            (code <= 0x08) || (code >= 0x0B && code <= 0x1F) || (code >= 0x7F && code <= 0x9F);
        if !is_disallowed_ctrl {
            cleaned.push(ch);
        }
    }
    let normalized = if collapse_ws {
        let mut out = String::with_capacity(cleaned.len());
        let mut in_ws = false;
        for ch in cleaned.trim().chars() {
            if ch.is_whitespace() {
                if !in_ws {
                    out.push(' ');
                    in_ws = true;
                }
            } else {
                out.push(ch);
                in_ws = false;
            }
        }
        out
    } else {
        cleaned
    };

    truncate_utf8(&normalized, max_bytes)
}

fn truncate_utf8(input: &str, max_bytes: usize) -> (String, usize, bool) {
    let limit = max_bytes.max(1);
    if input.len() <= limit {
        return (input.to_string(), input.len(), false);
    }
    let mut end = limit;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let sliced = &input[..end];
    (sliced.to_string(), sliced.len(), true)
}

fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    if secret.len() >= 4 {
        text.replace(secret, "[REDACTED]")
    } else {
        let mut out = text.to_string();
        for q in ['"', '\'', '`'] {
            let pat = format!("{}{}{}", q, secret, q);
            let rep = format!("{}[REDACTED]{}", q, q);
            out = out.replace(&pat, &rep);
        }
        out
    }
}

fn elapsed_ms(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0
}

fn parse_proc_sandbox_status(status: &str) -> (Option<u64>, Option<u64>, Option<u64>) {
    let mut nnp = None;
    let mut seccomp = None;
    let mut filters = None;
    for line in status.lines() {
        if let Some(val) = line.strip_prefix("NoNewPrivs:") {
            nnp = val.trim().parse::<u64>().ok();
        } else if let Some(val) = line.strip_prefix("Seccomp:") {
            seccomp = val.trim().parse::<u64>().ok();
        } else if let Some(val) = line.strip_prefix("Seccomp_filters:") {
            filters = val.trim().parse::<u64>().ok();
        }
    }
    (nnp, seccomp, filters)
}

fn substitute_params(value: &Value, params: &Map<String, Value>) -> Result<Value, EngineError> {
    match value {
        Value::String(s) => {
            if let Some(key) = exact_placeholder_key(s) {
                let val = params.get(key).filter(|v| !v.is_null()).ok_or_else(|| {
                    EngineError::with_details(
                        "MISSING_PARAM",
                        format!("Missing replay parameter \"{}\"", key),
                        json!({ "param": key }),
                    )
                })?;
                return Ok(val.clone());
            }
            let replaced = replace_placeholders(s, params)?;
            Ok(Value::String(replaced))
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(substitute_params(item, params)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), substitute_params(v, params)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn is_param_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-'
}

fn exact_placeholder_key(s: &str) -> Option<&str> {
    if let Some(inner) = s.strip_prefix("{{").and_then(|r| r.strip_suffix("}}")) {
        if !inner.is_empty() && inner.bytes().all(is_param_key_char) {
            return Some(inner);
        }
    }
    if let Some(inner) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}')) {
        if !inner.is_empty() && inner.bytes().all(is_param_key_char) {
            return Some(inner);
        }
    }
    None
}

fn replace_placeholders(s: &str, params: &Map<String, Value>) -> Result<String, EngineError> {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 <= bytes.len() && &bytes[i..i + 2] == b"{{" {
            if let Some(rel_end) = s[i + 2..].find("}}") {
                let key = &s[i + 2..i + 2 + rel_end];
                if !key.is_empty() && key.bytes().all(is_param_key_char) {
                    append_param_str(&mut out, key, params)?;
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }
        if i + 2 <= bytes.len() && &bytes[i..i + 2] == b"${" {
            if let Some(rel_end) = s[i + 2..].find('}') {
                let key = &s[i + 2..i + 2 + rel_end];
                if !key.is_empty() && key.bytes().all(is_param_key_char) {
                    append_param_str(&mut out, key, params)?;
                    i = i + 2 + rel_end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn append_param_str(
    out: &mut String,
    key: &str,
    params: &Map<String, Value>,
) -> Result<(), EngineError> {
    let val = params.get(key).filter(|v| !v.is_null()).ok_or_else(|| {
        EngineError::with_details(
            "MISSING_PARAM",
            format!("Missing replay parameter \"{}\"", key),
            json!({ "param": key }),
        )
    })?;
    if val.is_object() || val.is_array() {
        return Err(EngineError::new(
            "MALFORMED_INPUT",
            format!(
                "Replay parameter \"{}\" cannot be interpolated as object into string",
                key
            ),
        ));
    }
    out.push_str(&value_to_string(val));
    Ok(())
}

fn map_key_spec(key: &str) -> (&str, &str, u32, Option<String>) {
    match key {
        "Enter" => ("Enter", "Enter", 13, Some("\r".to_string())),
        "Tab" => ("Tab", "Tab", 9, None),
        "Escape" | "Esc" => ("Escape", "Escape", 27, None),
        "Backspace" => ("Backspace", "Backspace", 8, None),
        "Delete" => ("Delete", "Delete", 46, None),
        "ArrowUp" => ("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", "ArrowRight", 39, None),
        "Home" => ("Home", "Home", 36, None),
        "End" => ("End", "End", 35, None),
        "PageUp" => ("PageUp", "PageUp", 33, None),
        "PageDown" => ("PageDown", "PageDown", 34, None),
        "Space" | " " => (" ", "Space", 32, Some(" ".to_string())),
        other => {
            let mut chars = other.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let vk = ch.to_ascii_uppercase() as u32;
                (other, other, vk, Some(other.to_string()))
            } else {
                (other, other, 0, None)
            }
        }
    }
}

/// Lightweight bounded pure-Rust regex matcher for `assert.matches` (no external crate, no dynamic JS).
fn regex_matches(pattern: &str, text: &str) -> Result<bool, EngineError> {
    if pattern.len() > 256 {
        return Err(EngineError::new(
            "MALFORMED_INPUT",
            "Regex pattern exceeds 256 bytes",
        ));
    }
    let pat_chars: Vec<char> = pattern.chars().collect();
    let txt_chars: Vec<char> = text.chars().collect();
    let mut steps = 0usize;
    let max_steps = 50_000usize;

    let anchored_start = pat_chars.first() == Some(&'^');
    let p_start = if anchored_start { 1 } else { 0 };
    let starts = if anchored_start {
        0..1
    } else {
        0..txt_chars.len() + 1
    };

    for s in starts {
        if rx_match_here(
            &pat_chars[p_start..],
            &txt_chars[s..],
            &mut steps,
            max_steps,
        ) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn rx_match_here(pat: &[char], txt: &[char], steps: &mut usize, max_steps: usize) -> bool {
    *steps += 1;
    if *steps > max_steps {
        return false;
    }
    if pat.is_empty() {
        return true;
    }
    if pat.len() == 1 && pat[0] == '$' {
        return txt.is_empty();
    }

    let (unit_len, quant) = rx_next_unit(pat);
    let rest = &pat[unit_len + usize::from(quant.is_some())..];
    let unit = &pat[..unit_len];

    match quant {
        Some('*') => rx_match_star(unit, rest, txt, steps, max_steps),
        Some('+') => {
            if !txt.is_empty() && rx_unit_matches(unit, txt[0]) {
                rx_match_star(unit, rest, &txt[1..], steps, max_steps)
            } else {
                false
            }
        }
        Some('?') => {
            if !txt.is_empty()
                && rx_unit_matches(unit, txt[0])
                && rx_match_here(rest, &txt[1..], steps, max_steps)
            {
                return true;
            }
            rx_match_here(rest, txt, steps, max_steps)
        }
        _ => {
            !txt.is_empty()
                && rx_unit_matches(unit, txt[0])
                && rx_match_here(rest, &txt[1..], steps, max_steps)
        }
    }
}

fn rx_match_star(
    unit: &[char],
    rest: &[char],
    txt: &[char],
    steps: &mut usize,
    max_steps: usize,
) -> bool {
    let mut i = 0;
    while i < txt.len() && rx_unit_matches(unit, txt[i]) {
        i += 1;
    }
    loop {
        if rx_match_here(rest, &txt[i..], steps, max_steps) {
            return true;
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    false
}

fn rx_next_unit(pat: &[char]) -> (usize, Option<char>) {
    let ulen = if pat[0] == '\\' && pat.len() >= 2 {
        2
    } else if pat[0] == '[' {
        if let Some(close) = pat[1..].iter().position(|&c| c == ']') {
            close + 2
        } else {
            1
        }
    } else {
        1
    };
    let quant = pat
        .get(ulen)
        .copied()
        .filter(|&c| matches!(c, '*' | '+' | '?'));
    (ulen, quant)
}

fn rx_unit_matches(unit: &[char], ch: char) -> bool {
    if unit.len() == 1 {
        return unit[0] == '.' || unit[0] == ch;
    }
    if unit[0] == '\\' && unit.len() == 2 {
        return match unit[1] {
            'd' => ch.is_ascii_digit(),
            'D' => !ch.is_ascii_digit(),
            'w' => ch.is_ascii_alphanumeric() || ch == '_',
            'W' => !(ch.is_ascii_alphanumeric() || ch == '_'),
            's' => ch.is_whitespace(),
            'S' => !ch.is_whitespace(),
            lit => ch == lit,
        };
    }
    if unit[0] == '[' && unit.last() == Some(&']') && unit.len() >= 2 {
        let inner = &unit[1..unit.len() - 1];
        let (negated, body) = if inner.first() == Some(&'^') {
            (true, &inner[1..])
        } else {
            (false, inner)
        };
        let mut matched = false;
        let mut idx = 0;
        while idx < body.len() {
            if idx + 2 < body.len() && body[idx + 1] == '-' {
                if ch >= body[idx] && ch <= body[idx + 2] {
                    matched = true;
                    break;
                }
                idx += 3;
            } else {
                if ch == body[idx] {
                    matched = true;
                    break;
                }
                idx += 1;
            }
        }
        return if negated { !matched } else { matched };
    }
    false
}

fn browse_requested(obj: &Map<String, Value>) -> Result<bool, EngineError> {
    match obj.get("browse") {
        None => Ok(false),
        Some(Value::Bool(v)) => Ok(*v),
        _ => Err(EngineError::new(
            "MALFORMED_INPUT",
            "browse must be boolean",
        )),
    }
}

#[cfg(test)]
#[path = "../../bench/timeline.rs"]
pub(crate) mod timeline;
