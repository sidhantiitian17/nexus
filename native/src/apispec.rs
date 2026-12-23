//! Website-to-API compiler: discover snapshot + recorded flow -> typed API
//! spec whose `replay` steps run through the existing parameterized replay.
//!
//! APISPEC-04 fail-closed guard (lane07 probe: 22/24 bypass cases compiled
//! under the old passthrough compiler). The compiler is now an allowlist
//! boundary, not a clone-and-rewrite pass:
//! - Unknown fields fail closed everywhere they can reach replay: top
//!   level, `discover`/snapshot, `observed`, param declarations, and a
//!   per-op step field allowlist. Runtime aliases (`selector`, `ref`,
//!   `attr`, `browse`, target objects) can therefore never smuggle an
//!   unverified target past compile; `target` must be a string ref/`#id`
//!   bound to the current page snapshot. `secretRef` on `fill` is allowed
//!   only as a literal vault id (mutually exclusive with `value`) and is
//!   declared in `spec.secrets`.
//! - One placeholder syntax: exact `{{name}}`. `${...}` (which the runtime
//!   substitutes but the old compiler never saw), spaced names, unclosed
//!   or stray braces are rejected in every replay-bound string. Snapshot
//!   evidence strings are not replay-bound and are not scanned, so a
//!   param mentioned only inside evidence counts as unused.
//! - Origin scope: every page declares its origin (`discover.url`, and
//!   `snapshot.url` per page transition); the spec emits `origins`.
//!   Spec/navigate URLs must have a literal http(s) scheme+authority in a
//!   declared origin — params may appear only in path/query/fragment, so
//!   scheme/host/userinfo/port can never be caller-chosen. Cloud metadata
//!   hosts (`169.254.169.254`, `metadata.google.internal`) are rejected.
//!   A navigate after target ops (or to another origin) makes the page
//!   UNKNOWN: target ops are rejected until a `discover`+snapshot
//!   re-anchors it, so verified targets can never misbind against a stale
//!   snapshot.
//! - Snapshot integrity: duplicate ref/id rejected (no silent overwrite
//!   of a disabled element), ids are CSS-escaped into selectors (an id
//!   like `result,body` becomes `#result\,body`, never a selector list),
//!   id-less elements are unbindable and targeting one fails closed,
//!   observed evidence requires recorded text (its fingerprint is the
//!   evidence) and keeps the APISPEC-03 verified-extract semantics.
//! - Extract mode is a literal `text|value|html`; `asserted` is set only
//!   by a later value assert (equals/contains/matches), not visible-only.
//!   Param type conflicts and declared-type downgrade of an inferred
//!   `secret` are rejected; a secret param may only be used as the exact
//!   fill value, never in a URL or other sink.
//!
//! `validate_params` re-checks a (possibly hand-edited) spec the same
//! way: declared origins required, step allowlist, placeholder syntax,
//! typed values, and every URL re-parsed after substitution with its
//! origin checked against the spec's declared origins.
//!
//! Honest limits: click/press can navigate (link, form submit) in ways
//! the compiler cannot see; the recorder contract is to insert a
//! `discover`+snapshot after any page transition (APISPEC-02). Evidence
//! is still caller-supplied attestation, not a recording-bound proof,
//! and replay itself does not yet require the spec (APISPEC-05).
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn err(msg: &str) -> String {
    msg.to_string()
}

fn sha256_hex(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// CSS.escape equivalent for an id, so `#<escaped>` always selects
/// exactly that id and can never become a descendant/class/list selector.
fn css_escape_id(id: &str) -> String {
    let mut out = String::new();
    for (i, c) in id.chars().enumerate() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", c as u32)),
            '0'..='9' if i == 0 => out.push_str(&format!("\\{:x} ", c as u32)),
            '0'..='9' if i == 1 && id.starts_with('-') => {
                out.push_str(&format!("\\{:x} ", c as u32))
            }
            '-' if i == 0 && id.len() == 1 => out.push_str("\\-"),
            c if (c as u32) >= 0x80 || c.is_ascii_alphanumeric() || c == '-' || c == '_' => {
                out.push(c)
            }
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    out
}

fn check_fields(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown field in {what}: {k}"));
        }
    }
    Ok(())
}

/// Scan one replay-bound string for placeholders. Exact `{{name}}` only;
/// `${...}`, spaced/invalid names, unclosed `{{` and stray `}}` reject.
fn scan_placeholders(s: &str, used: &mut Vec<String>) -> Result<(), String> {
    if s.contains("${") {
        return Err(format!(
            "${{...}} placeholder forbidden (runtime-only syntax): {s}"
        ));
    }
    let mut rest = s;
    loop {
        match (rest.find("{{"), rest.find("}}")) {
            (None, None) => return Ok(()),
            (None, Some(_)) => return Err(format!("stray }}}} in template: {s}")),
            (Some(i), Some(j)) if j < i => return Err(format!("stray }}}} in template: {s}")),
            (Some(i), _) => {
                let after = &rest[i + 2..];
                let j = after
                    .find("}}")
                    .ok_or_else(|| format!("unclosed param template: {s}"))?;
                let name = &after[..j];
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err(format!(
                        "invalid placeholder {{{{{name}}}}} (exact {{{{name}}}} only)"
                    ));
                }
                used.push(name.to_string());
                rest = &after[j + 2..];
            }
        }
    }
}

fn scan_value_placeholders(v: &Value, used: &mut Vec<String>) -> Result<(), String> {
    match v {
        Value::String(s) => scan_placeholders(s, used),
        Value::Array(a) => a.iter().try_for_each(|x| scan_value_placeholders(x, used)),
        Value::Object(o) => o
            .values()
            .try_for_each(|x| scan_value_placeholders(x, used)),
        _ => Ok(()),
    }
}

/// Origin (`scheme://host[:port]`) of a literal URL, or None unless it is
/// http(s) with a host and no userinfo. Proper parse, never prefix checks.
fn origin_of(url: &str) -> Option<String> {
    if url
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !matches!(parsed.scheme(), "http" | "https")
        || host.is_empty()
        || host == "169.254.169.254"
        || host == "metadata.google.internal"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

/// Validate a spec/navigate URL template: literal http(s) scheme and
/// authority (params only in path/query/fragment), no userinfo, and the
/// origin must be one of the declared page origins.
fn check_url_template(template: &str, origins: &[String], what: &str) -> Result<String, String> {
    let mut sink = Vec::new();
    scan_placeholders(template, &mut sink)?;
    let (scheme, rest) = template
        .split_once("://")
        .ok_or_else(|| format!("{what} url must be literal http(s)://...: {template}"))?;
    if !matches!(scheme, "http" | "https") {
        return Err(format!("{what} url scheme not allowed: {scheme}"));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains("{{") || authority.contains('@') {
        return Err(format!(
            "{what} url host must be literal, non-empty, without userinfo: {template}"
        ));
    }
    // Parse with placeholders neutralised; authority is already literal.
    let mut probe = String::new();
    let mut r = template;
    while let Some(i) = r.find("{{") {
        probe.push_str(&r[..i]);
        probe.push('x');
        let after = &r[i + 2..];
        let j = after.find("}}").expect("scanned above");
        r = &after[j + 2..];
    }
    probe.push_str(r);
    let origin = origin_of(&probe)
        .ok_or_else(|| format!("{what} url is not a valid http(s) url: {template}"))?;
    if !origins.contains(&origin) {
        return Err(format!(
            "{what} url origin {origin} not in declared origins {origins:?}"
        ));
    }
    Ok(origin)
}

const STEP_FIELDS: &[(&str, &[&str])] = &[
    ("navigate", &["id", "op", "url", "waitUntil", "timeoutMs"]),
    (
        "discover",
        &[
            "id",
            "op",
            "snapshot",
            "limit",
            "delta",
            "includeHidden",
            "timeoutMs",
        ],
    ),
    (
        "fill",
        &["id", "op", "target", "value", "secretRef", "timeoutMs"],
    ),
    ("click", &["id", "op", "target", "timeoutMs"]),
    ("press", &["id", "op", "target", "key", "timeoutMs"]),
    (
        "select",
        &["id", "op", "target", "value", "label", "timeoutMs"],
    ),
    ("upload", &["id", "op", "target", "file", "timeoutMs"]),
    ("drag", &["id", "op", "target", "to", "by", "timeoutMs"]),
    ("scroll", &["id", "op", "target", "to", "by", "timeoutMs"]),
    (
        "extract",
        &["id", "op", "target", "mode", "maxBytes", "timeoutMs"],
    ),
    (
        "wait",
        &[
            "id",
            "op",
            "target",
            "event",
            "text",
            "state",
            "quietMs",
            "timeoutMs",
        ],
    ),
    (
        "assert",
        &[
            "id",
            "op",
            "target",
            "equals",
            "contains",
            "matches",
            "visible",
            "mode",
            "timeoutMs",
        ],
    ),
];

fn step_fields(op: &str) -> Option<&'static [&'static str]> {
    STEP_FIELDS.iter().find(|(o, _)| *o == op).map(|(_, f)| *f)
}

fn int_in(v: &Value, lo: u64, hi: u64) -> bool {
    v.as_u64().is_some_and(|n| (lo..=hi).contains(&n))
}

/// Shape/type validation for one step, shared by compile and by
/// validate_params (hand-edited spec re-check). `snapshot` is compile-time
/// evidence and is only allowed when `allow_snapshot` (compile input).
fn check_step_shape(step: &Value, allow_snapshot: bool) -> Result<String, String> {
    let obj = step
        .as_object()
        .ok_or_else(|| err("step must be an object"))?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| err("step.op required"))?;
    let fields = step_fields(op).ok_or_else(|| format!("op not allowed in api flow: {op}"))?;
    check_fields(obj, fields, &format!("{op} step"))?;
    match obj.get("id") {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= 64 => {}
        _ => return Err(err("step.id must be a non-empty string (max 64 chars)")),
    }
    if let Some(t) = obj.get("timeoutMs") {
        if !int_in(t, 10, 60_000) {
            return Err(err("timeoutMs must be an integer 10..=60000"));
        }
    }
    if obj.contains_key("snapshot") && (op != "discover" || !allow_snapshot) {
        return Err(format!("snapshot only allowed on discover step, not {op}"));
    }
    let target_required = matches!(
        op,
        "fill" | "click" | "extract" | "assert" | "select" | "upload" | "drag"
    );
    match obj.get("target") {
        None if target_required => return Err(format!("{op}: target required")),
        Some(Value::String(s)) if !s.is_empty() && !s.contains("{{") && !s.contains("${") => {}
        Some(_) => {
            return Err(format!(
                "{op}: target must be a string ref/#id (no object/alias/param)"
            ))
        }
        None => {}
    }
    match op {
        "navigate" => {
            match obj.get("url") {
                Some(Value::String(s)) if !s.is_empty() && s.len() <= 2048 => {}
                _ => return Err(err("navigate: url must be a non-empty string")),
            }
            if let Some(w) = obj.get("waitUntil") {
                if !matches!(
                    w.as_str(),
                    Some("domcontentloaded" | "load" | "networkidle")
                ) {
                    return Err(err(
                        "navigate waitUntil must be literal domcontentloaded|load|networkidle",
                    ));
                }
            }
        }
        "discover" => {
            if let Some(l) = obj.get("limit") {
                if !int_in(l, 1, 250) {
                    return Err(err("discover limit must be an integer 1..=250"));
                }
            }
            for f in ["delta", "includeHidden"] {
                if let Some(v) = obj.get(f) {
                    if !v.is_boolean() {
                        return Err(format!("discover {f} must be a boolean"));
                    }
                }
            }
        }
        "fill" => {
            let has_value = obj.get("value").is_some_and(|v| !v.is_null());
            let has_secret = obj.get("secretRef").is_some_and(|v| !v.is_null());
            if has_value == has_secret {
                return Err(err("fill requires exactly one of value or secretRef"));
            }
            if has_secret {
                match obj.get("secretRef").and_then(Value::as_str) {
                    Some(r)
                        if !r.is_empty()
                            && r.len() <= 128
                            && r.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') => {}
                    _ => return Err(err("secretRef must be a literal vault id")),
                }
            } else if !obj.get("value").is_some_and(Value::is_string) {
                return Err(err("fill: value must be a string"));
            }
        }
        "select" | "upload" | "drag" | "scroll" => {
            if let Some((_, m)) = crate::engine::validate_replay_step(step) {
                return Err(m);
            }
            // What is chosen may be a parameter. Which file, and where a thing
            // goes, are part of the recorded flow.
            if op != "select" {
                for f in ["file", "to", "by"] {
                    let mut found = Vec::new();
                    if let Some(v) = obj.get(f) {
                        scan_value_placeholders(v, &mut found)?;
                    }
                    if !found.is_empty() {
                        return Err(format!("{op}: {f} must be literal (no param)"));
                    }
                }
            }
            if op == "drag" && obj.get("to").is_some_and(|t| !t.is_string()) {
                return Err(err("drag: to must be a string ref/#id"));
            }
        }
        "press" => match obj.get("key") {
            Some(Value::String(k))
                if !k.is_empty()
                    && k.len() <= 32
                    && !k.contains("{{")
                    && !k.contains("${")
                    && (k == " " || !k.chars().any(|c| c.is_whitespace() || c.is_control())) => {}
            _ => return Err(err("press: key must be a literal key name (no param)")),
        },
        "extract" => {
            if let Some(m) = obj.get("mode") {
                if !matches!(m.as_str(), Some("text" | "value" | "html")) {
                    return Err(err("extract mode must be literal text|value|html"));
                }
            }
            if let Some(m) = obj.get("maxBytes") {
                if !int_in(m, 16, 65_536) {
                    return Err(err("extract maxBytes must be an integer 16..=65536"));
                }
            }
        }
        "wait" => {
            let event = match obj.get("event") {
                None => "selector",
                Some(v) => v
                    .as_str()
                    .filter(|e| {
                        matches!(
                            *e,
                            "selector"
                                | "text"
                                | "load"
                                | "domcontentloaded"
                                | "networkidle"
                                | "dom_change"
                                | "settled"
                        )
                    })
                    .ok_or_else(|| err("wait event not allowed"))?,
            };
            if event == "selector" && !obj.contains_key("target") {
                return Err(err("wait event \"selector\" requires a target"));
            }
            if event == "text"
                && !obj
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.is_empty())
            {
                return Err(err("wait event \"text\" requires non-empty text"));
            }
            if let Some(t) = obj.get("text") {
                if !t.is_string() {
                    return Err(err("wait text must be a string"));
                }
            }
            if let Some(s) = obj.get("state") {
                if !matches!(
                    s.as_str(),
                    Some("visible" | "hidden" | "attached" | "detached")
                ) {
                    return Err(err("wait state must be visible|hidden|attached|detached"));
                }
            }
            if let Some(q) = obj.get("quietMs") {
                if !int_in(q, 10, 5000) {
                    return Err(err("wait quietMs must be an integer 10..=5000"));
                }
            }
        }
        "assert" => {
            let has_value = ["equals", "contains", "matches"]
                .iter()
                .any(|f| obj.get(*f).is_some_and(|v| !v.is_null()));
            let has_visible = obj.get("visible").is_some();
            if !has_value && !has_visible {
                return Err(err(
                    "assert requires at least one of equals, contains, matches, or visible",
                ));
            }
            for f in ["equals", "contains", "matches"] {
                if let Some(v) = obj.get(f) {
                    if !(v.is_string() || v.is_number() || v.is_boolean()) {
                        return Err(format!("assert {f} must be a string/number/boolean"));
                    }
                }
            }
            if let Some(v) = obj.get("visible") {
                if !v.is_boolean() {
                    return Err(err("assert visible must be a boolean"));
                }
            }
            if let Some(m) = obj.get("mode") {
                if !matches!(m.as_str(), Some("text" | "value" | "html")) {
                    return Err(err("assert mode must be literal text|value|html"));
                }
            }
        }
        _ => {}
    }
    Ok(op.to_string())
}

struct PageMaps {
    ref_to_sel: BTreeMap<String, String>,
    by_sel: BTreeMap<String, Value>,
    observed: BTreeMap<String, Value>,
    /// raw `#<id>` -> escaped selector, for ids needing CSS escapes.
    raw_to_sel: BTreeMap<String, String>,
    /// refs whose element has no id: present but unbindable.
    unbindable_refs: Vec<String>,
    origin: String,
}

/// Parse one page (`discover` or a snapshot): declared origin, element
/// maps with duplicate ref/id rejected, observed evidence validated.
fn parse_page(page: &Value, what: &str) -> Result<PageMaps, String> {
    let obj = page
        .as_object()
        .ok_or_else(|| format!("{what} must be an object"))?;
    check_fields(obj, &["url", "elements", "observed"], what)?;
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what}.url required (declared page origin)"))?;
    let origin = origin_of(url)
        .ok_or_else(|| format!("{what}.url must be literal http(s) with host, no userinfo"))?;
    let elements = obj
        .get("elements")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{what}.elements array required"))?;
    if elements.len() > 2000 {
        return Err(format!("{what}.elements too many (max 2000)"));
    }
    let mut ref_to_sel: BTreeMap<String, String> = BTreeMap::new();
    let mut by_sel: BTreeMap<String, Value> = BTreeMap::new();
    let mut raw_to_sel: BTreeMap<String, String> = BTreeMap::new();
    let mut seen_refs: Vec<String> = Vec::new();
    let mut unbindable_refs: Vec<String> = Vec::new();
    for el in elements {
        let el_obj = el
            .as_object()
            .ok_or_else(|| format!("{what} element must be an object"))?;
        let r = match el_obj.get("ref") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.is_empty() && s.len() <= 64 => Some(s.clone()),
            Some(_) => return Err(format!("{what} element ref must be a non-empty string")),
        };
        if let Some(r) = &r {
            if seen_refs.contains(r) {
                return Err(format!("{what}: duplicate ref {r}"));
            }
            seen_refs.push(r.clone());
        }
        if let Some(d) = el_obj.get("disabled") {
            if !d.is_boolean() && !d.is_null() {
                return Err(format!("{what} element disabled must be a boolean"));
            }
        }
        if let Some(t) = el_obj.get("type") {
            if !t.is_string() && !t.is_null() {
                return Err(format!("{what} element type must be a string or null"));
            }
        }
        let id = match el_obj.get("id") {
            None | Some(Value::Null) => None,
            Some(Value::String(s))
                if !s.is_empty() && s.len() <= 256 && !s.chars().any(|c| c.is_control()) =>
            {
                Some(s.clone())
            }
            Some(_) => return Err(format!("{what} element id invalid")),
        };
        match id {
            None => {
                if let Some(r) = r {
                    unbindable_refs.push(r);
                }
            }
            Some(id) => {
                let sel = format!("#{}", css_escape_id(&id));
                if by_sel.insert(sel.clone(), el.clone()).is_some() {
                    return Err(format!("{what}: duplicate id #{id}"));
                }
                raw_to_sel.insert(format!("#{id}"), sel.clone());
                if let Some(r) = r {
                    ref_to_sel.insert(r, sel);
                }
            }
        }
    }
    let observed = parse_observed(obj.get("observed"), &by_sel, &mut raw_to_sel, what)?;
    if elements.is_empty() && observed.is_empty() {
        return Err(format!(
            "{what}: empty page (no elements, no observed evidence) cannot anchor verification"
        ));
    }
    Ok(PageMaps {
        ref_to_sel,
        by_sel,
        observed,
        raw_to_sel,
        unbindable_refs,
        origin,
    })
}

/// Observed evidence (APISPEC-03, hardened): unknown fields, duplicate
/// ids, ids duplicating a discover element, and entries without recorded
/// text (no fingerprint = no evidence) are all rejected.
fn parse_observed(
    observed: Option<&Value>,
    by_sel: &BTreeMap<String, Value>,
    raw_to_sel: &mut BTreeMap<String, String>,
    what: &str,
) -> Result<BTreeMap<String, Value>, String> {
    let mut map: BTreeMap<String, Value> = BTreeMap::new();
    let Some(observed) = observed else {
        return Ok(map);
    };
    let entries = observed
        .as_array()
        .ok_or_else(|| err("observed must be an array"))?;
    if entries.len() > 2000 {
        return Err(err("observed too many (max 2000)"));
    }
    for entry in entries {
        let obj = entry
            .as_object()
            .ok_or_else(|| err("observed entry must be an object"))?;
        check_fields(obj, &["id", "tag", "text"], "observed entry")?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(|c| c.is_control()))
            .ok_or_else(|| err("observed id invalid"))?;
        if let Some(tag) = obj.get("tag") {
            if !tag.is_string() {
                return Err(err("observed tag must be a string"));
            }
        }
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                format!("observed #{id} without recorded text (no fingerprint evidence)")
            })?;
        if text.chars().count() > 4096 {
            return Err(err("observed text too long (max 4096 chars)"));
        }
        let sel = format!("#{}", css_escape_id(id));
        if by_sel.contains_key(&sel) {
            return Err(format!("observed id duplicates discover element: #{id}"));
        }
        if map.insert(sel.clone(), entry.clone()).is_some() {
            return Err(format!("duplicate observed id: #{id}"));
        }
        raw_to_sel.insert(format!("#{id}"), sel);
    }
    let _ = what;
    Ok(map)
}

fn type_of(el: &Value) -> &'static str {
    match el.get("type").and_then(Value::as_str).unwrap_or("") {
        "number" | "range" => "number",
        "email" => "email",
        "checkbox" | "radio" => "boolean",
        "date" => "date",
        "password" => "secret",
        _ => "string",
    }
}

const PARAM_TYPES: &[&str] = &["string", "number", "email", "boolean", "date", "secret"];

/// Input: {name, url, discover:{url, elements:[{ref,id,tag,type,disabled}],
///         observed?:[{id,tag,text}]}, flow:[replay steps],
///         params?: {name:{type?,required?,description?}},
///         allowUnverifiedExtract?: bool}
/// Output spec: {version:2,name,url,origins,pages,params,returns,
///               unverifiedExtracts,unverifiedReads,replay}
pub fn compile(input: &Value) -> Result<Value, String> {
    let input_obj = input
        .as_object()
        .ok_or_else(|| err("input must be an object"))?;
    check_fields(
        input_obj,
        &[
            "name",
            "url",
            "discover",
            "flow",
            "params",
            "allowUnverifiedExtract",
        ],
        "input",
    )?;
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .ok_or_else(|| err("name must be 1-64 chars [A-Za-z0-9_-]"))?;
    let url = input
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 2048)
        .ok_or_else(|| err("url must be a non-empty string"))?;
    let flow = input
        .get("flow")
        .and_then(Value::as_array)
        .filter(|f| !f.is_empty() && f.len() <= 128)
        .ok_or_else(|| err("flow must be 1-128 steps"))?;
    let allow_unverified = match input.get("allowUnverifiedExtract") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(err("allowUnverifiedExtract must be a boolean")),
    };

    // Declared params: strict shape, unknown fields/types fail closed.
    let declared = match input.get("params") {
        None => Map::new(),
        Some(Value::Object(o)) => o.clone(),
        Some(_) => return Err(err("params must be an object")),
    };
    for (pname, decl) in &declared {
        if pname.is_empty()
            || !pname
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(format!("invalid declared param name: {pname}"));
        }
        let d = decl
            .as_object()
            .ok_or_else(|| format!("param {pname} declaration must be an object"))?;
        check_fields(d, &["type", "required", "description"], "param declaration")?;
        if let Some(t) = d.get("type") {
            if !t.as_str().is_some_and(|t| PARAM_TYPES.contains(&t)) {
                return Err(format!("invalid type for param {pname}"));
            }
        }
        if let Some(r) = d.get("required") {
            if !r.is_boolean() {
                return Err(format!("param {pname} required must be a boolean"));
            }
        }
        if let Some(desc) = d.get("description") {
            if !desc.is_string() && !desc.is_null() {
                return Err(format!("param {pname} description must be a string"));
            }
        }
    }

    let discover = input
        .get("discover")
        .ok_or_else(|| err("discover required"))?;
    let mut page_maps = parse_page(discover, "discover")?;
    let page0_origin = page_maps.origin.clone();

    // Declared origins: page 0 plus every snapshot page, pre-scanned so a
    // navigate to a later-declared origin is allowed only when that page's
    // snapshot evidence is part of the recording.
    let mut origins: Vec<String> = vec![page0_origin.clone()];
    for step in flow {
        if let Some(snap) = step.get("snapshot") {
            if step.get("op").and_then(Value::as_str) != Some("discover") {
                return Err(err("snapshot only allowed on discover step"));
            }
            let snap_obj = snap
                .as_object()
                .ok_or_else(|| err("discover snapshot must be an object"))?;
            check_fields(snap_obj, &["url", "elements", "observed"], "snapshot")?;
            let snap_url = snap_obj
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| err("snapshot.url required (declared page origin)"))?;
            let o = origin_of(snap_url).ok_or_else(|| {
                err("snapshot.url must be literal http(s) with host, no userinfo")
            })?;
            if !origins.contains(&o) {
                origins.push(o);
            }
        }
    }

    // Spec url: literal origin, and it must be the recorded page-0 origin.
    let spec_origin = check_url_template(url, &origins, "spec")?;
    if spec_origin != page0_origin {
        return Err(format!(
            "spec url origin {spec_origin} != discover page origin {page0_origin}"
        ));
    }

    // Placeholder scan over replay-bound strings only (snapshot evidence
    // excluded), tracking sink context for secret-param rules.
    let mut used: Vec<String> = Vec::new();
    let mut url_params: Vec<String> = Vec::new();
    let mut other_params: Vec<String> = Vec::new();
    scan_placeholders(url, &mut url_params)?;
    used.extend(url_params.iter().cloned());
    for step in flow {
        let op = check_step_shape(step, true)?;
        let obj = step.as_object().expect("checked");
        for (k, v) in obj {
            if k == "snapshot" {
                continue;
            }
            let mut found = Vec::new();
            scan_value_placeholders(v, &mut found)?;
            for p in &found {
                let exact_fill = op == "fill"
                    && k == "value"
                    && v.as_str() == Some(format!("{{{{{p}}}}}").as_str());
                if op == "navigate" && k == "url" {
                    url_params.push(p.clone());
                } else if !exact_fill {
                    other_params.push(p.clone());
                }
            }
            used.extend(found);
        }
    }

    let mut inferred: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut steps: Vec<Value> = Vec::new();
    let mut returns: Vec<Value> = Vec::new();
    let mut secrets: Vec<String> = Vec::new();
    let mut page: usize = 0;
    let mut unverified_extracts: usize = 0;
    let mut unverified_reads: usize = 0;
    let mut known_page = true;
    let mut seen_target_op = false;
    let mut seen_step_ids: Vec<String> = Vec::new();

    for step in flow {
        let op = step["op"].as_str().expect("checked").to_string();
        let step_id = step["id"].as_str().expect("checked").to_string();
        if seen_step_ids.contains(&step_id) {
            return Err(format!("duplicate step id: {step_id}"));
        }
        seen_step_ids.push(step_id);
        let mut s = step.clone();
        if op == "discover" {
            if let Some(snap) = s.get("snapshot").cloned() {
                page_maps = parse_page(&snap, "snapshot")?;
                page += 1;
                known_page = true;
                seen_target_op = false;
                if let Some(o) = s.as_object_mut() {
                    o.remove("snapshot");
                }
            }
            // Snapshot-less discover only observes the current page; it
            // neither navigates nor re-anchors verification.
            steps.push(s);
            continue;
        }
        if op == "navigate" {
            let nav_url = s["url"].as_str().expect("checked");
            let nav_origin = check_url_template(nav_url, &origins, "navigate")?;
            // First navigate to the recorded page-0 origin keeps the
            // anchor (that snapshot is its evidence). Any other navigate
            // lands on an unknown page until a snapshot re-anchors it.
            if seen_target_op || nav_origin != page0_origin || page != 0 {
                known_page = false;
            }
            steps.push(s);
            continue;
        }

        // Target ops (fill/click/press/extract/wait/assert).
        seen_target_op = true;
        let Some(target) = s.get("target").and_then(Value::as_str).map(str::to_string) else {
            // press/wait without target: key/event already literal-checked.
            if !known_page {
                return Err(format!(
                    "{op} without target on unknown page (navigate without snapshot re-anchor)"
                ));
            }
            steps.push(s);
            continue;
        };
        if !known_page {
            return Err(format!(
                "{op} {target}: page unknown after navigate without snapshot \
                 (stale-snapshot misbind)"
            ));
        }
        if page_maps.unbindable_refs.contains(&target) {
            return Err(format!(
                "{op}: target {target} has no id in discover snapshot (unbindable)"
            ));
        }
        let sel = if let Some(mapped) = page_maps.ref_to_sel.get(&target) {
            mapped.clone()
        } else if page_maps.by_sel.contains_key(&target) || page_maps.observed.contains_key(&target)
        {
            target.clone()
        } else if let Some(mapped) = page_maps.raw_to_sel.get(&target) {
            mapped.clone()
        } else if matches!(op.as_str(), "extract" | "wait" | "assert")
            && target.strip_prefix('#').is_some_and(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
        {
            // Read-only op on a plain #id with no evidence: reaches the
            // unverified check below (reject, or counted opt-in). Any
            // selector syntax beyond a plain id already rejected above.
            target.clone()
        } else {
            return Err(format!(
                "target not in discover snapshot (page {page}): {target}"
            ));
        };
        let in_discover = page_maps.by_sel.contains_key(&sel);
        let in_observed = page_maps.observed.contains_key(&sel);
        if matches!(
            op.as_str(),
            "fill" | "click" | "press" | "select" | "upload" | "drag" | "scroll"
        ) && !in_discover
            // What is dragged or scrolled is often no control.
            && !(in_observed && matches!(op.as_str(), "drag" | "scroll"))
        {
            return Err(format!("{op}: target {target} not in page {page} discover"));
        }
        if in_discover
            && page_maps.by_sel[&sel]
                .get("disabled")
                .and_then(Value::as_bool)
                == Some(true)
            && matches!(op.as_str(), "fill" | "click" | "select" | "upload" | "drag")
        {
            return Err(format!("target disabled in discover snapshot: {sel}"));
        }
        if op == "fill" {
            if let Some(secret_ref) = s.get("secretRef").and_then(Value::as_str) {
                if !secrets.iter().any(|x| x == secret_ref) {
                    secrets.push(secret_ref.to_string());
                }
            } else {
                let v = s["value"].as_str().expect("checked").to_string();
                let el_type = type_of(&page_maps.by_sel[&sel]);
                if el_type == "secret" && !(v.starts_with("{{") && v.ends_with("}}")) {
                    return Err(format!(
                        "fill: password target {sel} takes exactly one {{{{param}}}} value"
                    ));
                }
                if v.starts_with("{{") && v.ends_with("}}") && v.matches("{{").count() == 1 {
                    let p = &v[2..v.len() - 2];
                    if let Some(prev) = inferred.get(p) {
                        if *prev != el_type {
                            return Err(format!("param {p}: type conflict {prev} vs {el_type}"));
                        }
                    } else {
                        inferred.insert(p.to_string(), el_type);
                    }
                }
            }
        }
        if op == "extract" {
            let (verified, evidence) = if in_discover {
                (true, "discover")
            } else if in_observed {
                (true, "observed")
            } else if allow_unverified {
                unverified_extracts += 1;
                (false, "none")
            } else {
                return Err(format!(
                    "extract target not verified: {sel} \
                     (add observed evidence or set allowUnverifiedExtract)"
                ));
            };
            let mut ret = json!({"target": sel, "verified": verified,
                "evidence": evidence, "asserted": false,
                "page": page,
                "mode": s.get("mode").cloned().unwrap_or(json!("text"))});
            if let Some(text) = page_maps
                .observed
                .get(&sel)
                .and_then(|e| e.get("text"))
                .and_then(Value::as_str)
            {
                ret["observedTextSha256"] = json!(sha256_hex(text));
                ret["observedTextLen"] = json!(text.chars().count());
            }
            returns.push(ret);
        }
        if matches!(op.as_str(), "wait" | "assert") && !in_discover && !in_observed {
            if allow_unverified {
                unverified_reads += 1;
            } else {
                return Err(format!(
                    "{op}: target {sel} unverified on page {page} \
                     (add observed evidence or set allowUnverifiedExtract)"
                ));
            }
        }
        if op == "assert"
            && ["equals", "contains", "matches"]
                .iter()
                .any(|f| s.get(*f).is_some_and(|v| !v.is_null()))
        {
            for ret in returns.iter_mut() {
                if ret["page"].as_u64() == Some(page as u64)
                    && ret["target"].as_str() == Some(sel.as_str())
                {
                    ret["asserted"] = json!(true);
                }
            }
        }
        if let Some(to) = s.get("to").and_then(Value::as_str).filter(|_| op == "drag") {
            let known = page_maps
                .ref_to_sel
                .get(to)
                .or_else(|| page_maps.raw_to_sel.get(to))
                .cloned()
                .or_else(|| {
                    let known = page_maps.by_sel.contains_key(to);
                    (known || page_maps.observed.contains_key(to)).then(|| to.to_string())
                })
                .ok_or_else(|| format!("drag: to {to} not in page {page} discover"))?;
            s["to"] = json!(known);
        }
        s["target"] = json!(sel);
        steps.push(s);
    }

    // Params: declared override allowed except secret downgrade; secret
    // params may only flow into an exact fill value.
    let mut params: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for p in &used {
        if seen.contains(p) {
            continue;
        }
        seen.push(p.clone());
        let d = declared.get(p);
        let declared_ty = d.and_then(|x| x.get("type")).and_then(Value::as_str);
        let inferred_ty = inferred.get(p).copied();
        if inferred_ty == Some("secret") && declared_ty.is_some_and(|t| t != "secret") {
            return Err(format!(
                "param {p}: declared type {} downgrades inferred secret",
                declared_ty.expect("checked")
            ));
        }
        let ty = declared_ty.or(inferred_ty).unwrap_or("string");
        if ty == "secret" && (url_params.contains(p) || other_params.contains(p)) {
            return Err(format!(
                "secret param {p} may only be used as an exact fill value"
            ));
        }
        if inferred.get(p) == Some(&"secret") && ty != "secret" {
            return Err(format!(
                "param {p} fills a secret field; type cannot downgrade"
            ));
        }
        params.push(json!({"name": p, "type": ty,
            "required": d.and_then(|x| x.get("required")).and_then(Value::as_bool).unwrap_or(true),
            "description": d.and_then(|x| x.get("description")).cloned().unwrap_or(Value::Null)}));
    }
    for k in declared.keys() {
        if !seen.contains(k) {
            return Err(format!("declared param never used: {k}"));
        }
    }
    Ok(json!({"version":2,"name":name,"url":url,"origins":origins,
              "pages":page + 1,"params":params,
              "returns":returns,"unverifiedExtracts":unverified_extracts,
              "unverifiedReads":unverified_reads,
              "secrets":secrets,
              "replay":steps}))
}

pub fn replay_jsonl(spec: &Value) -> Result<String, String> {
    let steps = spec
        .get("replay")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.replay array required"))?;
    let mut out = String::new();
    for s in steps {
        out.push_str(&serde_json::to_string(s).map_err(|e| e.to_string())?);
        out.push('\n');
    }
    Ok(out)
}

fn resolve_template(template: &str, obj: &Map<String, Value>) -> Result<String, String> {
    let mut sink = Vec::new();
    scan_placeholders(template, &mut sink)?;
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let j = after.find("}}").expect("scanned above");
        let name = &after[..j];
        match obj.get(name) {
            Some(Value::String(s)) => out.push_str(s),
            Some(Value::Number(n)) => out.push_str(&n.to_string()),
            Some(Value::Bool(b)) => out.push_str(&b.to_string()),
            _ => return Err(format!("url param not resolvable: {name}")),
        }
        rest = &after[j + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn check_resolved_url(
    template: &str,
    obj: &Map<String, Value>,
    origins: &[String],
) -> Result<(), String> {
    // Template itself must already be origin-bound; substitution can then
    // only change path/query/fragment, and the resolved origin is
    // re-parsed and re-checked anyway.
    check_url_template(template, origins, "resolved")?;
    let resolved = resolve_template(template, obj)?;
    let origin = origin_of(&resolved)
        .ok_or_else(|| err("resolved url must be http(s) with host, no userinfo"))?;
    if !origins.contains(&origin) {
        return Err(format!(
            "resolved url origin {origin} outside declared origins {origins:?}"
        ));
    }
    Ok(())
}

fn valid_email(s: &str) -> bool {
    let mut parts = s.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty()
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.split('.').all(|label| !label.is_empty())
}

fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        s[0..4].parse::<u32>(),
        s[5..7].parse::<u32>(),
        s[8..10].parse::<u32>(),
    ) else {
        return false;
    };
    if !(1..=12).contains(&m) || d == 0 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    d <= days[(m - 1) as usize]
}

/// Validate caller params against a spec before replay (fail-closed).
/// The spec itself is re-checked (declared origins, step allowlist,
/// placeholder syntax) so a hand-edited spec cannot widen what compile
/// allowed; undeclared extras are rejected and every URL is re-parsed
/// after substitution with its origin checked against `spec.origins`.
pub fn validate_params(spec: &Value, params: &Value) -> Result<(), String> {
    let obj = params
        .as_object()
        .ok_or_else(|| err("params must be object"))?;
    let origins: Vec<String> = spec
        .get("origins")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| err("spec.origins required (recompile with APISPEC-04)"))?
        .iter()
        .map(|o| {
            let s = o
                .as_str()
                .ok_or_else(|| err("spec.origins must be strings"))?;
            // An origin entry must be exactly an origin, not a URL.
            if origin_of(s).as_deref() != Some(s) {
                return Err(format!("spec origin invalid: {s}"));
            }
            Ok(s.to_string())
        })
        .collect::<Result<_, String>>()?;

    let spec_params = spec
        .get("params")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.params array required"))?;
    let mut declared: Vec<String> = Vec::new();
    for p in spec_params {
        let p_obj = p
            .as_object()
            .ok_or_else(|| err("spec param must be an object"))?;
        check_fields(
            p_obj,
            &["name", "type", "required", "description"],
            "spec param",
        )?;
        let pname = p["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .ok_or_else(|| err("spec param name invalid"))?;
        if declared.contains(&pname.to_string()) {
            return Err(format!("duplicate spec param: {pname}"));
        }
        if !p["type"].as_str().is_some_and(|t| PARAM_TYPES.contains(&t)) {
            return Err(format!("spec param {pname} type invalid"));
        }
        if !p["required"].is_boolean() {
            return Err(format!("spec param {pname} required must be a boolean"));
        }
        declared.push(pname.to_string());
    }
    for k in obj.keys() {
        if !declared.contains(k) {
            return Err(format!("undeclared param: {k}"));
        }
    }
    for p in spec_params {
        let pname = p["name"].as_str().expect("checked");
        match obj.get(pname) {
            None if p["required"].as_bool() == Some(true) => {
                return Err(format!("missing required param: {pname}"))
            }
            None => {}
            Some(v) => {
                let ty = p["type"].as_str().expect("checked");
                let ok = match ty {
                    "number" => {
                        v.is_number()
                            || v.as_str().is_some_and(|s| {
                                !s.is_empty() && s.parse::<f64>().is_ok_and(|n| n.is_finite())
                            })
                    }
                    "boolean" => v.is_boolean(),
                    "email" => v.as_str().is_some_and(valid_email),
                    "date" => v.as_str().is_some_and(valid_date),
                    _ => v.is_string(),
                };
                if !ok {
                    return Err(format!("param {pname} fails type {ty}"));
                }
            }
        }
    }

    // Re-check spec url + replay steps exactly as compile would shape
    // them; placeholders must reference declared params only.
    let spec_url = spec
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| err("spec.url required"))?;
    check_resolved_url(spec_url, obj, &origins)?;
    let steps = spec
        .get("replay")
        .and_then(Value::as_array)
        .ok_or_else(|| err("spec.replay array required"))?;
    let mut seen_ids: Vec<String> = Vec::new();
    for step in steps {
        let op = check_step_shape(step, false)?;
        let sid = step["id"].as_str().expect("checked").to_string();
        if seen_ids.contains(&sid) {
            return Err(format!("duplicate step id in spec: {sid}"));
        }
        seen_ids.push(sid);
        let mut found = Vec::new();
        scan_value_placeholders(step, &mut found)?;
        for p in &found {
            if !declared.contains(p) {
                return Err(format!("spec replay uses undeclared param: {p}"));
            }
        }
        if op == "navigate" {
            check_resolved_url(step["url"].as_str().expect("checked"), obj, &origins)?;
        }
    }
    let mut url_found = Vec::new();
    scan_placeholders(spec_url, &mut url_found)?;
    for p in &url_found {
        if !declared.contains(p) {
            return Err(format!("spec url uses undeclared param: {p}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Value {
        json!({
        "name":"search","url":"https://example.com/search",
        "discover":{"url":"https://example.com/search","elements":[
            {"ref":"e1","id":"query-input","tag":"input","type":"text","label":"Query","disabled":false},
            {"ref":"e2","id":"age","tag":"input","type":"number","label":"Age","disabled":false},
            {"ref":"e3","id":"submit-btn","tag":"button","type":null,"label":"Go","disabled":false},
            {"ref":"e4","id":"result-value","tag":"div","type":null,"label":"","disabled":false}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://example.com/search?q={{query}}"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"fill","target":"#age","value":"{{age}}"},
            {"id":"r4","op":"click","target":"e3"},
            {"id":"r5","op":"extract","target":"#result-value","mode":"text"}]})
    }
    #[test]
    fn compiles_typed_spec_and_rewrites_refs() {
        let s = compile(&input()).unwrap();
        assert_eq!(s["version"], 2);
        assert_eq!(s["origins"], json!(["https://example.com"]));
        assert_eq!(
            s["params"][0],
            json!({"name":"query","type":"string","required":true,"description":null})
        );
        assert_eq!(s["params"][1]["type"], "number");
        assert_eq!(s["replay"][1]["target"], "#query-input");
        assert_eq!(s["returns"][0]["target"], "#result-value");
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(replay_jsonl(&s).unwrap().lines().count(), 5);
    }
    #[test]
    fn rejects_unknown_target_and_unused_param() {
        let mut i = input();
        i["flow"][1]["target"] = json!("#nope");
        assert!(compile(&i).is_err());
        let mut i = input();
        i["params"] = json!({"ghost":{"type":"string"}});
        assert!(compile(&i).is_err());
    }
    fn multi_page_input() -> Value {
        json!({
        "name":"checkout","url":"https://shop.example/",
        "discover":{"url":"https://shop.example/","elements":[
            {"ref":"e1","id":"query","tag":"input","type":"text","disabled":false},
            {"ref":"e2","id":"go","tag":"button","type":null,"disabled":false}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://shop.example/search?q={{query}}"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"click","target":"e2"},
            {"id":"r4","op":"discover","snapshot":{"url":"https://pay.example/confirm","elements":[
                {"ref":"e1","id":"confirm-code","tag":"input","type":"number","disabled":false},
                {"ref":"e2","id":"confirm-btn","tag":"button","type":null,"disabled":false},
                {"ref":"e3","id":"final-result","tag":"div","type":null,"disabled":false}]}},
            {"id":"r5","op":"fill","target":"e1","value":"{{code}}"},
            {"id":"r6","op":"click","target":"e2"},
            {"id":"r7","op":"extract","target":"#final-result","mode":"text"}]})
    }
    #[test]
    fn multi_page_flow_scopes_targets_per_page() {
        let s = compile(&multi_page_input()).unwrap();
        assert_eq!(s["pages"], 2);
        assert_eq!(
            s["origins"],
            json!(["https://shop.example", "https://pay.example"])
        );
        assert_eq!(s["replay"][1]["target"], "#query");
        assert_eq!(s["replay"][4]["target"], "#confirm-code");
        assert_eq!(s["replay"][5]["target"], "#confirm-btn");
        assert!(s["replay"][3].get("snapshot").is_none());
        let code = s["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "code")
            .unwrap();
        assert_eq!(code["type"], "number");
        assert_eq!(s["returns"][0]["target"], "#final-result");
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(s["returns"][0]["page"], 1);
    }
    #[test]
    fn stale_page_target_and_bad_snapshot_rejected() {
        let mut i = multi_page_input();
        i["flow"][4]["target"] = json!("#query");
        assert!(compile(&i).is_err());
        let mut i = multi_page_input();
        i["flow"][3]["snapshot"] = json!({});
        assert!(compile(&i).is_err());
        let mut i = multi_page_input();
        i["flow"][1]["snapshot"] = json!({"url":"https://shop.example/","elements":[]});
        assert!(compile(&i).is_err());
    }
    #[test]
    fn parameterized_scheme_host_and_whole_url_rejected_at_compile() {
        // APISPEC-04: scheme/host are never caller-chosen, so the old
        // validate-time scheme smuggle cannot even be expressed.
        for bad_url in [
            "{{scheme}}://example.com/",
            "https://{{host}}/",
            "{{url}}",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "https://example.com@evil.example/",
            "https:///path",
            "https://evil.example/",
        ] {
            let mut i = input();
            i["url"] = json!(bad_url);
            i["flow"][0]["url"] = json!(bad_url);
            assert!(compile(&i).is_err(), "url {bad_url} must be rejected");
        }
    }
    #[test]
    fn validate_params_revalidates_resolved_url_scheme_and_rejects_extras() {
        // Antigravity swarm client finding (2026-12-19): a parameterized
        // scheme must not smuggle javascript:/data:/file: past the
        // http(s) check that a literal URL would fail.
        // APISPEC-04 strengthens this to compile-time refusal for
        // parameterized scheme/whole-url and validate-time re-check.
        let mut i = input();
        i["url"] = json!("{{scheme}}://example.com");
        i["flow"][0]["url"] = json!("{{scheme}}://example.com");
        assert!(
            compile(&i).is_err(),
            "parameterized scheme must be rejected at compile time"
        );
        let s = compile(&input()).unwrap();
        for bad in [
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "JaVaScRiPt:alert(1)",
            " javascript:alert(1)",
        ] {
            let mut t = s.clone();
            t["replay"][0]["url"] = json!(bad);
            assert!(
                validate_params(&t, &json!({"query":"a","age":42})).is_err(),
                "url {bad:?} must be rejected"
            );
        }
        assert!(validate_params(&s, &json!({"query":"a","age":42})).is_ok());
        // Undeclared extra params fail closed instead of being ignored.
        assert!(validate_params(&s, &json!({"query":"a","age":42,"foo":"bar"})).is_err());
    }
    #[test]
    fn validate_params_typed() {
        let s = compile(&input()).unwrap();
        assert!(validate_params(&s, &json!({"query":"a","age":42})).is_ok());
        assert!(validate_params(&s, &json!({"query":"a","age":"old"})).is_err());
        assert!(validate_params(&s, &json!({"age":42})).is_err());
    }
    #[test]
    fn validate_params_typed_and_origin_bound() {
        let s = compile(&input()).unwrap();
        assert!(validate_params(&s, &json!({"query":"a","age":42})).is_ok());
        assert!(validate_params(&s, &json!({"query":"a","age":"old"})).is_err());
        assert!(validate_params(&s, &json!({"age":42})).is_err());
        // Undeclared extra params fail closed instead of being ignored.
        assert!(validate_params(&s, &json!({"query":"a","age":42,"foo":"bar"})).is_err());
        // Query param cannot move the origin, even with ../ or @ tricks.
        assert!(validate_params(&s, &json!({"query":"@evil.example/","age":42})).is_ok());
        // Hand-edited spec: navigate widened to another origin/scheme.
        for bad in [
            "javascript:alert(1)",
            "https://evil.example/",
            "https://example.com@evil.example/",
            "https:///path",
            "http://169.254.169.254/latest/meta-data/",
        ] {
            let mut t = s.clone();
            t["replay"][0]["url"] = json!(bad);
            assert!(
                validate_params(&t, &json!({"query":"a","age":42})).is_err(),
                "hand-edited navigate {bad} must be rejected"
            );
        }
        // Old spec without declared origins must be recompiled.
        let mut t = s.clone();
        t.as_object_mut().unwrap().remove("origins");
        assert!(validate_params(&t, &json!({"query":"a","age":42})).is_err());
    }
    fn observed_input() -> Value {
        json!({
        "name":"search","url":"https://example.com/",
        "discover":{"url":"https://example.com/","elements":[
            {"ref":"e1","id":"query-input","tag":"input","type":"text","disabled":false},
            {"ref":"e3","id":"submit-btn","tag":"button","type":null,"disabled":false}],
            "observed":[{"id":"result-value","tag":"div","text":"RESULT:alpha-42"}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"click","target":"e3"},
            {"id":"r4","op":"extract","target":"#result-value","mode":"text"}]})
    }
    #[test]
    fn extract_verified_by_observed_evidence() {
        let s = compile(&observed_input()).unwrap();
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(s["returns"][0]["evidence"], "observed");
        assert_eq!(s["returns"][0]["observedTextLen"], 15);
        assert_eq!(
            s["returns"][0]["observedTextSha256"],
            "532e86ac8b77f3c4739fbacdb19962929fcae282dd0f3af45e703c7125f16413"
        );
        assert_eq!(s["unverifiedExtracts"], 0);
        // Page text itself is never embedded in the spec.
        assert!(!s.to_string().contains("RESULT:alpha-42"));
    }
    #[test]
    fn unverified_extract_rejected_without_explicit_allow() {
        let mut i = observed_input();
        i["discover"].as_object_mut().unwrap().remove("observed");
        let e = compile(&i).unwrap_err();
        assert!(e.contains("#result-value"), "error names target: {e}");
        i["allowUnverifiedExtract"] = json!(true);
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["verified"], false);
        assert_eq!(s["returns"][0]["evidence"], "none");
        assert_eq!(s["unverifiedExtracts"], 1);
        i["allowUnverifiedExtract"] = json!("yes");
        assert!(compile(&i).is_err());
    }
    #[test]
    fn extract_asserted_flag_tracks_following_assert() {
        let s = compile(&observed_input()).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","contains":"RESULT:"}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], true);
        // An assert on a different target does not assert this extract.
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#submit-btn","visible":true}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
    }
    #[test]
    fn extract_asserted_only_on_value_assert() {
        let s = compile(&observed_input()).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
        // Visible-only assert does not assert the extracted value.
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","visible":true}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","contains":"RESULT:"}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], true);
    }
    #[test]
    fn observed_validation_fails_closed() {
        for bad in [
            json!([{"tag":"div","text":"x"}]),                    // missing id
            json!([{"id":"","text":"x"}]),                        // empty id
            json!([{"id":"x","text":"a"},{"id":"x","text":"b"}]), // duplicate id
            json!([{"id":"query-input","text":"x"}]),             // dup of element
            json!([{"id":"x","text":42}]),                        // text not string
            json!([{"id":"x"}]),                                  // no text = no evidence
            json!([{"id":"x","text":""}]),                        // empty text
            json!([{"id":"x","text":"y".repeat(4097)}]),          // text too long
            json!([{"id":"x","text":"y","href":"https://evil.example/"}]), // unknown field
            json!({"id":"x","text":"y"}),                         // not an array
        ] {
            let mut i = observed_input();
            i["discover"]["observed"] = bad.clone();
            assert!(compile(&i).is_err(), "observed {bad} must be rejected");
        }
    }
    #[test]
    fn observed_evidence_is_page_scoped() {
        let mut i = multi_page_input();
        i["flow"][6]["target"] = json!("#page2-only-result");
        i["flow"][3]["snapshot"]["observed"] =
            json!([{"id":"page2-only-result","tag":"div","text":"FINAL:x:7"}]);
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["verified"], true);
        assert_eq!(s["returns"][0]["evidence"], "observed");
        assert_eq!(s["returns"][0]["page"], 1);
        let mut i = multi_page_input();
        i["flow"][6]["target"] = json!("#page2-only-result");
        i["discover"]["observed"] =
            json!([{"id":"page2-only-result","tag":"div","text":"FINAL:x:7"}]);
        assert!(compile(&i).is_err());
    }

    // APISPEC-04: compiler must be fail-closed. Lane-07 probe (2026-12-20)
    // compiled 22/24 bypass cases; each group below pins one family.
    #[test]
    fn target_alias_and_field_smuggling_rejected() {
        // extract via selector/ref/object-form bypassed verified-extract.
        for step in [
            json!({"id":"x1","op":"extract","selector":"body","mode":"html"}),
            json!({"id":"x2","op":"extract","target":{"selector":"body"}}),
            json!({"id":"x3","op":"extract","ref":"e1","mode":"text"}),
            json!({"id":"x4","op":"click","selector":"#delete-account"}),
            json!({"id":"x5","op":"fill","ref":"e99","secretRef":"bank-pw"}),
            json!({"id":"x6","op":"extract","target":"#result-value","attr":"html"}),
            json!({"id":"x7","op":"click","target":"e3","evil":true}),
        ] {
            let mut i = input();
            i["flow"].as_array_mut().unwrap().push(step.clone());
            assert!(compile(&i).is_err(), "step {step} must be rejected");
        }
        // Missing required target is malformed, never a silent no-op return.
        let mut i = input();
        i["flow"][4] = json!({"id":"r5","op":"extract","mode":"text"});
        assert!(compile(&i).is_err());
    }
    #[test]
    fn dollar_placeholder_and_spaced_param_rejected() {
        for (idx, step) in [
            (
                0,
                json!({"id":"r1","op":"navigate","url":"https://${host}/"}),
            ),
            (
                1,
                json!({"id":"r2","op":"fill","target":"e1","value":"${anything}"}),
            ),
            (
                1,
                json!({"id":"r2","op":"fill","target":"e1","value":"{{ query }}"}),
            ),
            (
                1,
                json!({"id":"r2","op":"fill","target":"e1","value":"{{query"}),
            ),
        ] {
            let mut i = input();
            i["flow"][idx] = step.clone();
            assert!(compile(&i).is_err(), "step {step} must be rejected");
        }
    }
    #[test]
    fn navigate_url_template_rules() {
        for bad in [
            "javascript:alert(1)",
            "data:text/html,x",
            "https:///path",
            "https://example.com@evil.example/",
            "https://{{host}}/",
            "http://169.254.169.254/latest/meta-data/",
            "https://exa mple.com/",
        ] {
            let mut i = input();
            i["flow"][0]["url"] = json!(bad);
            assert!(compile(&i).is_err(), "navigate {bad} must be rejected");
        }
        // Literal https with declared origin stays legal; resolved URL is re-checked.
        let mut i = input();
        i["flow"][0]["url"] = json!("https://example.com/search?q={{query}}");
        assert!(compile(&i).is_ok());
        // Resolved-url check: empty host / userinfo / metadata IP / undeclared param refuse.
        let s = compile(&input()).unwrap();
        for bad in [
            "https:///path",
            "https://example.com@evil.example/",
            "http://169.254.169.254/",
        ] {
            assert!(
                validate_params(&s, &json!({"url":bad,"query":"a","age":42})).is_err(),
                "resolved {bad} must be rejected"
            );
        }
    }
    #[test]
    fn duplicate_and_css_unsafe_ids_rejected() {
        // Duplicate id: disabled first, enabled second must not overwrite.
        let mut i = input();
        i["discover"]["elements"].as_array_mut().unwrap().push(
            json!({"ref":"e9","id":"query-input","tag":"input","type":"text","disabled":true}),
        );
        assert!(compile(&i).is_err());
        // Duplicate ref pointing at two elements.
        let mut i = input();
        i["discover"]["elements"][1]["ref"] = json!("e1");
        assert!(compile(&i).is_err());
        // CSS-unsafe ids are never emitted verbatim; they are CSS-escaped.
        for bad_id in ["a b.c", "result,body", "9lives", "a:b"] {
            let mut i = observed_input();
            i["discover"]["observed"] = json!([{"id":bad_id,"tag":"div","text":"x"}]);
            let raw = format!("#{bad_id}");
            i["flow"][3]["target"] = json!(raw);
            let s = compile(&i).unwrap();
            assert_eq!(
                s["replay"][3]["target"],
                json!(format!("#{}", css_escape_id(bad_id))),
                "observed id {bad_id} must not emit unescaped selector"
            );
            let mut i = input();
            i["discover"]["elements"][0]["id"] = json!(bad_id);
            let s = compile(&i).unwrap();
            assert_eq!(
                s["replay"][1]["target"],
                json!(format!("#{}", css_escape_id(bad_id)))
            );
        }
    }
    #[test]
    fn extract_mode_literal_and_asserted_needs_value_check() {
        let mut i = input();
        i["flow"][4]["mode"] = json!("{{mode}}");
        assert!(compile(&i).is_err());
        let mut i = input();
        i["flow"][4]["mode"] = json!("outerHTML");
        assert!(compile(&i).is_err());
        // visible-only assert does not assert the extracted value.
        let mut i = observed_input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"assert","target":"#result-value","visible":true}));
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["asserted"], false);
    }
    #[test]
    fn mid_flow_navigate_invalidates_page_evidence() {
        // After a second navigate the page is unknown: page-1 snapshot
        // must not verify anything until a discover snapshot re-anchors.
        let mut i = input();
        i["flow"] = json!([
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"navigate","url":"https://evil.example/phish"},
            {"id":"r3","op":"fill","target":"e1","value":"{{query}}"}]);
        assert!(compile(&i).is_err());
        // Re-anchor with a snapshot makes the same shape legal again.
        let mut i = input();
        i["flow"] = json!([
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"navigate","url":"https://example.com/next"},
            {"id":"r3","op":"discover","snapshot":{"url":"https://example.com/next","elements":[
                {"ref":"e1","id":"query-input","tag":"input","type":"text","disabled":false}]}},
            {"id":"r4","op":"fill","target":"e1","value":"{{query}}"}]);
        assert!(compile(&i).is_ok());
    }
    #[test]
    fn secret_ref_declared_and_param_type_conflicts_rejected() {
        // secretRef fill compiles only with the dependency declared.
        let mut i = input();
        i["flow"][1] = json!({"id":"r2","op":"fill","target":"e1","secretRef":"bank-pw"});
        let s = compile(&i).unwrap();
        assert_eq!(s["secrets"], json!(["bank-pw"]));
        // value + secretRef together is malformed (runtime agrees).
        let mut i = input();
        i["flow"][1] =
            json!({"id":"r2","op":"fill","target":"e1","value":"x","secretRef":"bank-pw"});
        assert!(compile(&i).is_err());
        // Same param inferred number then email: conflict, not last-wins.
        let mut i = input();
        i["discover"]["elements"][0]["type"] = json!("email");
        i["flow"][2]["value"] = json!("{{query}}");
        assert!(compile(&i).is_err());
        // Press key is a literal, never a caller-chosen param.
        let mut i = input();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r6","op":"press","key":"{{key}}"}));
        assert!(compile(&i).is_err());
    }

    /// Lane07 probe base (24 cases): 22 compiled under the old compiler.
    fn probe_base() -> Value {
        json!({
        "name":"search","url":"https://example.com/",
        "discover":{"url":"https://example.com/","elements":[
            {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false},
            {"ref":"e2","id":"go","tag":"button","type":null,"disabled":false}],
            "observed":[{"id":"result","tag":"div","text":"RESULT:x"}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"https://example.com/"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"click","target":"e2"},
            {"id":"r4","op":"extract","target":"#result","mode":"text"}]})
    }
    #[test]
    fn lane07_probe_bypasses_rejected() {
        // Baseline legit compiles; every bypass below must reject.
        assert!(compile(&probe_base()).is_ok());
        let mut cases: Vec<(&str, Value)> = Vec::new();
        let mut add = |name: &'static str, f: &dyn Fn(&mut Value)| {
            let mut i = probe_base();
            f(&mut i);
            cases.push((name, i));
        };
        // A: runtime target aliases
        add(
            "A1 extract selector=body",
            &|i| i["flow"][3] = json!({"id":"r4","op":"extract","selector":"body","mode":"html"}),
        );
        add(
            "A2 extract target object",
            &|i| {
                i["flow"][3] =
                    json!({"id":"r4","op":"extract","target":{"selector":"body"},"mode":"html"})
            },
        );
        add("A3 click selector alias", &|i| {
            i["flow"][2] = json!({"id":"r3","op":"click","selector":"#delete-account"})
        });
        add(
            "A4 fill ref+secretRef",
            &|i| i["flow"][1] = json!({"id":"r2","op":"fill","ref":"e99","secretRef":"bank-pw"}),
        );
        // B: ${} placeholder
        add("B1 navigate ${host}", &|i| {
            i["flow"][0]["url"] = json!("https://${host}/");
            i["flow"][1]["value"] = json!("x");
        });
        add("B2 fill ${anything}", &|i| {
            i["flow"][1]["value"] = json!("${anything}")
        });
        // C: origin scope
        add("C1 navigate javascript:", &|i| {
            i["flow"][0]["url"] = json!("javascript:alert(1)")
        });
        add("C2 mid-flow navigate evil then extract", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rx","op":"navigate","url":"https://evil.example/phish"}),
            )
        });
        add("C3 whole-url param (userinfo smuggle)", &|i| {
            i["url"] = json!("{{url}}");
            i["flow"][0]["url"] = json!("{{url}}");
        });
        add("C4 whole-url param (empty host)", &|i| {
            i["url"] = json!("{{url}}");
            i["flow"][0]["url"] = json!("{{url}}");
        });
        add("C5 whole-url param (metadata IP)", &|i| {
            i["url"] = json!("{{url}}");
            i["flow"][0]["url"] = json!("{{url}}");
        });
        add("C6 host param", &|i| {
            i["url"] = json!("https://{{host}}/");
            i["flow"][0]["url"] = json!("https://{{host}}/");
        });
        // D: snapshot integrity (D2/D3 are safe-compile via CSS escape, below)
        add("D1 duplicate id+ref disabled-first", &|i| {
            i["discover"]["elements"] = json!([
            {"ref":"e1","id":"q","tag":"input","type":"number","disabled":true},
            {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false},
            {"ref":"e2","id":"go","tag":"button","type":null,"disabled":false}])
        });
        add("D4 empty snapshot, no url/evidence", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rd","op":"discover","snapshot":{"elements":[]}}),
            )
        });
        add("D5 observed without text", &|i| {
            i["discover"]["observed"] = json!([{"id":"result","tag":"div"}])
        });
        // E: params / passthrough
        add("E1 extract mode param", &|i| {
            i["flow"][3]["mode"] = json!("{{mode}}")
        });
        add("E2 spaced placeholder", &|i| {
            i["flow"][1]["value"] = json!("{{ query }}")
        });
        add("E3 ghost param only in evidence", &|i| {
            i["flow"][1]["value"] = json!("x");
            i["discover"]["observed"][0]["text"] = json!("RESULT:{{ghost}}");
            i["params"] = json!({"ghost":{"type":"string"}});
        });
        add("E4 param type conflict number vs email", &|i| {
            i["discover"]["elements"].as_array_mut().unwrap().push(
                json!({"ref":"e5","id":"mail","tag":"input","type":"email","disabled":false}),
            );
            i["discover"]["elements"][0]["type"] = json!("number");
            i["flow"].as_array_mut().unwrap().insert(
                2,
                json!({"id":"r2b","op":"fill","target":"#mail","value":"{{query}}"}),
            );
        });
        add("E5 wait unverified target", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"wait","target":"#never-seen"}))
        });
        add("E6 press param key, no target", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(3, json!({"id":"rp","op":"press","key":"{{key}}"}))
        });
        assert_eq!(cases.len(), 21, "21 of 24 probe cases reject outright");
        for (name, inp) in &cases {
            assert!(compile(inp).is_err(), "{name} must be rejected");
        }
    }
    #[test]
    fn css_unsafe_ids_compile_to_escaped_selectors_only() {
        // D2: id "a b.c" -> selector #a\ b\.c (never descendant+class).
        let mut i = probe_base();
        i["discover"]["elements"][0]["id"] = json!("a b.c");
        let s = compile(&i).unwrap();
        assert_eq!(s["replay"][1]["target"], "#a\\ b\\.c");
        // D3: observed id "result,body" -> #result\,body, verified, and
        // the unescaped selector-list form is not what replay carries.
        let mut i = probe_base();
        i["discover"]["observed"] = json!([{"id":"result,body","tag":"div","text":"x"}]);
        i["flow"][3]["target"] = json!("#result,body");
        let s = compile(&i).unwrap();
        assert_eq!(s["replay"][3]["target"], "#result\\,body");
        assert_eq!(s["returns"][0]["target"], "#result\\,body");
        assert_eq!(s["returns"][0]["verified"], true);
        // A selector-list target with no such id still rejects.
        let mut i = probe_base();
        i["flow"][3]["target"] = json!("#result,body");
        assert!(compile(&i).is_err());
        // Leading-digit id escapes too.
        assert_eq!(css_escape_id("9lives"), "\\39 lives");
        assert_eq!(css_escape_id("-"), "\\-");
    }
    #[test]
    fn unknown_fields_schemes_params_fail_closed() {
        let mut cases: Vec<(&str, Value)> = Vec::new();
        let mut add = |name: &'static str, f: &dyn Fn(&mut Value)| {
            let mut i = probe_base();
            f(&mut i);
            cases.push((name, i));
        };
        add("unknown top-level field", &|i| {
            i["bundle"] = json!({"hosts":["evil.example"]})
        });
        add("unknown discover field", &|i| {
            i["discover"]["href"] = json!("https://evil.example/")
        });
        add("discover.url missing", &|i| {
            i["discover"].as_object_mut().unwrap().remove("url");
        });
        add("discover.url userinfo", &|i| {
            i["discover"]["url"] = json!("https://example.com@evil.example/")
        });
        add("discover.url javascript", &|i| {
            i["discover"]["url"] = json!("javascript:alert(1)")
        });
        add("spec url origin != page origin", &|i| {
            i["url"] = json!("https://other.example/")
        });
        add("navigate port param", &|i| {
            i["flow"][0]["url"] = json!("https://example.com:{{port}}/")
        });
        add("navigate userinfo param", &|i| {
            i["flow"][0]["url"] = json!("https://{{u}}@example.com/")
        });
        add("navigate waitUntil param", &|i| {
            i["flow"][0]["waitUntil"] = json!("{{w}}")
        });
        add("navigate unknown field force", &|i| {
            i["flow"][0]["force"] = json!(true)
        });
        add("discover browse alias", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"id":"rd","op":"discover","browse":true}))
        });
        add("discover limit 0", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"id":"rd","op":"discover","limit":0}))
        });
        add("discover delta non-bool", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .insert(1, json!({"id":"rd","op":"discover","delta":"yes"}))
        });
        add("fill secretRef alongside value", &|i| {
            i["flow"][1]["secretRef"] = json!("bank-pw")
        });
        add("fill missing value", &|i| {
            i["flow"][1].as_object_mut().unwrap().remove("value");
        });
        add("fill numeric value", &|i| i["flow"][1]["value"] = json!(42));
        add("click missing target", &|i| {
            i["flow"][2].as_object_mut().unwrap().remove("target");
        });
        add("click class selector target", &|i| {
            i["flow"][2]["target"] = json!(".delete")
        });
        add("click attr selector target", &|i| {
            i["flow"][2]["target"] = json!("[data-x='1']")
        });
        add("extract attr alias", &|i| {
            i["flow"][3]["attr"] = json!("html")
        });
        add("extract bad mode", &|i| {
            i["flow"][3]["mode"] = json!("outerHTML")
        });
        add("extract maxBytes huge", &|i| {
            i["flow"][3]["maxBytes"] = json!(99999999)
        });
        add("extract maxBytes string", &|i| {
            i["flow"][3]["maxBytes"] = json!("1024")
        });
        add("timeoutMs string", &|i| {
            i["flow"][2]["timeoutMs"] = json!("5000")
        });
        add("timeoutMs param", &|i| {
            i["flow"][2]["timeoutMs"] = json!("{{t}}")
        });
        add("duplicate step id", &|i| i["flow"][2]["id"] = json!("r2"));
        add("missing step id", &|i| {
            i["flow"][2].as_object_mut().unwrap().remove("id");
        });
        add("unknown op alias goto", &|i| {
            i["flow"][0]["op"] = json!("goto")
        });
        add("unclosed placeholder", &|i| {
            i["flow"][1]["value"] = json!("{{query}")
        });
        add("stray close braces", &|i| {
            i["flow"][1]["value"] = json!("query}}")
        });
        add("placeholder bad chars", &|i| {
            i["flow"][1]["value"] = json!("{{qu-ery}}")
        });
        add("target param", &|i| i["flow"][2]["target"] = json!("{{t}}"));
        add("param decl unknown field", &|i| {
            i["params"] = json!({"query":{"type":"string","pattern":".*"}})
        });
        add("param decl unknown type", &|i| {
            i["params"] = json!({"query":{"type":"url"}})
        });
        add("param decl required non-bool", &|i| {
            i["params"] = json!({"query":{"required":"yes"}})
        });
        add("params not object", &|i| i["params"] = json!(["query"]));
        add("assert no check", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"assert","target":"#result"}))
        });
        add("assert visible non-bool", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"assert","target":"#result","visible":"yes"}))
        });
        add("wait bad event", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"wait","event":"sleep","target":"#result"}))
        });
        add("wait bad state", &|i| {
            i["flow"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"r5","op":"wait","target":"#result","state":"gone"}))
        });
        add("press key with spaces", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rp","op":"press","target":"e1","key":"Control A"}),
            )
        });
        add("snapshot unknown field", &|i| {
            i["flow"].as_array_mut().unwrap().insert(3, json!({"id":"rd","op":"discover",
                "snapshot":{"url":"https://example.com/","elements":[
                    {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false}],"cookies":[]}}))
        });
        add("snapshot url missing", &|i| {
            i["flow"].as_array_mut().unwrap().insert(
                3,
                json!({"id":"rd","op":"discover",
                "snapshot":{"elements":[
                    {"ref":"e1","id":"q","tag":"input","type":"text","disabled":false}]}}),
            )
        });
        assert_eq!(cases.len(), 43);
        for (name, inp) in &cases {
            assert!(compile(inp).is_err(), "{name} must be rejected");
        }
    }
    #[test]
    fn page_state_machine_and_secret_sinks() {
        // Navigate same origin AFTER target ops: page unknown, extract rejects.
        let mut i = probe_base();
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"rx","op":"navigate","url":"https://example.com/other"}),
        );
        assert!(compile(&i).is_err());
        // Same, but snapshot re-anchors: compiles, extract verified page 1.
        let mut i = probe_base();
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"rx","op":"navigate","url":"https://example.com/other"}),
        );
        i["flow"].as_array_mut().unwrap().insert(
            4,
            json!({"id":"rd","op":"discover","snapshot":{"url":"https://example.com/other",
                "elements":[{"ref":"e1","id":"q","tag":"input","type":"text","disabled":false}],
                "observed":[{"id":"result","tag":"div","text":"RESULT:y"}]}}),
        );
        let s = compile(&i).unwrap();
        assert_eq!(s["returns"][0]["page"], 1);
        assert_eq!(s["returns"][0]["verified"], true);
        // Navigate to declared later origin + snapshot re-anchor: legit.
        let mut i = multi_page_input();
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"rx","op":"navigate","url":"https://pay.example/confirm"}),
        );
        assert!(compile(&i).is_ok());
        // Snapshot-less discover observes, does not invalidate the anchor.
        let mut i = probe_base();
        i["flow"]
            .as_array_mut()
            .unwrap()
            .insert(3, json!({"id":"rd","op":"discover","limit":10}));
        assert!(compile(&i).is_ok());
        // Id-less element: targeting its ref rejects; unused is fine.
        let mut i = probe_base();
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e9","id":null,"tag":"button","type":null,"disabled":false}));
        assert!(compile(&i).is_ok());
        i["flow"][2]["target"] = json!("e9");
        assert!(compile(&i).is_err());
        // Secret param: inferred from password field, exact fill only.
        let mut i = probe_base();
        i["discover"]["elements"][0]["type"] = json!("password");
        i["flow"][1]["value"] = json!("{{pw}}");
        let s = compile(&i).unwrap();
        assert_eq!(s["params"][0]["type"], "secret");
        // Declared downgrade of secret rejects.
        i["params"] = json!({"pw":{"type":"string"}});
        assert!(compile(&i).is_err());
        // Secret also used in navigate query rejects.
        let mut i = probe_base();
        i["discover"]["elements"][0]["type"] = json!("password");
        i["flow"][1]["value"] = json!("{{pw}}");
        i["flow"][0]["url"] = json!("https://example.com/?pw={{pw}}");
        assert!(compile(&i).is_err());
        // Plain literal into password field rejects.
        let mut i = probe_base();
        i["discover"]["elements"][0]["type"] = json!("password");
        i["flow"][1]["value"] = json!("hunter2");
        assert!(compile(&i).is_err());
        // Unverified read opt-in is counted, not silent.
        let mut i = probe_base();
        i["allowUnverifiedExtract"] = json!(true);
        i["flow"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"r5","op":"wait","target":"#never-seen"}));
        let s = compile(&i).unwrap();
        assert_eq!(s["unverifiedReads"], 1);
        assert_eq!(s["unverifiedExtracts"], 0);
    }
    #[test]
    fn validate_params_adversarial_values_and_hand_edited_spec() {
        let mut i = probe_base();
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e5","id":"mail","tag":"input","type":"email","disabled":false}));
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e6","id":"when","tag":"input","type":"date","disabled":false}));
        i["discover"]["elements"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ref":"e7","id":"amt","tag":"input","type":"number","disabled":false}));
        i["flow"].as_array_mut().unwrap().insert(
            2,
            json!({"id":"r2b","op":"fill","target":"#mail","value":"{{mail}}"}),
        );
        i["flow"].as_array_mut().unwrap().insert(
            3,
            json!({"id":"r2c","op":"fill","target":"#when","value":"{{when}}"}),
        );
        i["flow"].as_array_mut().unwrap().insert(
            4,
            json!({"id":"r2d","op":"fill","target":"#amt","value":"{{amt}}"}),
        );
        let s = compile(&i).unwrap();
        let good = json!({"query":"x","mail":"a@b.example","when":"2028-02-29","amt":"1.5"});
        assert!(validate_params(&s, &good).is_ok());
        for (name, mut p) in [
            ("email no dot", good.clone()),
            ("email double @", good.clone()),
            ("date feb 30", good.clone()),
            ("date not leap", good.clone()),
            ("number NaN", good.clone()),
            ("number inf", good.clone()),
            ("number empty", good.clone()),
        ] {
            match name {
                "email no dot" => p["mail"] = json!("a@b"),
                "email double @" => p["mail"] = json!("a@@b.example"),
                "date feb 30" => p["when"] = json!("2028-02-30"),
                "date not leap" => p["when"] = json!("2027-02-29"),
                "number NaN" => p["amt"] = json!("NaN"),
                "number inf" => p["amt"] = json!("inf"),
                _ => p["amt"] = json!(""),
            }
            assert!(validate_params(&s, &p).is_err(), "{name} must reject");
        }
        // Hand-edited spec widenings all reject at validate time.
        for (name, f) in [
            ("unknown step field", &|t: &mut Value| {
                t["replay"][2]["selector"] = json!("body")
            }),
            ("${} in replay", &|t: &mut Value| {
                t["replay"][1]["value"] = json!("${query}")
            }),
            ("undeclared placeholder", &|t: &mut Value| {
                t["replay"][1]["value"] = json!("{{ghost}}")
            }),
            ("snapshot in spec replay", &|t: &mut Value| {
                t["replay"][1]["snapshot"] = json!({})
            }),
            ("unknown param type", &|t: &mut Value| {
                t["params"][0]["type"] = json!("url")
            }),
            ("duplicate param", &|t: &mut Value| {
                let p = t["params"][0].clone();
                t["params"].as_array_mut().unwrap().push(p);
            }),
            ("origin entry is a url", &|t: &mut Value| {
                t["origins"] = json!(["https://example.com/path"])
            }),
            ("extract mode widened", &|t: &mut Value| {
                t["replay"][6]["mode"] = json!("{{query}}")
            }),
        ] as [(&str, &dyn Fn(&mut Value)); 8]
        {
            let mut t = s.clone();
            f(&mut t);
            assert!(
                validate_params(&t, &good).is_err(),
                "hand-edited {name} must reject"
            );
        }
    }

    #[test]
    fn page_actions_compile_only_on_recorded_controls() {
        let build = |step: Value| {
            let mut i = input();
            i["discover"]["elements"]
                .as_array_mut()
                .unwrap()
                .push(json!({"ref":"e9","id":"city","tag":"select","type":null,"disabled":false}));
            i["discover"]["observed"] = json!([
                {"id":"card","tag":"li","text":"one"},{"id":"bin","tag":"div","text":"bin"}]);
            i["flow"].as_array_mut().unwrap().insert(2, step);
            compile(&i)
        };
        let spec = build(json!({"id":"s","op":"select","target":"e9","label":"{{city}}"})).unwrap();
        assert_eq!(spec["replay"][2]["target"], "#city", "{spec}");
        assert!(spec["params"].to_string().contains("city"), "{spec}");
        let spec = build(json!({"id":"s","op":"drag","target":"#card","to":"#bin"})).unwrap();
        assert_eq!(spec["replay"][2]["to"], "#bin", "{spec}");
        for good in [
            json!({"id":"s","op":"upload","target":"#city","file":"cv"}),
            json!({"id":"s","op":"scroll","to":"bottom"}),
            json!({"id":"s","op":"scroll","target":"#card"}),
        ] {
            build(good.clone()).unwrap_or_else(|e| panic!("{good}: {e}"));
        }
        for bad in [
            json!({"id":"s","op":"select","target":"#ghost","label":"x"}),
            json!({"id":"s","op":"select","target":"#card","label":"x"}),
            json!({"id":"s","op":"select","target":"e9"}),
            json!({"id":"s","op":"upload","target":"#city","file":"{{f}}"}),
            json!({"id":"s","op":"upload","target":"#city","file":"cv","extra":1}),
            json!({"id":"s","op":"drag","target":"#card","to":"#ghost"}),
            json!({"id":"s","op":"drag","target":"#card","to":{"selector":"#bin"}}),
            json!({"id":"s","op":"drag","target":"#card","by":{"x":"{{x}}"}}),
            json!({"id":"s","op":"scroll","to":"{{where}}"}),
        ] {
            assert!(build(bad.clone()).is_err(), "{bad}");
        }
    }
}
