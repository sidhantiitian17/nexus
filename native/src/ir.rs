// DocumentId adapted from anomalyco/browse, browse-core/src/driver.rs
// revision in research/BROWSE_COMMIT. MIT, see native/notices/browse-MIT.txt.
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
#[derive(Clone, Copy, PartialEq, Eq)]
struct DocumentId(u64);
impl DocumentId {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

// A slot describes a position, never authority to act on a node.
#[derive(Default)]
pub struct Snapshot {
    scope: Option<(i64, usize, bool)>,
    document: Option<DocumentId>,
    revision: u64,
    rows: Vec<Value>,
}

impl Snapshot {
    pub fn invalidate(&mut self) {
        self.scope = None;
        self.rows.clear();
        self.document = None;
    }
    pub fn update(
        &mut self,
        world: i64,
        limit: usize,
        hidden: bool,
        revision: u64,
        mut rows: Vec<Value>,
    ) -> Value {
        let scope = (world, limit, hidden);
        if self.scope.map(|s| s.0) != Some(world) {
            self.document = Some(DocumentId::next());
        }
        let reset = self.scope != Some(scope);
        let base = (!reset).then_some(self.revision);
        let mut refs = Vec::with_capacity(rows.len());
        let mut changes = Vec::new();
        for (slot, row) in rows.iter_mut().enumerate() {
            refs.push(row.as_object_mut().and_then(|r| r.remove("ref")));
            if reset || self.rows.get(slot) != Some(row) {
                changes.push(json!([slot, row]));
            }
        }
        let removed: Vec<_> = (rows.len()..if reset { 0 } else { self.rows.len() }).collect();
        self.scope = Some(scope);
        self.rows = rows;
        self.revision = revision;
        json!({"document":self.document.map(|d|d.0),"base":base,"revision":revision,"changed":changes,
            "removed":removed,"refs":refs,"untrusted":true})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn el(id: &str, r: &str) -> Value {
        json!({"id":id,"ref":r})
    }
    #[test]
    fn ref_rotation_and_edits() {
        let mut s = Snapshot::default();
        let a = s.update(1, 5, false, 1, vec![el("a", "e1"), el("b", "e2")]);
        assert!(a["base"].is_null());
        let b = s.update(1, 5, false, 2, vec![el("a", "e3"), el("b", "e4")]);
        assert_eq!(b["changed"], json!([]));
        assert_eq!(b["refs"], json!(["e3", "e4"]));
        let c = s.update(1, 5, false, 3, vec![el("b", "e5"), el("a", "e6")]);
        assert_eq!(c["changed"].as_array().unwrap().len(), 2);
        let d = s.update(
            1,
            5,
            false,
            4,
            vec![json!({"id":"b","disabled":true,"ref":"e7"})],
        );
        assert_eq!(d["removed"], json!([1]));
        assert_eq!(d["changed"][0][1]["disabled"], true);
    }
    #[test]
    fn scopes_reset() {
        let mut s = Snapshot::default();
        for (n, (world, limit, hidden)) in
            [(1, 5, false), (1, 6, false), (1, 6, true), (2, 6, true)]
                .into_iter()
                .enumerate()
        {
            let d = s.update(world, limit, hidden, n as u64, vec![el("a", "e1")]);
            assert!(d["base"].is_null());
        }
        s.invalidate();
        assert!(s.update(2, 6, true, 5, vec![])["base"].is_null());
    }
}
