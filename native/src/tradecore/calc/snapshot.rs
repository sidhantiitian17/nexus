//! The frozen market facts a calculation may use. The caller fills it from the
//! feed and the account; an agent can name a field here but never its value.

use super::super::types::{Canon, Digest, HashFn, Refusal};

pub const SNAPSHOT_STALE: &str = "SNAPSHOT_STALE";
pub const SNAPSHOT_FROM_FUTURE: &str = "SNAPSHOT_FROM_FUTURE";
pub const SNAPSHOT_INVALID: &str = "SNAPSHOT_INVALID";

const MAX_ENTRIES: usize = 1024;
pub const MAX_SERIES_LEN: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Unit {
    Paise,
    Bps,
    Shares,
    Lots,
    Secs,
    Count,
}

impl Unit {
    /// Stable name used inside digests; never rename one.
    pub fn tag(self) -> &'static str {
        match self {
            Unit::Paise => "paise",
            Unit::Bps => "bps",
            Unit::Shares => "shares",
            Unit::Lots => "lots",
            Unit::Secs => "secs",
            Unit::Count => "count",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    name: String,
    unit: Unit,
    is_series: bool,
    values: Vec<i128>,
}

/// Fields and series share one sorted namespace, so a name means one thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    taken_at_ms: u64,
    entries: Vec<Entry>,
}

/// A letter or digit first (3MINDIA is a real symbol), then a small safe set.
fn field_name_ok(s: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-&".contains(c))
}

impl Snapshot {
    pub fn new(
        taken_at_ms: u64,
        fields: Vec<(String, i128, Unit)>,
        series: Vec<(String, Unit, Vec<i128>)>,
    ) -> Result<Self, Refusal> {
        let bad = |why: String| Err(Refusal::new(SNAPSHOT_INVALID, why));
        if fields.len().saturating_add(series.len()) > MAX_ENTRIES {
            return bad(format!("more than {MAX_ENTRIES} entries"));
        }
        let mut entries: Vec<Entry> = fields
            .into_iter()
            .map(|(name, v, unit)| Entry {
                name,
                unit,
                is_series: false,
                values: vec![v],
            })
            .collect();
        for (name, unit, values) in series {
            if values.is_empty() || values.len() > MAX_SERIES_LEN {
                return bad(format!("a series needs 1 to {MAX_SERIES_LEN} values"));
            }
            // A negative price or volume in a history is broken data.
            if matches!(unit, Unit::Paise | Unit::Shares) && values.iter().any(|v| *v < 0) {
                return bad("negative price or volume in a series".into());
            }
            entries.push(Entry {
                name,
                unit,
                is_series: true,
                values,
            });
        }
        if entries.iter().any(|e| !field_name_ok(&e.name)) {
            return bad("bad field name".into());
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        if let Some(w) = entries.windows(2).find(|w| w[0].name == w[1].name) {
            return bad(format!("duplicate name {}", w[0].name));
        }
        Ok(Self {
            taken_at_ms,
            entries,
        })
    }

    pub fn taken_at_ms(&self) -> u64 {
        self.taken_at_ms
    }

    /// Unit, whether it is a series, and the values (one for a plain field).
    pub fn get(&self, name: &str) -> Option<(Unit, bool, &[i128])> {
        let i = self
            .entries
            .binary_search_by(|e| e.name.as_str().cmp(name))
            .ok()?;
        let e = &self.entries[i];
        Some((e.unit, e.is_series, &e.values))
    }

    pub fn canonical(&self) -> Canon {
        let mut c = Canon::new("nexus.calc.snapshot.v1");
        c.u64(self.taken_at_ms).u64(self.entries.len() as u64);
        for e in &self.entries {
            c.str(&e.name).str(e.unit.tag()).u64(e.is_series as u64);
            c.u64(e.values.len() as u64);
            for v in &e.values {
                c.i128(*v);
            }
        }
        c
    }

    pub fn digest(&self, hash: HashFn) -> Digest {
        hash(self.canonical().as_bytes())
    }

    /// The stale reference-price check. A snapshot from the future is refused
    /// too: with a wrong clock, its age means nothing.
    pub fn staleness(&self, now_ms: u64, max_age_ms: u64) -> Result<(), Refusal> {
        match now_ms.checked_sub(self.taken_at_ms) {
            None => Err(Refusal::new(
                SNAPSHOT_FROM_FUTURE,
                format!("taken at {} ms, now is {now_ms} ms", self.taken_at_ms),
            )),
            Some(age) if age > max_age_ms => Err(Refusal::new(
                SNAPSHOT_STALE,
                format!("{age} ms old, limit is {max_age_ms} ms; take a new snapshot"),
            )),
            Some(_) => Ok(()),
        }
    }
}
