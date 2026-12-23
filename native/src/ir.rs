// DocumentId adapted from anomalyco/browse, browse-core/src/driver.rs
// revision in research/BROWSE_COMMIT. MIT, see native/notices/browse-MIT.txt.
//
// Stable diffs (DIFF-01): discover delta is keyed by element identity,
// not array slot. Reorder/insert does not mark the page changed, refs
// persist for unchanged elements, and the patch carries only
// added/changed/removed plus page-level url/title/focus changes.
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
#[derive(Clone, Copy, PartialEq, Eq)]
struct DocumentId(u64);
impl DocumentId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Page-level state tracked alongside elements.
#[derive(Clone, Default, PartialEq)]
pub struct PageState {
    pub url: String,
    pub title: String,
    pub focus: Option<String>, // ref of focused element, if any
}

struct Row {
    ref_id: String,
    fields: Map<String, Value>, // element row without "ref"
}

// A slot describes a position, never authority to act on a node.
// Identity here is a diffing heuristic only; ref resolution still
// checks epoch, DOM connectedness, and issued-field revalidation
// (REF-REVALIDATE-01) in the engine.
#[derive(Default)]
pub struct Snapshot {
    scope: Option<(i64, usize, bool)>,
    document: Option<DocumentId>,
    revision: u64,
    rows: Vec<(String, Row)>, // (identity base, row) in discover order
    page: PageState,
}

fn identity_bases(rows: &[Value], tokens: &[Option<u64>]) -> Vec<String> {
    // DIFF-03: a browser node token is true DOM identity for this
    // document -- the same node keeps its token across discovers,
    // a replacement node never reuses one. Token rows match only
    // the same token, so identical-field twins can no longer be
    // rebound by field match. Rows without a token keep the
    // heuristic base (id, else tag+type+role+label) and the
    // two-pass match; a token row whose token goes missing falls
    // back to remove+add, never to a guessed match.
    rows.iter()
        .enumerate()
        .map(|(i, row)| {
            if let Some(tok) = tokens.get(i).copied().flatten() {
                return format!("n:{tok}");
            }
            let get = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or("");
            if !get("id").is_empty() {
                format!("i:{}", get("id"))
            } else {
                format!(
                    "s:{}|{}|{}|{}",
                    get("tag"),
                    get("type"),
                    get("role"),
                    get("label")
                )
            }
        })
        .collect()
}

/// One discover snapshot to diff.
pub struct DiffInput<'a> {
    pub world: i64,
    pub limit: usize,
    pub hidden: bool,
    pub revision: u64,
    pub rows: Vec<Value>,
    /// Browser-side DOM node identity per row (DIFF-03), aligned
    /// with `rows`. `Some(token)` means the engine proved this row
    /// is the same DOM node as a previous row carrying the same
    /// token in this document; `None` falls back to the field
    /// heuristic. Tokens are internal only and never reach the
    /// client patch.
    pub tokens: Vec<Option<u64>>,
    pub url: &'a str,
    pub title: &'a str,
    pub focus_index: Option<usize>,
}

impl Snapshot {
    pub fn invalidate(&mut self) {
        self.scope = None;
        self.rows.clear();
        self.document = None;
        self.page = PageState::default();
    }

    /// Diff `input.rows` against the previous snapshot. Returns
    /// (patch, refs aligned with rows). New identities draw ref
    /// numbers from `next_ref` (engine-owned counter).
    pub fn update(&mut self, input: DiffInput<'_>, next_ref: &mut u64) -> (Value, Vec<String>) {
        let DiffInput {
            world,
            limit,
            hidden,
            revision,
            rows,
            tokens,
            url,
            title,
            focus_index,
        } = input;
        let scope = (world, limit, hidden);
        if self.scope.map(|s| s.0) != Some(world) {
            self.document = Some(DocumentId::next());
        }
        let reset = self.scope != Some(scope);
        let base = (!reset).then_some(self.revision);
        let bases = identity_bases(&rows, &tokens);
        let fields_of: Vec<Map<String, Value>> = rows
            .into_iter()
            .map(|row| match row {
                Value::Object(mut m) => {
                    m.remove("ref");
                    m
                }
                _ => Map::new(),
            })
            .collect();

        // Two-pass match against the previous snapshot (DIFF-02/03).
        // Pass 1: exact-field match within the same identity base,
        // so a reordered duplicate-id node keeps its own ref instead
        // of inheriting the slot's. Pass 2: same base, fields
        // changed. Unmatched new rows are added; unmatched previous
        // rows are removed. With a node token the base is unique
        // per DOM node, so both passes reduce to token equality:
        // identity comes from the browser, not from fields. The
        // heuristic bases remain only for token-less rows.
        let prev: &[(String, Row)] = if reset { &[] } else { &self.rows };
        let mut taken = vec![false; prev.len()];
        let mut matched: Vec<Option<usize>> = vec![None; fields_of.len()];
        for pass in 0..2 {
            for (i, fields) in fields_of.iter().enumerate() {
                if matched[i].is_some() {
                    continue;
                }
                let hit = prev.iter().enumerate().position(|(j, (b, r))| {
                    !taken[j] && *b == bases[i] && (pass == 1 || r.fields == *fields)
                });
                if let Some(j) = hit {
                    taken[j] = true;
                    matched[i] = Some(j);
                }
            }
        }

        let mut refs = Vec::with_capacity(fields_of.len());
        let mut added = Vec::new();
        let mut changed = Vec::new();
        let mut new_rows: Vec<(String, Row)> = Vec::with_capacity(fields_of.len());
        for (i, mut fields) in fields_of.into_iter().enumerate() {
            let prev_row = matched[i].map(|j| &prev[j].1);
            let ref_id = match prev_row {
                Some(p) => p.ref_id.clone(),
                None => {
                    *next_ref += 1;
                    format!("e{}", next_ref)
                }
            };
            match prev_row {
                None => {
                    let mut full = fields.clone();
                    full.insert("ref".to_string(), json!(ref_id));
                    added.push(Value::Object(full));
                }
                Some(p) if p.fields != fields => {
                    let mut diff = Map::new();
                    for (k, v) in &fields {
                        if p.fields.get(k) != Some(v) {
                            diff.insert(k.clone(), v.clone());
                        }
                    }
                    for k in p.fields.keys() {
                        if !fields.contains_key(k) {
                            diff.insert(k.clone(), Value::Null);
                        }
                    }
                    changed.push(json!([ref_id, Value::Object(diff)]));
                }
                _ => {}
            }
            refs.push(ref_id.clone());
            new_rows.push((
                bases[i].clone(),
                Row {
                    ref_id,
                    fields: std::mem::take(&mut fields),
                },
            ));
        }
        let mut removed: Vec<Value> = Vec::new();
        if !reset {
            let mut gone: Vec<&String> = prev
                .iter()
                .enumerate()
                .filter(|(j, _)| !taken[*j])
                .map(|(_, (_, r))| &r.ref_id)
                .collect();
            gone.sort();
            removed = gone.into_iter().map(|r| json!(r)).collect();
        }

        // DIFF-03 explicit order: a client applying only
        // added/changed/removed would keep the previous order
        // (survivors in place, additions appended). When the true
        // order differs -- pure reorder, insert-at-top -- the
        // patch carries the full new ref sequence so the client
        // rebuilds the view byte-exact. Append-at-end and
        // order-preserving edits omit it and pay no bytes.
        // Minimal move ops (LIS) are a later optimisation; exact
        // rebuild comes first.
        let mut default_order: Vec<String> = prev
            .iter()
            .enumerate()
            .filter(|(j, _)| taken[*j])
            .map(|(_, (_, r))| r.ref_id.clone())
            .collect();
        for (i, r) in refs.iter().enumerate() {
            if matched[i].is_none() {
                default_order.push(r.clone());
            }
        }
        let order_changed = refs != default_order;

        let focus = focus_index.and_then(|i| refs.get(i).cloned());
        let page = PageState {
            url: url.to_string(),
            title: title.to_string(),
            focus,
        };
        let mut page_diff = Map::new();
        if reset || page.url != self.page.url {
            page_diff.insert("url".to_string(), json!(page.url));
        }
        if reset || page.title != self.page.title {
            page_diff.insert("title".to_string(), json!(page.title));
        }
        if reset || page.focus != self.page.focus {
            page_diff.insert("focus".to_string(), json!(page.focus));
        }

        self.scope = Some(scope);
        self.rows = new_rows;
        self.revision = revision;
        self.page = page;
        let mut patch = json!({
            "document": self.document.map(|d| d.0),
            "base": base,
            "revision": revision,
            "added": added,
            "changed": changed,
            "removed": removed,
            "untrusted": true,
        });
        if !page_diff.is_empty() {
            patch["page"] = Value::Object(page_diff);
        }
        if order_changed {
            patch["order"] = json!(refs);
        }
        (patch, refs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn el(id: &str, label: &str) -> Value {
        json!({"tag":"button","type":null,"role":"button","id":id,"label":label,"disabled":false})
    }
    fn upd(s: &mut Snapshot, rev: u64, rows: Vec<Value>, n: &mut u64) -> (Value, Vec<String>) {
        upd_tok(s, rev, rows, Vec::new(), n)
    }
    fn upd_tok(
        s: &mut Snapshot,
        rev: u64,
        rows: Vec<Value>,
        tokens: Vec<Option<u64>>,
        n: &mut u64,
    ) -> (Value, Vec<String>) {
        s.update(
            DiffInput {
                world: 1,
                limit: 64,
                hidden: false,
                revision: rev,
                rows,
                tokens,
                url: "https://x.test/",
                title: "T",
                focus_index: None,
            },
            n,
        )
    }
    // Client rebuild (docs/DIFF.md): apply removed/changed/added to
    // the previous full view, then order by patch.order when present,
    // else previous order minus removed plus added in patch order.
    fn rebuild(prev: &[Value], patch: &Value) -> Vec<Value> {
        let mut by_ref: std::collections::HashMap<String, Map<String, Value>> =
            std::collections::HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for row in prev {
            let r = row["ref"].as_str().unwrap().to_string();
            order.push(r.clone());
            by_ref.insert(r, row.as_object().unwrap().clone());
        }
        if patch["base"].is_null() {
            by_ref.clear();
            order.clear();
        }
        for r in patch["removed"].as_array().unwrap() {
            let r = r.as_str().unwrap();
            by_ref.remove(r);
            order.retain(|x| x != r);
        }
        for ch in patch["changed"].as_array().unwrap() {
            let r = ch[0].as_str().unwrap().to_string();
            let row = by_ref.get_mut(&r).expect("changed ref must exist");
            for (k, v) in ch[1].as_object().unwrap() {
                // DIFF-NULL-01 (agent25): changed merge is
                // assignment, null included. Rows carry explicit
                // nulls (id/type), so id:"a" -> id:null must set
                // null, not delete the key, or rebuild != full.
                row.insert(k.clone(), v.clone());
            }
        }
        let mut added_refs = Vec::new();
        for a in patch["added"].as_array().unwrap() {
            let r = a["ref"].as_str().unwrap().to_string();
            added_refs.push(r.clone());
            by_ref.insert(r, a.as_object().unwrap().clone());
        }
        let final_order: Vec<String> = match patch.get("order") {
            Some(o) => o
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect(),
            None => {
                let mut o = order;
                o.extend(added_refs);
                o
            }
        };
        final_order
            .iter()
            .map(|r| Value::Object(by_ref[r].clone()))
            .collect()
    }
    fn full_view(rows: &[Value], refs: &[String]) -> Vec<Value> {
        rows.iter()
            .zip(refs)
            .map(|(row, r)| {
                let mut m = row.as_object().unwrap().clone();
                m.insert("ref".to_string(), json!(r));
                Value::Object(m)
            })
            .collect()
    }
    fn assert_rebuild_exact(prev: &[Value], patch: &Value, rows: &[Value], refs: &[String]) {
        let got = rebuild(prev, patch);
        let want = full_view(rows, refs);
        assert_eq!(
            serde_json::to_string(&got).unwrap(),
            serde_json::to_string(&want).unwrap(),
            "patch must rebuild the new view byte-exact (canonical JSON)"
        );
    }

    #[test]
    fn null_transition_rebuilds_exact_with_assignment_merge() {
        // DIFF-NULL-01 (agent25): id "a" -> null -> "b" on the
        // same token node. changed carries {"id": null}; client
        // merge is assignment (docs/DIFF.md), rebuild == full.
        let mut s = Snapshot::default();
        let mut n = 0;
        let row = |id: Value| json!({"tag":"button","type":null,"role":"button","id":id,"label":"A","disabled":false});
        let (a, ra) = upd_tok(&mut s, 1, vec![row(json!("a"))], vec![Some(7)], &mut n);
        let prev = rebuild(&[], &a);
        let (b, rb) = upd_tok(&mut s, 2, vec![row(Value::Null)], vec![Some(7)], &mut n);
        assert_eq!(rb, ra, "same token keeps ref");
        assert_eq!(b["changed"], json!([[ra[0], {"id": null}]]));
        assert_rebuild_exact(&prev, &b, &[row(Value::Null)], &rb);
        let prev2 = rebuild(&prev, &b);
        let (c, rc) = upd_tok(&mut s, 3, vec![row(json!("b"))], vec![Some(7)], &mut n);
        assert_eq!(c["changed"], json!([[ra[0], {"id": "b"}]]));
        assert_rebuild_exact(&prev2, &c, &[row(json!("b"))], &rc);
    }

    #[test]
    fn reorder_and_insert_are_stable() {
        let mut s = Snapshot::default();
        let mut n = 0;
        let (a, ra) = upd(&mut s, 1, vec![el("a", "A"), el("b", "B")], &mut n);
        assert!(a["base"].is_null());
        assert_eq!(a["added"].as_array().unwrap().len(), 2);
        // Reorder only: no diff, refs follow identity.
        let (b, rb) = upd(&mut s, 2, vec![el("b", "B"), el("a", "A")], &mut n);
        assert_eq!(b["base"], 1);
        assert_eq!(b["added"], json!([]));
        assert_eq!(b["changed"], json!([]));
        assert_eq!(b["removed"], json!([]));
        assert_eq!(rb, vec![ra[1].clone(), ra[0].clone()]);
        assert!(b.get("page").is_none());
        // Insert at top: only the new element is added.
        let (c, _) = upd(
            &mut s,
            3,
            vec![el("z", "Z"), el("b", "B"), el("a", "A")],
            &mut n,
        );
        assert_eq!(c["added"].as_array().unwrap().len(), 1);
        assert_eq!(c["added"][0]["id"], "z");
        assert_eq!(c["changed"], json!([]));
    }

    #[test]
    fn field_change_and_removal_by_ref() {
        let mut s = Snapshot::default();
        let mut n = 0;
        let (_, ra) = upd(&mut s, 1, vec![el("a", "A"), el("b", "B")], &mut n);
        let mut dis = el("a", "A2");
        dis["disabled"] = json!(true);
        let (b, _) = upd(&mut s, 2, vec![dis], &mut n);
        assert_eq!(b["removed"], json!([ra[1]]));
        assert_eq!(b["changed"].as_array().unwrap().len(), 1);
        assert_eq!(b["changed"][0][0], ra[0]);
        assert_eq!(b["changed"][0][1], json!({"label":"A2","disabled":true}));
    }

    #[test]
    fn idless_identity_and_duplicates() {
        let mut s = Snapshot::default();
        let mut n = 0;
        let twin = json!({"tag":"button","type":null,"role":"button","id":null,"label":"OK","disabled":false});
        let (a, ra) = upd(&mut s, 1, vec![twin.clone(), twin.clone()], &mut n);
        assert_eq!(a["added"].as_array().unwrap().len(), 2);
        assert_ne!(ra[0], ra[1]);
        // One twin removed: exactly one removed ref.
        let (b, _) = upd(&mut s, 2, vec![twin], &mut n);
        assert_eq!(b["removed"].as_array().unwrap().len(), 1);
        assert_eq!(b["added"], json!([]));
    }

    #[test]
    fn page_state_diff_and_focus() {
        let mut s = Snapshot::default();
        let mut n = 0;
        let (a, ra) = s.update(
            DiffInput {
                world: 1,
                limit: 64,
                hidden: false,
                revision: 1,
                rows: vec![el("a", "A")],
                tokens: Vec::new(),
                url: "https://x.test/1",
                title: "One",
                focus_index: Some(0),
            },
            &mut n,
        );
        assert_eq!(a["page"]["url"], "https://x.test/1");
        assert_eq!(a["page"]["title"], "One");
        assert_eq!(a["page"]["focus"], ra[0]);
        let (b, _) = s.update(
            DiffInput {
                world: 1,
                limit: 64,
                hidden: false,
                revision: 2,
                rows: vec![el("a", "A")],
                tokens: Vec::new(),
                url: "https://x.test/1",
                title: "Two",
                focus_index: None,
            },
            &mut n,
        );
        assert_eq!(b["page"], json!({"title":"Two","focus":null}));
    }

    // DIFF-02 (Claude #3 / Dot order 2026-12-18): the 5% byte bar is
    // per-case, never universal. Append, reorder, one-row edit and
    // full navigation are measured separately; old refs must never
    // resolve in a new document.
    #[test]
    fn fifty_item_cases_measured_separately() {
        let rows50 = |edit: Option<usize>| -> Vec<Value> {
            (0..50)
                .map(|i| {
                    el(
                        &format!("item{i}"),
                        &if edit == Some(i) {
                            format!("Item {i} edited")
                        } else {
                            format!("Item {i}")
                        },
                    )
                })
                .collect()
        };
        let mut s = Snapshot::default();
        let mut n = 0;
        let (full, r0) = upd(&mut s, 1, rows50(None), &mut n);
        let full_bytes = full.to_string().len();
        assert_eq!(full["added"].as_array().unwrap().len(), 50);

        // One-row edit: 49 refs identical, exactly one changed entry.
        let (edit, r1) = upd(&mut s, 2, rows50(Some(25)), &mut n);
        assert_eq!(edit["added"], json!([]));
        assert_eq!(edit["removed"], json!([]));
        assert_eq!(edit["changed"].as_array().unwrap().len(), 1);
        assert_eq!(edit["changed"][0][0], r0[25]);
        assert_eq!(r1.iter().filter(|r| r0.contains(r)).count(), 50);
        let edit_bytes = edit.to_string().len();
        assert!(
            edit_bytes * 20 <= full_bytes,
            "one-row edit {edit_bytes}B must be <=5% of full {full_bytes}B"
        );

        // Reorder (reverse): zero added/changed/removed, refs follow.
        let mut rev = rows50(Some(25));
        rev.reverse();
        let (re, r2) = upd(&mut s, 3, rev, &mut n);
        assert_eq!(re["added"], json!([]));
        assert_eq!(re["changed"], json!([]));
        assert_eq!(re["removed"], json!([]));
        let mut expect = r1.clone();
        expect.reverse();
        assert_eq!(r2, expect);

        // Append one: exactly one added, all 50 old refs stable.
        let mut app = rows50(Some(25));
        app.reverse();
        app.push(el("item50", "Item 50"));
        let (ap, r3) = upd(&mut s, 4, app, &mut n);
        assert_eq!(ap["added"].as_array().unwrap().len(), 1);
        assert_eq!(ap["changed"], json!([]));
        assert_eq!(&r3[..50], &r2[..]);

        // Full navigation (new world): reset, and no old ref is reused.
        let (nav, r4) = s.update(
            DiffInput {
                world: 2,
                limit: 64,
                hidden: false,
                revision: 5,
                rows: rows50(None),
                tokens: Vec::new(),
                url: "https://x.test/other",
                title: "Other",
                focus_index: None,
            },
            &mut n,
        );
        assert!(nav["base"].is_null());
        assert_eq!(nav["added"].as_array().unwrap().len(), 50);
        assert!(
            r4.iter().all(|r| !r3.contains(r)),
            "old-document ref reused after navigation"
        );
    }

    #[test]
    fn duplicate_id_reorder_ref_follows_node_not_slot() {
        // Duplicate ids are invalid HTML and common in the wild.
        // Occurrence-keyed identity makes the ref follow the slot:
        // after reorder, ref(A) silently points at B. Exact-field
        // matching must run before occurrence matching.
        let mut s = Snapshot::default();
        let mut n = 0;
        let (_, ra) = upd(
            &mut s,
            1,
            vec![el("dup", "Alpha"), el("dup", "Beta")],
            &mut n,
        );
        let (b, rb) = upd(
            &mut s,
            2,
            vec![el("dup", "Beta"), el("dup", "Alpha")],
            &mut n,
        );
        assert_eq!(b["added"], json!([]));
        assert_eq!(b["changed"], json!([]));
        assert_eq!(b["removed"], json!([]));
        assert_eq!(rb, vec![ra[1].clone(), ra[0].clone()]);
    }

    // DIFF-03 (Dot/Claude 2026-12-18 22:34-22:36 IST): two rows with
    // identical observed fields but different DOM nodes. Field
    // matching cannot tell them apart, so a swap silently rebinds
    // refs by slot. Browser node tokens must carry identity: a
    // moved node keeps its ref, a replaced node gets a new ref and
    // the old ref is removed, never rebound by field match.
    #[test]
    fn identical_twins_follow_node_token_not_slot() {
        let twin = json!({"tag":"button","type":"button","role":"button","id":null,"label":"OK","disabled":false});
        let mut s = Snapshot::default();
        let mut n = 0;
        let (a, ra) = upd_tok(
            &mut s,
            1,
            vec![twin.clone(), twin.clone()],
            vec![Some(11), Some(22)],
            &mut n,
        );
        let prev = full_view(&[twin.clone(), twin.clone()], &ra);
        // DOM move: same nodes, swapped order (tokens follow nodes).
        let rows2 = vec![twin.clone(), twin.clone()];
        let (b, rb) = upd_tok(&mut s, 2, rows2.clone(), vec![Some(22), Some(11)], &mut n);
        assert_eq!(b["added"], json!([]));
        assert_eq!(b["changed"], json!([]));
        assert_eq!(b["removed"], json!([]));
        assert_eq!(
            rb,
            vec![ra[1].clone(), ra[0].clone()],
            "ref must follow the DOM node, not the slot"
        );
        assert_rebuild_exact(&prev, &b, &rows2, &rb);
        let _ = a;
    }

    #[test]
    fn identical_twins_replaced_get_new_refs() {
        let twin = json!({"tag":"button","type":"button","role":"button","id":null,"label":"OK","disabled":false});
        let mut s = Snapshot::default();
        let mut n = 0;
        let (_, ra) = upd_tok(
            &mut s,
            1,
            vec![twin.clone(), twin.clone()],
            vec![Some(11), Some(22)],
            &mut n,
        );
        let prev = full_view(&[twin.clone(), twin.clone()], &ra);
        // Node replacement: new DOM nodes, identical fields.
        let rows2 = vec![twin.clone(), twin.clone()];
        let (b, rb) = upd_tok(&mut s, 2, rows2.clone(), vec![Some(33), Some(44)], &mut n);
        assert_eq!(b["added"].as_array().unwrap().len(), 2);
        assert_eq!(b["removed"].as_array().unwrap().len(), 2);
        assert!(
            rb.iter().all(|r| !ra.contains(r)),
            "replaced node must never inherit the old ref by field match"
        );
        assert_rebuild_exact(&prev, &b, &rows2, &rb);
    }

    #[test]
    fn token_identity_turns_idless_label_edit_into_change() {
        // Without node identity an id-less label edit is remove+add
        // (sameness unprovable). With a token the same node editing
        // its label is a field change on the same ref.
        let before = json!({"tag":"button","type":"button","role":"button","id":null,"label":"Save","disabled":false});
        let after = json!({"tag":"button","type":"button","role":"button","id":null,"label":"Saved","disabled":false});
        let mut s = Snapshot::default();
        let mut n = 0;
        let (_, ra) = upd_tok(&mut s, 1, vec![before.clone()], vec![Some(7)], &mut n);
        let prev = full_view(&[before], &ra);
        let (b, rb) = upd_tok(&mut s, 2, vec![after.clone()], vec![Some(7)], &mut n);
        assert_eq!(rb, ra);
        assert_eq!(b["added"], json!([]));
        assert_eq!(b["removed"], json!([]));
        assert_eq!(b["changed"][0][0], ra[0]);
        assert_rebuild_exact(&prev, &b, &[after], &rb);
    }

    #[test]
    fn reorder_and_insert_patches_rebuild_byte_exact() {
        let mut s = Snapshot::default();
        let mut n = 0;
        let rows1 = vec![el("a", "A"), el("b", "B"), el("c", "C")];
        let (_, r1) = upd(&mut s, 1, rows1.clone(), &mut n);
        let prev = full_view(&rows1, &r1);
        // Pure reorder: patch must carry explicit order.
        let rows2 = vec![el("c", "C"), el("a", "A"), el("b", "B")];
        let (b, r2) = upd(&mut s, 2, rows2.clone(), &mut n);
        assert_eq!(b["added"], json!([]));
        assert_eq!(b["changed"], json!([]));
        assert_eq!(b["removed"], json!([]));
        assert_eq!(b["order"], json!(r2), "reorder must be explicit");
        assert_rebuild_exact(&prev, &b, &rows2, &r2);
        // Insert at top: default append-order would rebuild wrong.
        let prev2 = full_view(&rows2, &r2);
        let rows3 = vec![el("z", "Z"), el("c", "C"), el("a", "A"), el("b", "B")];
        let (c, r3) = upd(&mut s, 3, rows3.clone(), &mut n);
        assert_eq!(c["added"].as_array().unwrap().len(), 1);
        assert_rebuild_exact(&prev2, &c, &rows3, &r3);
        // Append at end: no order field needed (bytes saved).
        let prev3 = full_view(&rows3, &r3);
        let mut rows4 = rows3.clone();
        rows4.push(el("y", "Y"));
        let (d, r4) = upd(&mut s, 4, rows4.clone(), &mut n);
        assert!(d.get("order").is_none(), "append-at-end needs no order");
        assert_rebuild_exact(&prev3, &d, &rows4, &r4);
    }

    #[test]
    fn scopes_reset() {
        let mut s = Snapshot::default();
        let mut n = 0;
        for (rev, (world, limit, hidden)) in
            [(1, 5, false), (1, 6, false), (1, 6, true), (2, 6, true)]
                .into_iter()
                .enumerate()
        {
            let (d, _) = s.update(
                DiffInput {
                    world,
                    limit,
                    hidden,
                    revision: rev as u64,
                    rows: vec![el("a", "A")],
                    tokens: Vec::new(),
                    url: "u",
                    title: "t",
                    focus_index: None,
                },
                &mut n,
            );
            assert!(d["base"].is_null());
            assert_eq!(d["added"].as_array().unwrap().len(), 1);
        }
        s.invalidate();
        let (d, _) = s.update(
            DiffInput {
                world: 2,
                limit: 6,
                hidden: true,
                revision: 9,
                rows: vec![],
                tokens: Vec::new(),
                url: "u",
                title: "t",
                focus_index: None,
            },
            &mut n,
        );
        assert!(d["base"].is_null());
    }
}
