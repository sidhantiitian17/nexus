//! Website-to-API compiler: discover snapshot + recorded flow -> typed API
//! spec whose `replay` steps run through the existing parameterized replay.
//! Pure and fail-closed: unknown targets / undeclared params are rejected,
//! refs are rewritten to stable `#id` selectors (refs rotate every epoch).
//! Multi-page flows: a `discover` step with an embedded `snapshot` marks a
//! page transition; targets are verified against that page only, so a
//! previous page's ref/#id cannot silently misbind on the next page.
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn err(msg: &str) -> String {
    msg.to_string()
}

fn param_refs(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            let mut rest = s.as_str();
            while let Some(i) = rest.find("{{") {
                if let Some(j) = rest[i + 2..].find("}}") {
                    out.push(rest[i + 2..i + 2 + j].trim().to_string());
                    rest = &rest[i + 2 + j + 2..];
                } else {
                    break;
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| param_refs(x, out)),
        Value::Object(o) => o.values().for_each(|x| param_refs(x, out)),
        _ => {}
    }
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

/// Input: {name, url, discover:{elements:[{ref,id,tag,type,label,disabled}]},
///         flow:[replay steps], params?: {name:{type?,required?,description?}}}
/// Output spec: {version,name,url,params:[typed],returns:[extract targets],replay:[steps]}
pub fn compile(input: &Value) -> Result<Value, String> {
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
        .filter(|s| s.starts_with("http://") || s.starts_with("https://") || s.contains("{{"))
        .ok_or_else(|| err("url must be http(s) or parameterized"))?;
    let elements = input
        .pointer("/discover/elements")
        .and_then(Value::as_array)
        .ok_or_else(|| err("discover.elements array required"))?;
    let flow = input
        .get("flow")
        .and_then(Value::as_array)
        .filter(|f| !f.is_empty() && f.len() <= 128)
        .ok_or_else(|| err("flow must be 1-128 steps"))?;

    // Page-scoped target maps: a `discover` step carrying a snapshot marks
    // a page transition and replaces them, so refs (which rotate per page)
    // and #ids from a previous page can never silently misbind.
    fn page_maps(elements: &[Value]) -> (BTreeMap<String, String>, BTreeMap<String, Value>) {
        let mut ref_to_sel: BTreeMap<String, String> = BTreeMap::new();
        let mut by_sel: BTreeMap<String, Value> = BTreeMap::new();
        for el in elements {
            if let Some(id) = el
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                let sel = format!("#{id}");
                by_sel.insert(sel.clone(), el.clone());
                if let Some(r) = el.get("ref").and_then(Value::as_str) {
                    ref_to_sel.insert(r.to_string(), sel);
                }
            }
        }
        (ref_to_sel, by_sel)
    }
    let (mut ref_to_sel, mut by_sel) = page_maps(elements);
    let mut page: usize = 0;

    let declared = input
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut used: Vec<String> = vec![];
    param_refs(&Value::Array(flow.clone()), &mut used);
    param_refs(&Value::String(url.to_string()), &mut used);
    for p in &used {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(err("invalid param name"));
        }
    }
    // Infer param -> element from fill steps whose value is exactly {{p}}
    let mut inferred: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut steps: Vec<Value> = Vec::new();
    let mut returns: Vec<Value> = Vec::new();
    for step in flow {
        let op = step
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| err("step.op required"))?;
        if !matches!(
            op,
            "navigate" | "discover" | "fill" | "click" | "press" | "extract" | "wait" | "assert"
        ) {
            return Err(format!("op not allowed in api flow: {op}"));
        }
        let mut s = step.clone();
        if s.get("snapshot").is_some() {
            if op != "discover" {
                return Err(format!("snapshot only allowed on discover step, not {op}"));
            }
            let snap = s
                .pointer("/snapshot/elements")
                .and_then(Value::as_array)
                .ok_or_else(|| err("discover snapshot.elements array required"))?
                .clone();
            (ref_to_sel, by_sel) = page_maps(&snap);
            page += 1;
            // Compile-time evidence only; replay runs a plain discover.
            if let Some(o) = s.as_object_mut() {
                o.remove("snapshot");
            }
        }
        if let Some(t) = s.get("target").and_then(Value::as_str).map(str::to_string) {
            let sel = if let Some(mapped) = ref_to_sel.get(&t) {
                mapped.clone()
            } else if by_sel.contains_key(&t) {
                t.clone()
            } else if matches!(op, "extract" | "wait" | "assert") && t.starts_with('#') {
                // Read-only ops may target non-interactive nodes discover
                // never lists; allowed, marked unverified in returns.
                t.clone()
            } else if t.starts_with('#') || t.starts_with('.') || t.contains('[') {
                return Err(format!("target not in discover snapshot: {t}"));
            } else {
                return Err(format!("unknown target: {t}"));
            };
            if by_sel
                .get(&sel)
                .and_then(|e| e.get("disabled"))
                .and_then(Value::as_bool)
                == Some(true)
                && matches!(op, "fill" | "click")
            {
                return Err(format!("target disabled in discover snapshot: {sel}"));
            }
            if op == "fill" {
                if let Some(v) = s.get("value").and_then(Value::as_str) {
                    let v = v.trim();
                    if v.starts_with("{{") && v.ends_with("}}") {
                        let p = v[2..v.len() - 2].trim().to_string();
                        if let Some(el) = by_sel.get(&sel) {
                            inferred.insert(p, type_of(el));
                        }
                    }
                }
            }
            if op == "extract" {
                returns.push(json!({"target": sel, "verified": by_sel.contains_key(&sel),
                    "page": page,
                    "mode": s.get("mode").cloned().unwrap_or(json!("text"))}));
            }
            s["target"] = json!(sel);
        }
        steps.push(s);
    }
    let mut params: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for p in &used {
        if seen.contains(p) {
            continue;
        }
        seen.push(p.clone());
        let d = declared.get(p);
        let ty = d
            .and_then(|x| x.get("type"))
            .and_then(Value::as_str)
            .or_else(|| inferred.get(p).copied())
            .unwrap_or("string");
        if !matches!(
            ty,
            "string" | "number" | "email" | "boolean" | "date" | "secret"
        ) {
            return Err(format!("invalid type for param {p}: {ty}"));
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
    Ok(
        json!({"version":1,"name":name,"url":url,"pages":page + 1,"params":params,
              "returns":returns,"replay":steps}),
    )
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

/// Validate caller params against spec types before replay (fail-closed).
pub fn validate_params(spec: &Value, params: &Value) -> Result<(), String> {
    let obj = params
        .as_object()
        .ok_or_else(|| err("params must be object"))?;
    for p in spec
        .get("params")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let name = p["name"].as_str().unwrap_or("");
        match obj.get(name) {
            None if p["required"].as_bool() == Some(true) => {
                return Err(format!("missing required param: {name}"))
            }
            None => {}
            Some(v) => {
                let ok = match p["type"].as_str().unwrap_or("string") {
                    "number" => {
                        v.is_number() || v.as_str().is_some_and(|s| s.parse::<f64>().is_ok())
                    }
                    "boolean" => v.is_boolean(),
                    "email" => v
                        .as_str()
                        .is_some_and(|s| s.contains('@') && s.contains('.')),
                    _ => v.is_string(),
                };
                if !ok {
                    return Err(format!("param {name} fails type {}", p["type"]));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Value {
        json!({
        "name":"search","url":"{{url}}",
        "discover":{"elements":[
            {"ref":"e1","id":"query-input","tag":"input","type":"text","label":"Query","disabled":false},
            {"ref":"e2","id":"age","tag":"input","type":"number","label":"Age","disabled":false},
            {"ref":"e3","id":"submit-btn","tag":"button","type":null,"label":"Go","disabled":false},
            {"ref":"e4","id":"result-value","tag":"div","type":null,"label":"","disabled":false}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"{{url}}"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"fill","target":"#age","value":"{{age}}"},
            {"id":"r4","op":"click","target":"e3"},
            {"id":"r5","op":"extract","target":"#result-value","mode":"text"}]})
    }
    #[test]
    fn compiles_typed_spec_and_rewrites_refs() {
        let s = compile(&input()).unwrap();
        assert_eq!(
            s["params"][1],
            json!({"name":"query","type":"string","required":true,"description":null})
        );
        assert_eq!(s["params"][2]["type"], "number");
        assert_eq!(s["replay"][1]["target"], "#query-input");
        assert_eq!(s["returns"][0]["target"], "#result-value");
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
        "name":"checkout","url":"{{url}}",
        "discover":{"elements":[
            {"ref":"e1","id":"query","tag":"input","type":"text","disabled":false},
            {"ref":"e2","id":"go","tag":"button","type":null,"disabled":false}]},
        "flow":[
            {"id":"r1","op":"navigate","url":"{{url}}"},
            {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
            {"id":"r3","op":"click","target":"e2"},
            {"id":"r4","op":"discover","snapshot":{"elements":[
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
        // Same ref e1 means different elements on each page.
        assert_eq!(s["replay"][1]["target"], "#query");
        assert_eq!(s["replay"][4]["target"], "#confirm-code");
        assert_eq!(s["replay"][5]["target"], "#confirm-btn");
        // Snapshot is compile-time evidence, never replayed.
        assert!(s["replay"][3].get("snapshot").is_none());
        // Param type inferred from page-2 element; extract verified on page 1 (0-based).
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
        // #query exists only on page 1; using it after page transition is stale.
        let mut i = multi_page_input();
        i["flow"][4]["target"] = json!("#query");
        assert!(compile(&i).is_err());
        // Malformed snapshot (no elements) fails closed.
        let mut i = multi_page_input();
        i["flow"][3]["snapshot"] = json!({});
        assert!(compile(&i).is_err());
        // Snapshot on a non-discover step is rejected, not silently ignored.
        let mut i = multi_page_input();
        i["flow"][1]["snapshot"] = json!({"elements":[]});
        assert!(compile(&i).is_err());
    }
    #[test]
    fn validate_params_typed() {
        let s = compile(&input()).unwrap();
        assert!(validate_params(&s, &json!({"url":"http://x/","query":"a","age":42})).is_ok());
        assert!(validate_params(&s, &json!({"url":"http://x/","query":"a","age":"old"})).is_err());
        assert!(validate_params(&s, &json!({"query":"a","age":42})).is_err());
    }
}
