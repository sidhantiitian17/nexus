use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Write;
use std::mem;
use std::path::Path;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Deterministic SplitMix64 PRNG (zero external dependencies)
// ---------------------------------------------------------------------------
#[derive(Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn gen_range(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
    fn gen_bool(&mut self, num: usize, den: usize) -> bool {
        self.gen_range(den) < num
    }
    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.gen_range(i + 1);
            slice.swap(i, j);
        }
    }
}

// ---------------------------------------------------------------------------
// Note representation mirroring Nexus native/src/ledger.rs::Note fields
// used by Ledger::search (agent, scope, text)
// ---------------------------------------------------------------------------
#[derive(Clone)]
struct Note {
    seq: u64,
    agent: String,
    scope: String,
    text: String,
    // Ground-truth latent labels used ONLY for dataset generation & evaluation.
    // Never read by any retrieval index or query method.
    l2_idx: usize,
    facet_idx: usize,
}

impl Note {
    fn flat_doc(&self) -> String {
        format!("{} {} {}", self.agent, self.scope, self.text)
    }
    fn to_jsonl_line(&self) -> String {
        // Mirror realistic Nexus ledger.jsonl entry shape for storage comparison
        format!(
            "{{\"seq\":{},\"ts\":{},\"kind\":\"FACT\",\"agent\":\"{}\",\"scope\":\"{}\",\"text\":\"{}\"}}",
            self.seq,
            1_766_000_000 + self.seq,
            escape_json(&self.agent),
            escape_json(&self.scope),
            escape_json(&self.text)
        )
    }
}

#[derive(Clone)]
struct Query {
    qid: String,
    stratum: &'static str,
    text: String,
    relevant: Vec<u64>, // seq IDs (exact 5 primary relevant docs)
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn json_str_array(items: &[u64]) -> String {
    let inner: Vec<String> = items.iter().map(|v| v.to_string()).collect();
    format!("[{}]", inner.join(","))
}

// ---------------------------------------------------------------------------
// Frozen synthetic public hierarchy generator (no external data / downloads)
// ---------------------------------------------------------------------------
struct DomainSpec {
    slug: &'static str,
    terms: &'static [&'static str],
    subdomains: &'static [(&'static str, &'static [&'static str])],
}

const DOMAINS: &[DomainSpec] = &[
    DomainSpec {
        slug: "systems",
        terms: &[
            "kernel", "runtime", "daemon", "syscall", "process", "thread",
        ],
        subdomains: &[
            ("memory", &["allocator", "arena", "paging", "slab", "heap"]),
            (
                "storage",
                &["journal", "extent", "sector", "inode", "fsync"],
            ),
            (
                "network",
                &["socket", "epoll", "packet", "congestion", "mtu"],
            ),
            (
                "scheduler",
                &["runqueue", "preempt", "affinity", "cgroup", "slice"],
            ),
            ("ipc", &["pipe", "futex", "shm", "mailbox", "ringbuf"]),
            ("boot", &["firmware", "initrd", "loader", "acpi", "uefi"]),
        ],
    },
    DomainSpec {
        slug: "security",
        terms: &[
            "threat",
            "audit",
            "sandbox",
            "privilege",
            "attest",
            "cipher",
        ],
        subdomains: &[
            ("auth", &["oidc", "saml", "passkey", "mfa", "session"]),
            ("crypto", &["ed25519", "hkdf", "chacha", "nonce", "x509"]),
            (
                "isolation",
                &["seccomp", "landlock", "netns", "pledge", "chroot"],
            ),
            (
                "supplychain",
                &["sbom", "provenance", "sigstore", "repro", "attestation"],
            ),
            ("iam", &["rbac", "abac", "delegation", "principal", "grant"]),
            (
                "detection",
                &["anomaly", "beacon", "exfil", "telemetry", "canary"],
            ),
        ],
    },
    DomainSpec {
        slug: "web",
        terms: &["browser", "dom", "origin", "viewport", "paint", "script"],
        subdomains: &[
            ("layout", &["flexbox", "grid", "reflow", "sticky", "margin"]),
            (
                "rendering",
                &["compositor", "raster", "shader", "layer", "vsync"],
            ),
            (
                "accessibility",
                &["aria", "focus", "tabindex", "landmark", "contrast"],
            ),
            ("http", &["header", "etag", "cookie", "cors", "h2push"]),
            (
                "storageapi",
                &["indexeddb", "localstore", "cacheapi", "quota", "opfs"],
            ),
            (
                "workers",
                &[
                    "serviceworker",
                    "sharedworker",
                    "worklet",
                    "offscreen",
                    "wasm",
                ],
            ),
        ],
    },
    DomainSpec {
        slug: "data",
        terms: &["dataset", "column", "query", "catalog", "shard", "batch"],
        subdomains: &[
            (
                "sql",
                &["planner", "join", "predicate", "subquery", "aggregate"],
            ),
            (
                "warehouse",
                &["parquet", "iceberg", "compaction", "partition", "lineage"],
            ),
            (
                "streaming",
                &["watermark", "backpressure", "offset", "consumer", "broker"],
            ),
            (
                "indexing",
                &["btree", "inverted", "posting", "bloom", "roaring"],
            ),
            (
                "graph",
                &["adjacency", "traversal", "pagerank", "edge", "motif"],
            ),
            (
                "governance",
                &[
                    "retention",
                    "masking",
                    "steward",
                    "classification",
                    "consent",
                ],
            ),
        ],
    },
    DomainSpec {
        slug: "finance",
        terms: &[
            "settlement",
            "margin",
            "liquidity",
            "clearing",
            "yield",
            "pricing",
        ],
        subdomains: &[
            (
                "equities",
                &["ticker", "dividend", "float", "earnings", "split"],
            ),
            (
                "fixedincome",
                &["coupon", "duration", "convexity", "treasury", "spread"],
            ),
            (
                "derivatives",
                &["gamma", "vega", "strike", "expiry", "basis"],
            ),
            ("risk", &["var", "drawdown", "exposure", "hedge", "stress"]),
            ("execution", &["slippage", "twap", "vwap", "fill", "venue"]),
            (
                "accounting",
                &[
                    "reconcile",
                    "accrual",
                    "amortize",
                    "postingref",
                    "audittrail",
                ],
            ),
        ],
    },
    DomainSpec {
        slug: "science",
        terms: &[
            "experiment",
            "hypothesis",
            "sample",
            "control",
            "assay",
            "signal",
        ],
        subdomains: &[
            (
                "physics",
                &["phonon", "entangle", "cavity", "spectrometer", "lattice"],
            ),
            (
                "biology",
                &["ribosome", "allele", "mitosis", "transcript", "enzyme"],
            ),
            (
                "chemistry",
                &["catalyst", "isomer", "titration", "reagent", "solvent"],
            ),
            (
                "materials",
                &["alloy", "perovskite", "anneal", "tensile", "ceramic"],
            ),
            (
                "climate",
                &["albedo", "aerosol", "upwelling", "permafrost", "radiative"],
            ),
            (
                "astronomy",
                &["exoplanet", "parallax", "redshift", "nebula", "pulsar"],
            ),
        ],
    },
];

// Ambiguous polysemous terms deliberately shared across ALL 6 domains
const SHARED_AMBIGUOUS: &[&str] = &[
    "window",
    "buffer",
    "token",
    "lease",
    "snapshot",
    "ledger",
    "policy",
    "index",
    "frame",
    "bucket",
    "checkpoint",
    "pipeline",
    "cursor",
    "quorum",
    "vector",
    "channel",
    "schema",
    "manifest",
];

// Distinct facet adjectives and nouns (combined per leaf/facet for crisp targets)
const FACET_ADJS: &[&str] = &[
    "adaptive",
    "bounded",
    "deferred",
    "eager",
    "guarded",
    "hashed",
    "idempotent",
    "jittered",
    "layered",
    "monotonic",
    "nested",
    "ordinal",
    "pinned",
    "queued",
    "reentrant",
    "sparse",
    "tiered",
    "unbounded",
    "verified",
    "weighted",
    "zeroed",
    "atomic",
    "batched",
    "compact",
];

const FACET_NOUNS: &[&str] = &[
    "reclaim",
    "eviction",
    "fallback",
    "handoff",
    "coalesce",
    "throttle",
    "rotation",
    "mirror",
    "fencing",
    "backfill",
    "drain",
    "probe",
    "barrier",
    "rollup",
    "splitmerge",
    "pinning",
    "routing",
    "pruning",
    "scrub",
    "anchor",
    "replay",
    "quiesce",
    "seal",
    "trim",
];

const LEAF_PREFIXES: &[&str] = &[
    "core", "edge", "fast", "safe", "sync", "lazy", "bulk", "cold", "warm", "live",
];

const AGENTS: &[&str] = &[
    "agent-a", "agent-b", "agent-c", "agent-d", "agent-e", "agent-f", "agent-g", "agent-h",
];

const NOTE_FRAMES: &[&str] = &[
    "Observed during verification:",
    "Measured behavior:",
    "Reproduced issue:",
    "Audit finding:",
    "Field note:",
    "Regression check:",
    "Runtime observation:",
    "Baseline check:",
];

fn generate_dataset(
    docs_per_leaf: usize,
    corpus_seed: u64,
    query_seed: u64,
) -> (Vec<Note>, Vec<Query>) {
    let mut rng = Rng::new(corpus_seed);
    let mut notes = Vec::new();
    let mut seq = 1u64;

    let facets_per_leaf = 4usize;
    let docs_per_facet = docs_per_leaf / facets_per_leaf;

    // Precompute deterministic distinct descriptive attributes per (l0, l1, l2)
    // and per (l0, l1, l2, facet)
    let mut leaf_meta: Vec<(
        String,
        String,
        String,
        Vec<(String, String, String, String)>,
    )> = Vec::new();
    // tuple: (l2_slug, l2_term_a, l2_term_b, facets[(adj, noun, sym_term, shared_ambig)])

    for (l0_i, dom) in DOMAINS.iter().enumerate() {
        for (l1_i, (_sub_slug, sub_terms)) in dom.subdomains.iter().enumerate() {
            for l2_i in 0..5usize {
                let global_leaf = l0_i * 30 + l1_i * 5 + l2_i;
                let l2_slug = format!(
                    "{}-{}",
                    LEAF_PREFIXES[(global_leaf + l2_i) % LEAF_PREFIXES.len()],
                    sub_terms[l2_i]
                );
                let l2_term_a = format!("k{:03}a", global_leaf);
                let l2_term_b = format!(
                    "{}mod{}",
                    LEAF_PREFIXES[global_leaf % LEAF_PREFIXES.len()],
                    l2_i + 1
                );
                let mut facets = Vec::new();
                for f_i in 0..facets_per_leaf {
                    let fid = global_leaf * facets_per_leaf + f_i;
                    let adj = FACET_ADJS[fid % FACET_ADJS.len()].to_string();
                    let noun =
                        FACET_NOUNS[(fid * 7 + l0_i * 3 + l1_i) % FACET_NOUNS.len()].to_string();
                    // Unique domain-free facet code so multi-term & cross-level queries test semantics cleanly
                    let sym = format!("spec{:02}{}", fid % 97, (b'a' + (f_i as u8)) as char);
                    let ambig = SHARED_AMBIGUOUS[(global_leaf + f_i * 5) % SHARED_AMBIGUOUS.len()]
                        .to_string();
                    facets.push((adj, noun, sym, ambig));
                }
                leaf_meta.push((l2_slug, l2_term_a, l2_term_b, facets));
            }
        }
    }

    // Build corpus notes
    for (l0_i, dom) in DOMAINS.iter().enumerate() {
        for (l1_i, (sub_slug, sub_terms)) in dom.subdomains.iter().enumerate() {
            for l2_i in 0..5usize {
                let global_leaf = l0_i * 30 + l1_i * 5 + l2_i;
                let (l2_slug, l2_term_a, l2_term_b, facets) = &leaf_meta[global_leaf];
                for f_i in 0..facets_per_leaf {
                    let (adj, noun, sym, ambig) = &facets[f_i];
                    for d_i in 0..docs_per_facet {
                        let frame = NOTE_FRAMES[rng.gen_range(NOTE_FRAMES.len())];
                        let agent = AGENTS[(seq as usize) % AGENTS.len()].to_string();
                        let scope = format!(
                            "https://kb.example.org/{}/{}/{}/n-{:05}",
                            dom.slug, sub_slug, l2_slug, seq
                        );

                        let dom_term = dom.terms[rng.gen_range(dom.terms.len())];
                        let sub_term = sub_terms[rng.gen_range(sub_terms.len())];
                        let extra_ambig = SHARED_AMBIGUOUS[rng.gen_range(SHARED_AMBIGUOUS.len())];

                        // 50% of notes omit the L0 word from body text (it lives only in scope URL)
                        let include_dom_in_text = rng.gen_bool(1, 2);
                        // 30% of notes include a distractor token from another domain
                        let other_dom_idx =
                            (l0_i + 1 + rng.gen_range(DOMAINS.len() - 1)) % DOMAINS.len();
                        let noise_term = if rng.gen_bool(3, 10) {
                            let od = &DOMAINS[other_dom_idx];
                            od.terms[rng.gen_range(od.terms.len())]
                        } else {
                            ""
                        };
                        // Variant wording so notes aren't identical clones
                        let outcome = match d_i % 5 {
                            0 => "under steady load with zero regressions",
                            1 => "after retry reset across active shards",
                            2 => "during peak contention window checks",
                            3 => "when fallback path remained inactive",
                            _ => "following cold restart validation",
                        };

                        let mut parts = Vec::with_capacity(14);
                        parts.push(frame.to_string());
                        if include_dom_in_text {
                            parts.push(dom_term.to_string());
                        }
                        parts.push(sub_term.to_string());
                        parts.push(format!("{adj} {noun}"));
                        parts.push(ambig.clone());
                        parts.push(sym.clone());
                        parts.push(l2_term_a.clone());
                        parts.push(l2_term_b.clone());
                        parts.push(format!("with {extra_ambig}"));
                        if !noise_term.is_empty() {
                            parts.push(format!("near {noise_term}"));
                        }
                        parts.push(outcome.to_string());
                        // Add a deterministic minor sibling/facet hint so same-leaf docs share overlap
                        let text = parts.join(" ");

                        notes.push(Note {
                            seq,
                            agent,
                            scope,
                            text,
                            l2_idx: global_leaf,
                            facet_idx: f_i,
                        });
                        seq += 1;
                    }
                }
            }
        }
    }

    // Build lookup index of ground-truth relevant docs per (global_leaf, facet_idx)
    let mut by_leaf_facet: HashMap<(usize, usize), Vec<u64>> = HashMap::new();
    for n in &notes {
        by_leaf_facet
            .entry((n.l2_idx, n.facet_idx))
            .or_default()
            .push(n.seq);
    }

    // Generate 180 frozen held-out queries (1 per L2 leaf, 45 per stratum)
    // using a completely disjoint RNG seed.
    let mut qrng = Rng::new(query_seed);
    let mut leaf_order: Vec<usize> = (0..180usize).collect();
    qrng.shuffle(&mut leaf_order);

    let mut queries = Vec::with_capacity(180);
    for (pos, &global_leaf) in leaf_order.iter().enumerate() {
        let l0_i = global_leaf / 30;
        let l1_local = (global_leaf % 30) / 5;
        let dom = &DOMAINS[l0_i];
        let (sub_slug, sub_terms) = dom.subdomains[l1_local];
        let (_l2_slug, l2_term_a, l2_term_b, facets) = &leaf_meta[global_leaf];

        let target_facet = qrng.gen_range(facets_per_leaf);
        let (adj, noun, sym, ambig) = &facets[target_facet];
        // Exactly up to 5 primary relevant docs for Recall@5 = 1.0 achievability
        let mut rel = by_leaf_facet
            .get(&(global_leaf, target_facet))
            .cloned()
            .unwrap_or_default();
        if rel.len() > 5 {
            rel.truncate(5);
        }

        let (stratum, qtext) = match pos % 4 {
            0 => {
                // phrase_exact: exact 2-word phrase present verbatim in target notes
                ("phrase_exact", format!("{adj} {noun}"))
            }
            1 => {
                // leaf_specific: multi-term reordered query (no verbatim phrase copy)
                (
                    "leaf_specific",
                    format!("{noun} {l2_term_b} {l2_term_a} {adj}"),
                )
            }
            2 => {
                // branch_ambiguous: coarse/sub domain context + shared polysemous term + facet noun
                // Notice: domain slug & sub_slug resolve ambiguity across 6 domains!
                let dom_word = if qrng.gen_bool(1, 2) {
                    dom.slug
                } else {
                    dom.terms[qrng.gen_range(dom.terms.len())]
                };
                let sub_word = if qrng.gen_bool(1, 2) {
                    sub_slug
                } else {
                    sub_terms[qrng.gen_range(sub_terms.len())]
                };
                (
                    "branch_ambiguous",
                    format!("{dom_word} {sub_word} {ambig} {noun}"),
                )
            }
            _ => {
                // cross_level: L0 domain slug + L1 sub_slug + facet code + adj (50% of targets omit L0 from body)
                (
                    "cross_level",
                    format!("{} {} {sym} {adj}", dom.slug, sub_slug),
                )
            }
        };

        queries.push(Query {
            qid: format!("q{:03}", pos + 1),
            stratum,
            text: qtext,
            relevant: rel,
        });
    }

    (notes, queries)
}

// ---------------------------------------------------------------------------
// Tokenization & URL hierarchy parser (no ground-truth leakage!)
// ---------------------------------------------------------------------------
// Matches Nexus native/src/docgen.rs:495-501 verbatim
fn tokenize_docgen(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() > 1)
        .map(|t| t.to_string())
        .collect()
}

// Extracts (l0, l1, l2) path tokens strictly from canonical scope URL
fn parse_scope_hierarchy(scope: &str) -> (String, String, String) {
    let without_scheme = scope
        .strip_prefix("https://")
        .or_else(|| scope.strip_prefix("http://"))
        .unwrap_or(scope);
    let path_start = without_scheme.find('/').unwrap_or(without_scheme.len());
    let path = &without_scheme[path_start..];
    let mut segs = path.split('/').filter(|s| !s.is_empty());
    let l0 = segs.next().unwrap_or("_root").to_ascii_lowercase();
    let l1 = segs.next().unwrap_or("_none").to_ascii_lowercase();
    let l2 = segs.next().unwrap_or("_leaf").to_ascii_lowercase();
    (l0, l1, l2)
}

fn mem_vec_string(v: &[String]) -> usize {
    mem::size_of_val(v) + v.iter().map(|s| s.capacity()).sum::<usize>()
}

// ---------------------------------------------------------------------------
// Method 1: Standalone reimplementation of Nexus Ledger::search (native/src/ledger.rs:889-899)
// ---------------------------------------------------------------------------
struct LedgerSearchIndex {
    notes: Vec<(u64, String, String, String)>, // (seq, agent, scope, text)
}

impl LedgerSearchIndex {
    fn build(notes: &[Note]) -> Self {
        Self {
            notes: notes
                .iter()
                .map(|n| (n.seq, n.agent.clone(), n.scope.clone(), n.text.clone()))
                .collect(),
        }
    }
    fn search_topk(&self, query: &str, k: usize) -> Vec<u64> {
        let q = query.to_ascii_lowercase();
        let mut out = Vec::with_capacity(k);
        for (seq, agent, scope, text) in &self.notes {
            if agent.to_ascii_lowercase().contains(&q)
                || scope.to_ascii_lowercase().contains(&q)
                || text.to_ascii_lowercase().contains(&q)
            {
                out.push(*seq);
                if out.len() == k {
                    break;
                }
            }
        }
        out
    }
    fn heap_bytes(&self) -> usize {
        self.notes.capacity() * mem::size_of::<(u64, String, String, String)>()
            + self
                .notes
                .iter()
                .map(|(_, a, s, t)| a.capacity() + s.capacity() + t.capacity())
                .sum::<usize>()
    }
    fn storage_bytes(&self) -> usize {
        // Ledger::search has zero auxiliary index; uses ledger.jsonl itself
        0
    }
}

// ---------------------------------------------------------------------------
// Method 2: Standalone reimplementation of Nexus RagIndex flat TF-IDF (native/src/docgen.rs:495-550)
// ---------------------------------------------------------------------------
struct FlatTfIdfIndex {
    seqs: Vec<u64>,
    postings: HashMap<String, Vec<(u32, u32)>>,
    doc_len: Vec<f64>,
}

impl FlatTfIdfIndex {
    fn build(notes: &[Note]) -> Self {
        let mut seqs = Vec::with_capacity(notes.len());
        let mut postings: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        let mut doc_len = Vec::with_capacity(notes.len());
        for (i, n) in notes.iter().enumerate() {
            seqs.push(n.seq);
            let toks = tokenize_docgen(&n.flat_doc());
            doc_len.push(toks.len().max(1) as f64);
            let mut tf: HashMap<String, u32> = HashMap::new();
            for t in toks {
                *tf.entry(t).or_default() += 1;
            }
            for (t, c) in tf {
                postings.entry(t).or_default().push((i as u32, c));
            }
        }
        Self {
            seqs,
            postings,
            doc_len,
        }
    }
    fn search_topk(&self, query: &str, k: usize) -> Vec<u64> {
        let n = self.seqs.len() as f64;
        let mut scores: HashMap<u32, f64> = HashMap::new();
        for term in tokenize_docgen(query) {
            if let Some(list) = self.postings.get(&term) {
                let idf = (1.0 + n / list.len() as f64).ln();
                for &(doc, tf) in list {
                    *scores.entry(doc).or_default() +=
                        (1.0 + (tf as f64).ln()) * idf / self.doc_len[doc as usize].sqrt();
                }
            }
        }
        top_k_from_scores(&scores, &self.seqs, k)
    }
    fn heap_bytes(&self) -> usize {
        self.seqs.capacity() * mem::size_of::<u64>()
            + self.doc_len.capacity() * mem::size_of::<f64>()
            + postings_heap_bytes(&self.postings)
    }
    fn storage_bytes(&self) -> usize {
        // Compact binary estimate: 4B term count + per-term (2B len + term + 4B df + 8B*df) + 8B*N doc_len + 8B*N seq
        4 + self.seqs.len() * 16 + postings_disk_bytes(&self.postings)
    }
}

// ---------------------------------------------------------------------------
// Method 3: Strong flat lexical baseline (Okapi BM25, k1=1.2, b=0.75)
// ---------------------------------------------------------------------------
struct FlatBm25Index {
    seqs: Vec<u64>,
    postings: HashMap<String, Vec<(u32, u32)>>,
    doc_len: Vec<u32>,
    avgdl: f64,
}

impl FlatBm25Index {
    fn build(notes: &[Note]) -> Self {
        let mut seqs = Vec::with_capacity(notes.len());
        let mut postings: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        let mut doc_len = Vec::with_capacity(notes.len());
        let mut total_len = 0u64;
        for (i, n) in notes.iter().enumerate() {
            seqs.push(n.seq);
            let toks = tokenize_docgen(&n.flat_doc());
            let dl = toks.len().max(1) as u32;
            doc_len.push(dl);
            total_len += dl as u64;
            let mut tf: HashMap<String, u32> = HashMap::new();
            for t in toks {
                *tf.entry(t).or_default() += 1;
            }
            for (t, c) in tf {
                postings.entry(t).or_default().push((i as u32, c));
            }
        }
        let avgdl = (total_len as f64) / (notes.len().max(1) as f64);
        Self {
            seqs,
            postings,
            doc_len,
            avgdl,
        }
    }
    fn search_topk(&self, query: &str, k: usize) -> Vec<u64> {
        let n = self.seqs.len() as f64;
        let k1 = 1.2f64;
        let b = 0.75f64;
        let mut scores: HashMap<u32, f64> = HashMap::new();
        for term in tokenize_docgen(query) {
            if let Some(list) = self.postings.get(&term) {
                let df = list.len() as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
                for &(doc, tf) in list {
                    let tf_f = tf as f64;
                    let dl = self.doc_len[doc as usize] as f64;
                    let denom = tf_f + k1 * (1.0 - b + b * dl / self.avgdl);
                    *scores.entry(doc).or_default() += idf * (tf_f * (k1 + 1.0)) / denom;
                }
            }
        }
        top_k_from_scores(&scores, &self.seqs, k)
    }
    fn heap_bytes(&self) -> usize {
        self.seqs.capacity() * mem::size_of::<u64>()
            + self.doc_len.capacity() * mem::size_of::<u32>()
            + postings_heap_bytes(&self.postings)
    }
    fn storage_bytes(&self) -> usize {
        12 + self.seqs.len() * 12 + postings_disk_bytes(&self.postings)
    }
}

// ---------------------------------------------------------------------------
// Method 4: Hierarchical lexical (field-weighted multi-level BM25, full scan)
// Uses ONLY scope URL path segments (L0, L1, L2) and note text.
// Fixed a priori weights (no tuning on held-out queries!).
// ---------------------------------------------------------------------------
struct HierLexicalIndex {
    seqs: Vec<u64>,
    text_postings: HashMap<String, Vec<(u32, u32)>>,
    l0_postings: HashMap<String, Vec<u32>>,
    l1_postings: HashMap<String, Vec<u32>>,
    l2_postings: HashMap<String, Vec<u32>>,
    text_len: Vec<u32>,
    avgdl: f64,
}

impl HierLexicalIndex {
    fn build(notes: &[Note]) -> Self {
        let mut seqs = Vec::with_capacity(notes.len());
        let mut text_postings: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        let mut l0_postings: HashMap<String, Vec<u32>> = HashMap::new();
        let mut l1_postings: HashMap<String, Vec<u32>> = HashMap::new();
        let mut l2_postings: HashMap<String, Vec<u32>> = HashMap::new();
        let mut text_len = Vec::with_capacity(notes.len());
        let mut total_len = 0u64;

        for (i, n) in notes.iter().enumerate() {
            let doc_id = i as u32;
            seqs.push(n.seq);
            let (l0, l1, l2) = parse_scope_hierarchy(&n.scope);
            for tok in tokenize_docgen(&l0) {
                l0_postings.entry(tok).or_default().push(doc_id);
            }
            for tok in tokenize_docgen(&l1) {
                l1_postings.entry(tok).or_default().push(doc_id);
            }
            for tok in tokenize_docgen(&l2) {
                l2_postings.entry(tok).or_default().push(doc_id);
            }
            let toks = tokenize_docgen(&n.text);
            let dl = toks.len().max(1) as u32;
            text_len.push(dl);
            total_len += dl as u64;
            let mut tf: HashMap<String, u32> = HashMap::new();
            for t in toks {
                *tf.entry(t).or_default() += 1;
            }
            for (t, c) in tf {
                text_postings.entry(t).or_default().push((doc_id, c));
            }
        }
        let avgdl = (total_len as f64) / (notes.len().max(1) as f64);
        Self {
            seqs,
            text_postings,
            l0_postings,
            l1_postings,
            l2_postings,
            text_len,
            avgdl,
        }
    }
    fn search_topk(&self, query: &str, k: usize) -> Vec<u64> {
        let n = self.seqs.len() as f64;
        let k1 = 1.2f64;
        let b = 0.75f64;
        // Fixed a priori field weights (zero tuning on held-out queries)
        const W_TEXT: f64 = 1.0;
        const W_L0: f64 = 0.45;
        const W_L1: f64 = 0.65;
        const W_L2: f64 = 0.55;

        let qterms = tokenize_docgen(query);
        let mut scores: HashMap<u32, f64> = HashMap::new();
        for term in &qterms {
            if let Some(list) = self.text_postings.get(term) {
                let df = list.len() as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
                for &(doc, tf) in list {
                    let tf_f = tf as f64;
                    let dl = self.text_len[doc as usize] as f64;
                    let denom = tf_f + k1 * (1.0 - b + b * dl / self.avgdl);
                    *scores.entry(doc).or_default() += W_TEXT * idf * (tf_f * (k1 + 1.0)) / denom;
                }
            }
            if let Some(list) = self.l0_postings.get(term) {
                let df = list.len() as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.1);
                for &doc in list {
                    *scores.entry(doc).or_default() += W_L0 * idf;
                }
            }
            if let Some(list) = self.l1_postings.get(term) {
                let df = list.len() as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.1);
                for &doc in list {
                    *scores.entry(doc).or_default() += W_L1 * idf;
                }
            }
            if let Some(list) = self.l2_postings.get(term) {
                let df = list.len() as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.1);
                for &doc in list {
                    *scores.entry(doc).or_default() += W_L2 * idf;
                }
            }
        }
        top_k_from_scores(&scores, &self.seqs, k)
    }
    fn heap_bytes(&self) -> usize {
        self.seqs.capacity() * mem::size_of::<u64>()
            + self.text_len.capacity() * mem::size_of::<u32>()
            + postings_heap_bytes(&self.text_postings)
            + list_map_heap_bytes(&self.l0_postings)
            + list_map_heap_bytes(&self.l1_postings)
            + list_map_heap_bytes(&self.l2_postings)
    }
    fn storage_bytes(&self) -> usize {
        16 + self.seqs.len() * 12
            + postings_disk_bytes(&self.text_postings)
            + list_map_disk_bytes(&self.l0_postings)
            + list_map_disk_bytes(&self.l1_postings)
            + list_map_disk_bytes(&self.l2_postings)
    }
}

// ---------------------------------------------------------------------------
// Method 5: Rust hierarchical candidate (2-stage coarse-to-fine routed index)
// Partitions notes strictly by (L0, L1) from scope URL path (no leakage).
// Stage 1 scores compact branch summaries (L0+L1+body centroids) and routes
// to top-B branches (B=6 out of 36). Stage 2 runs local multi-scale BM25
// strictly inside the selected branches.
// Also reused with shuffled bucket assignment for shuffled_hier_control.
// ---------------------------------------------------------------------------
struct BranchBucket {
    l0_tokens: HashSet<String>,
    l1_tokens: HashSet<String>,
    postings: HashMap<String, Vec<(u32, u32)>>, // local_idx -> tf
    l2_postings: HashMap<String, Vec<u32>>,
    seqs: Vec<u64>,
    doc_len: Vec<u32>,
    avgdl: f64,
}

struct RustHierCandidateIndex {
    buckets: Vec<BranchBucket>,
    // Inverted index from term -> (bucket_id, doc_freq_in_bucket) for Stage-1 routing
    branch_postings: HashMap<String, Vec<(u32, u32)>>,
    // Exact scope-token -> bucket_id boost map
    branch_l0_postings: HashMap<String, Vec<u32>>,
    branch_l1_postings: HashMap<String, Vec<u32>>,
    branch_beam: usize,
    total_docs: usize,
}

impl RustHierCandidateIndex {
    fn build(notes: &[Note], branch_beam: usize, shuffle_seed: Option<u64>) -> Self {
        let mut key_to_bucket: BTreeMap<(String, String), usize> = BTreeMap::new();
        let mut raw_keys: Vec<(String, String)> = Vec::with_capacity(notes.len());
        for n in notes {
            let (l0, l1, _l2) = parse_scope_hierarchy(&n.scope);
            let key = (l0, l1);
            if !key_to_bucket.contains_key(&key) {
                let id = key_to_bucket.len();
                key_to_bucket.insert(key.clone(), id);
            }
            raw_keys.push(key);
        }
        let n_buckets = key_to_bucket.len();
        let mut assigned: Vec<usize> = raw_keys.iter().map(|k| key_to_bucket[k]).collect();

        // For shuffled_hier_control: permute bucket assignments deterministically
        if let Some(seed) = shuffle_seed {
            let mut rng = Rng::new(seed);
            rng.shuffle(&mut assigned);
        }

        let mut bucket_docs: Vec<Vec<(usize, &Note)>> = vec![Vec::new(); n_buckets];
        for (i, n) in notes.iter().enumerate() {
            bucket_docs[assigned[i]].push((i, n));
        }

        let mut buckets = Vec::with_capacity(n_buckets);
        let mut branch_postings: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        let mut branch_l0_postings: HashMap<String, Vec<u32>> = HashMap::new();
        let mut branch_l1_postings: HashMap<String, Vec<u32>> = HashMap::new();

        for (b_id, docs) in bucket_docs.into_iter().enumerate() {
            let mut l0_tokens = HashSet::new();
            let mut l1_tokens = HashSet::new();
            let mut postings: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
            let mut l2_postings: HashMap<String, Vec<u32>> = HashMap::new();
            let mut seqs = Vec::with_capacity(docs.len());
            let mut doc_len = Vec::with_capacity(docs.len());
            let mut total_len = 0u64;

            for (local_i, (_orig_i, n)) in docs.iter().enumerate() {
                let local_id = local_i as u32;
                seqs.push(n.seq);
                // If shuffled, store the *assigned* bucket's scope token only if real,
                // actually keep note's own scope parsed tokens when real (and for shuffled
                // control, bucket routing is randomized so we still index l0/l1 from real
                // notes inside bucket -> exact structural ablation).
                let (l0, l1, l2) = parse_scope_hierarchy(&n.scope);
                if shuffle_seed.is_none() {
                    for tok in tokenize_docgen(&l0) {
                        l0_tokens.insert(tok);
                    }
                    for tok in tokenize_docgen(&l1) {
                        l1_tokens.insert(tok);
                    }
                }
                for tok in tokenize_docgen(&l2) {
                    l2_postings.entry(tok).or_default().push(local_id);
                }
                let toks = tokenize_docgen(&n.text);
                let dl = toks.len().max(1) as u32;
                doc_len.push(dl);
                total_len += dl as u64;
                let mut tf: HashMap<String, u32> = HashMap::new();
                for t in toks {
                    *tf.entry(t).or_default() += 1;
                }
                for (t, c) in tf {
                    postings.entry(t).or_default().push((local_id, c));
                }
            }
            for t in &l0_tokens {
                branch_l0_postings
                    .entry(t.clone())
                    .or_default()
                    .push(b_id as u32);
            }
            for t in &l1_tokens {
                branch_l1_postings
                    .entry(t.clone())
                    .or_default()
                    .push(b_id as u32);
            }
            for (t, plist) in &postings {
                branch_postings
                    .entry(t.clone())
                    .or_default()
                    .push((b_id as u32, plist.len() as u32));
            }
            let avgdl = (total_len as f64) / (seqs.len().max(1) as f64);
            buckets.push(BranchBucket {
                l0_tokens,
                l1_tokens,
                postings,
                l2_postings,
                seqs,
                doc_len,
                avgdl,
            });
        }

        Self {
            buckets,
            branch_postings,
            branch_l0_postings,
            branch_l1_postings,
            branch_beam,
            total_docs: notes.len(),
        }
    }

    fn search_topk(&self, query: &str, k: usize) -> Vec<u64> {
        let qterms = tokenize_docgen(query);
        let n_buckets = self.buckets.len() as f64;
        // Stage 1: Coarse-to-fine branch routing over (L0, L1) summaries
        let mut b_scores: HashMap<u32, f64> = HashMap::new();
        for term in &qterms {
            if let Some(list) = self.branch_l0_postings.get(term) {
                let idf = ((n_buckets + 1.0) / (list.len() as f64 + 0.5))
                    .ln()
                    .max(0.1);
                for &bid in list {
                    *b_scores.entry(bid).or_default() += 2.0 * idf;
                }
            }
            if let Some(list) = self.branch_l1_postings.get(term) {
                let idf = ((n_buckets + 1.0) / (list.len() as f64 + 0.5))
                    .ln()
                    .max(0.1);
                for &bid in list {
                    *b_scores.entry(bid).or_default() += 3.0 * idf;
                }
            }
            if let Some(list) = self.branch_postings.get(term) {
                let idf = ((n_buckets + 1.0) / (list.len() as f64 + 0.5))
                    .ln()
                    .max(0.1);
                for &(bid, df_in_b) in list {
                    *b_scores.entry(bid).or_default() += idf * (1.0 + (df_in_b as f64).ln());
                }
            }
        }

        let mut ranked_branches: Vec<(u32, f64)> = b_scores.into_iter().collect();
        ranked_branches.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        ranked_branches.truncate(self.branch_beam);

        // Stage 2: Fine multi-scale BM25 inside top-B candidate branches
        let k1 = 1.2f64;
        let b = 0.75f64;
        let mut candidates: Vec<(u64, f64)> = Vec::new();
        let n_total = self.total_docs as f64;

        for (bid, branch_score) in ranked_branches {
            let bucket = &self.buckets[bid as usize];
            let mut l0_bonus = 0.0f64;
            let mut l1_bonus = 0.0f64;
            for term in &qterms {
                if bucket.l0_tokens.contains(term) {
                    l0_bonus += 0.35;
                }
                if bucket.l1_tokens.contains(term) {
                    l1_bonus += 0.55;
                }
            }
            let scale_prior = 0.05 * branch_score + l0_bonus + l1_bonus;

            let mut local_scores: HashMap<u32, f64> = HashMap::new();
            for term in &qterms {
                if let Some(list) = bucket.postings.get(term) {
                    // Use global bucket df if available for comparable IDF
                    let gdf = self
                        .branch_postings
                        .get(term)
                        .map(|bp| bp.iter().map(|&(_, c)| c as f64).sum::<f64>())
                        .unwrap_or(list.len() as f64);
                    let idf = ((n_total - gdf + 0.5) / (gdf + 0.5) + 1.0).ln().max(0.05);
                    for &(local_doc, tf) in list {
                        let tf_f = tf as f64;
                        let dl = bucket.doc_len[local_doc as usize] as f64;
                        let denom = tf_f + k1 * (1.0 - b + b * dl / bucket.avgdl);
                        *local_scores.entry(local_doc).or_default() +=
                            idf * (tf_f * (k1 + 1.0)) / denom;
                    }
                }
                if let Some(list) = bucket.l2_postings.get(term) {
                    for &local_doc in list {
                        *local_scores.entry(local_doc).or_default() += 0.55;
                    }
                }
            }
            for (local_doc, s) in local_scores {
                candidates.push((bucket.seqs[local_doc as usize], s + scale_prior));
            }
        }

        candidates.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        candidates.truncate(k);
        candidates.into_iter().map(|(seq, _)| seq).collect()
    }

    fn heap_bytes(&self) -> usize {
        let mut total = self.buckets.capacity() * mem::size_of::<BranchBucket>();
        for bk in &self.buckets {
            total += bk.seqs.capacity() * mem::size_of::<u64>();
            total += bk.doc_len.capacity() * mem::size_of::<u32>();
            total += postings_heap_bytes(&bk.postings);
            total += list_map_heap_bytes(&bk.l2_postings);
            total += bk.l0_tokens.capacity() * (mem::size_of::<String>() + 8)
                + bk.l0_tokens.iter().map(|s| s.capacity()).sum::<usize>();
            total += bk.l1_tokens.capacity() * (mem::size_of::<String>() + 8)
                + bk.l1_tokens.iter().map(|s| s.capacity()).sum::<usize>();
        }
        total += postings_heap_bytes(&self.branch_postings);
        total += list_map_heap_bytes(&self.branch_l0_postings);
        total += list_map_heap_bytes(&self.branch_l1_postings);
        total
    }

    fn storage_bytes(&self) -> usize {
        let mut total = 16;
        for bk in &self.buckets {
            total += 16 + bk.seqs.len() * 12;
            total += postings_disk_bytes(&bk.postings);
            total += list_map_disk_bytes(&bk.l2_postings);
            total += bk.l0_tokens.iter().map(|s| 2 + s.len()).sum::<usize>();
            total += bk.l1_tokens.iter().map(|s| 2 + s.len()).sum::<usize>();
        }
        total += postings_disk_bytes(&self.branch_postings);
        total += list_map_disk_bytes(&self.branch_l0_postings);
        total += list_map_disk_bytes(&self.branch_l1_postings);
        total
    }
}

// ---------------------------------------------------------------------------
// Method 6: Randomized control (deterministic uniform random top-k)
// ---------------------------------------------------------------------------
struct RandomControlIndex {
    seqs: Vec<u64>,
    seed: u64,
}

impl RandomControlIndex {
    fn build(notes: &[Note], seed: u64) -> Self {
        Self {
            seqs: notes.iter().map(|n| n.seq).collect(),
            seed,
        }
    }
    fn search_topk(&self, qidx: usize, k: usize) -> Vec<u64> {
        let mut rng = Rng::new(self.seed ^ ((qidx as u64 + 1).wrapping_mul(0x517cc1b727220a95)));
        let n = self.seqs.len();
        let mut picked = Vec::with_capacity(k);
        let mut seen = HashSet::with_capacity(k * 2);
        while picked.len() < k && seen.len() < n {
            let idx = rng.gen_range(n);
            if seen.insert(idx) {
                picked.push(self.seqs[idx]);
            }
        }
        picked
    }
    fn heap_bytes(&self) -> usize {
        self.seqs.capacity() * mem::size_of::<u64>()
    }
    fn storage_bytes(&self) -> usize {
        self.seqs.len() * 8
    }
}

// ---------------------------------------------------------------------------
// Scoring / accounting helpers
// ---------------------------------------------------------------------------
fn top_k_from_scores(scores: &HashMap<u32, f64>, seqs: &[u64], k: usize) -> Vec<u64> {
    let mut ranked: Vec<(u32, f64)> = scores.iter().map(|(&d, &s)| (d, s)).collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| seqs[a.0 as usize].cmp(&seqs[b.0 as usize]))
    });
    ranked.truncate(k);
    ranked.into_iter().map(|(d, _)| seqs[d as usize]).collect()
}

fn postings_heap_bytes(map: &HashMap<String, Vec<(u32, u32)>>) -> usize {
    // Include approximate HashMap bucket overhead (1.15 load factor + key/value size)
    let entry_sz = mem::size_of::<String>() + mem::size_of::<Vec<(u32, u32)>>() + 8;
    map.capacity() * entry_sz
        + map
            .iter()
            .map(|(k, v)| k.capacity() + v.capacity() * mem::size_of::<(u32, u32)>())
            .sum::<usize>()
}

fn list_map_heap_bytes(map: &HashMap<String, Vec<u32>>) -> usize {
    let entry_sz = mem::size_of::<String>() + mem::size_of::<Vec<u32>>() + 8;
    map.capacity() * entry_sz
        + map
            .iter()
            .map(|(k, v)| k.capacity() + v.capacity() * mem::size_of::<u32>())
            .sum::<usize>()
}

fn postings_disk_bytes(map: &HashMap<String, Vec<(u32, u32)>>) -> usize {
    map.iter().map(|(k, v)| 2 + k.len() + 4 + v.len() * 8).sum()
}

fn list_map_disk_bytes(map: &HashMap<String, Vec<u32>>) -> usize {
    map.iter().map(|(k, v)| 2 + k.len() + 4 + v.len() * 4).sum()
}

fn read_vm_rss_kb() -> u64 {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                if let Some(tok) = rest.split_whitespace().next() {
                    if let Ok(v) = tok.parse::<u64>() {
                        return v;
                    }
                }
            }
        }
    }
    0
}

// ---------------------------------------------------------------------------
// IR metrics: Recall@5, Recall@10, MRR@10, nDCG@10 (binary relevance)
// ---------------------------------------------------------------------------
struct QueryMetrics {
    recall5: f64,
    recall10: f64,
    mrr10: f64,
    ndcg10: f64,
    latency_us: f64,
}

fn eval_query(predicted: &[u64], relevant: &[u64], latency_us: f64) -> QueryMetrics {
    let rel_set: HashSet<u64> = relevant.iter().copied().collect();
    let n_rel = rel_set.len() as f64;

    let hits5 = predicted
        .iter()
        .take(5)
        .filter(|id| rel_set.contains(id))
        .count() as f64;
    let hits10 = predicted
        .iter()
        .take(10)
        .filter(|id| rel_set.contains(id))
        .count() as f64;
    let recall5 = if n_rel > 0.0 { hits5 / n_rel } else { 0.0 };
    let recall10 = if n_rel > 0.0 { hits10 / n_rel } else { 0.0 };

    let mut mrr10 = 0.0;
    let mut dcg10 = 0.0;
    for (rank0, id) in predicted.iter().take(10).enumerate() {
        if rel_set.contains(id) {
            if mrr10 == 0.0 {
                mrr10 = 1.0 / (rank0 as f64 + 1.0);
            }
            dcg10 += 1.0 / ((rank0 as f64 + 2.0).log2());
        }
    }
    let ideal_k = relevant.len().min(10);
    let mut idcg10 = 0.0;
    for r in 0..ideal_k {
        idcg10 += 1.0 / ((r as f64 + 2.0).log2());
    }
    let ndcg10 = if idcg10 > 0.0 { dcg10 / idcg10 } else { 0.0 };

    QueryMetrics {
        recall5,
        recall10,
        mrr10,
        ndcg10,
        latency_us,
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

struct MethodResult {
    name: &'static str,
    build_ms: f64,
    heap_bytes: usize,
    storage_bytes: usize,
    rss_kb_after: u64,
    per_query: Vec<QueryMetrics>,
    query_complexity: &'static str,
    build_complexity: &'static str,
    space_complexity: &'static str,
    notes: &'static str,
}

impl MethodResult {
    fn to_json(&self, include_per_query: bool) -> String {
        let n = self.per_query.len().max(1) as f64;
        let r5 = self.per_query.iter().map(|m| m.recall5).sum::<f64>() / n;
        let r10 = self.per_query.iter().map(|m| m.recall10).sum::<f64>() / n;
        let mrr = self.per_query.iter().map(|m| m.mrr10).sum::<f64>() / n;
        let ndcg = self.per_query.iter().map(|m| m.ndcg10).sum::<f64>() / n;
        let mut lats: Vec<f64> = self.per_query.iter().map(|m| m.latency_us).collect();
        lats.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mean_lat = lats.iter().sum::<f64>() / n;
        let p50 = percentile(&lats, 0.50);
        let p95 = percentile(&lats, 0.95);
        let p99 = percentile(&lats, 0.99);

        let pq_json = if include_per_query {
            let items: Vec<String> = self
                .per_query
                .iter()
                .map(|m| {
                    format!(
                        "[{:.4},{:.4},{:.4},{:.4},{:.2}]",
                        m.recall5, m.recall10, m.mrr10, m.ndcg10, m.latency_us
                    )
                })
                .collect();
            format!(",\"per_query_r5_r10_mrr_ndcg_us\":[{}]", items.join(","))
        } else {
            String::new()
        };

        format!(
            concat!(
                "{{\"method\":\"{}\",\"build_ms\":{:.4},\"heap_bytes\":{},\"storage_bytes\":{},",
                "\"rss_kb_after\":{},\"recall5\":{:.6},\"recall10\":{:.6},\"mrr10\":{:.6},",
                "\"ndcg10\":{:.6},\"lat_mean_us\":{:.3},\"lat_p50_us\":{:.3},\"lat_p95_us\":{:.3},",
                "\"lat_p99_us\":{:.3},\"build_complexity\":\"{}\",\"query_complexity\":\"{}\",",
                "\"space_complexity\":\"{}\",\"notes\":\"{}\"{}}}"
            ),
            self.name,
            self.build_ms,
            self.heap_bytes,
            self.storage_bytes,
            self.rss_kb_after,
            r5,
            r10,
            mrr,
            ndcg,
            mean_lat,
            p50,
            p95,
            p99,
            self.build_complexity,
            self.query_complexity,
            self.space_complexity,
            escape_json(self.notes),
            pq_json
        )
    }
}

// Run all methods once on (notes, queries); rotate method execution order per run_id
// to prevent systematic thermal/cache ordering bias.
fn run_suite(
    notes: &[Note],
    queries: &[Query],
    run_id: usize,
    include_per_query: bool,
) -> (usize, Vec<MethodResult>) {
    let raw_jsonl_bytes: usize = notes.iter().map(|n| n.to_jsonl_line().len() + 1).sum();
    let order = match run_id % 3 {
        0 => [0, 1, 2, 3, 4, 5, 6],
        1 => [4, 3, 2, 1, 0, 6, 5],
        _ => [2, 4, 0, 3, 1, 5, 6],
    };

    let mut results: Vec<(usize, MethodResult)> = Vec::new();
    let repeats_fast = 5usize; // average 5 warm repetitions for sub-50us query latency stability

    for &m in &order {
        let mr = match m {
            0 => {
                let t0 = Instant::now();
                let idx = LedgerSearchIndex::build(notes);
                let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rss = read_vm_rss_kb();
                let mut pq = Vec::with_capacity(queries.len());
                for q in queries {
                    let qt0 = Instant::now();
                    let pred = idx.search_topk(&q.text, 10);
                    let us = qt0.elapsed().as_secs_f64() * 1_000_000.0;
                    pq.push(eval_query(&pred, &q.relevant, us));
                }
                MethodResult {
                    name: "ledger_search_exact",
                    build_ms,
                    heap_bytes: idx.heap_bytes(),
                    storage_bytes: idx.storage_bytes(),
                    rss_kb_after: rss,
                    per_query: pq,
                    build_complexity: "O(N)",
                    query_complexity: "O(N * L)",
                    space_complexity: "O(N * L) (0 aux)",
                    notes: "Standalone reimplementation of native/src/ledger.rs:889-899 substring scan, unranked insertion order (early stop at k)",
                }
            }
            1 => {
                let t0 = Instant::now();
                let idx = FlatTfIdfIndex::build(notes);
                let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rss = read_vm_rss_kb();
                let mut pq = Vec::with_capacity(queries.len());
                for q in queries {
                    let mut pred = Vec::new();
                    let qt0 = Instant::now();
                    for _ in 0..repeats_fast {
                        pred = idx.search_topk(&q.text, 10);
                    }
                    let us = qt0.elapsed().as_secs_f64() * 1_000_000.0 / repeats_fast as f64;
                    pq.push(eval_query(&pred, &q.relevant, us));
                }
                MethodResult {
                    name: "flat_tfidf",
                    build_ms,
                    heap_bytes: idx.heap_bytes(),
                    storage_bytes: idx.storage_bytes(),
                    rss_kb_after: rss,
                    per_query: pq,
                    build_complexity: "O(T)",
                    query_complexity: "O(sum df(t) + D log D)",
                    space_complexity: "O(T + V)",
                    notes: "Standalone reimplementation of native/src/docgen.rs:495-550 RagIndex TF-IDF over agent+scope+text",
                }
            }
            2 => {
                let t0 = Instant::now();
                let idx = FlatBm25Index::build(notes);
                let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rss = read_vm_rss_kb();
                let mut pq = Vec::with_capacity(queries.len());
                for q in queries {
                    let mut pred = Vec::new();
                    let qt0 = Instant::now();
                    for _ in 0..repeats_fast {
                        pred = idx.search_topk(&q.text, 10);
                    }
                    let us = qt0.elapsed().as_secs_f64() * 1_000_000.0 / repeats_fast as f64;
                    pq.push(eval_query(&pred, &q.relevant, us));
                }
                MethodResult {
                    name: "flat_bm25",
                    build_ms,
                    heap_bytes: idx.heap_bytes(),
                    storage_bytes: idx.storage_bytes(),
                    rss_kb_after: rss,
                    per_query: pq,
                    build_complexity: "O(T)",
                    query_complexity: "O(sum df(t) + D log D)",
                    space_complexity: "O(T + V)",
                    notes: "Strong flat Okapi BM25 (k1=1.2, b=0.75) over agent+scope+text",
                }
            }
            3 => {
                let t0 = Instant::now();
                let idx = HierLexicalIndex::build(notes);
                let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rss = read_vm_rss_kb();
                let mut pq = Vec::with_capacity(queries.len());
                for q in queries {
                    let mut pred = Vec::new();
                    let qt0 = Instant::now();
                    for _ in 0..repeats_fast {
                        pred = idx.search_topk(&q.text, 10);
                    }
                    let us = qt0.elapsed().as_secs_f64() * 1_000_000.0 / repeats_fast as f64;
                    pq.push(eval_query(&pred, &q.relevant, us));
                }
                MethodResult {
                    name: "hierarchical_lexical",
                    build_ms,
                    heap_bytes: idx.heap_bytes(),
                    storage_bytes: idx.storage_bytes(),
                    rss_kb_after: rss,
                    per_query: pq,
                    build_complexity: "O(T + N*3)",
                    query_complexity: "O(sum df(t) + D log D)",
                    space_complexity: "O(T + 3N + V)",
                    notes: "Full-scan multi-level BM25 using parsed scope URL L0/L1/L2 + text (fixed weights)",
                }
            }
            4 => {
                let t0 = Instant::now();
                let idx = RustHierCandidateIndex::build(notes, 6, None);
                let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rss = read_vm_rss_kb();
                let mut pq = Vec::with_capacity(queries.len());
                for q in queries {
                    let mut pred = Vec::new();
                    let qt0 = Instant::now();
                    for _ in 0..repeats_fast {
                        pred = idx.search_topk(&q.text, 10);
                    }
                    let us = qt0.elapsed().as_secs_f64() * 1_000_000.0 / repeats_fast as f64;
                    pq.push(eval_query(&pred, &q.relevant, us));
                }
                MethodResult {
                    name: "rust_hier_candidate",
                    build_ms,
                    heap_bytes: idx.heap_bytes(),
                    storage_bytes: idx.storage_bytes(),
                    rss_kb_after: rss,
                    per_query: pq,
                    build_complexity: "O(T + N log B)",
                    query_complexity: "O(|Q|*B + sum_{b in top-B} df_b(t))",
                    space_complexity: "O(T + B*V_b + 3N)",
                    notes: "2-stage coarse-to-fine routed index (L0/L1 scope buckets, beam B=6/36, pure Rust std)",
                }
            }
            5 => {
                let t0 = Instant::now();
                let idx =
                    RustHierCandidateIndex::build(notes, 6, Some(0xDEAD_BEEF_0001 + run_id as u64));
                let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rss = read_vm_rss_kb();
                let mut pq = Vec::with_capacity(queries.len());
                for q in queries {
                    let mut pred = Vec::new();
                    let qt0 = Instant::now();
                    for _ in 0..repeats_fast {
                        pred = idx.search_topk(&q.text, 10);
                    }
                    let us = qt0.elapsed().as_secs_f64() * 1_000_000.0 / repeats_fast as f64;
                    pq.push(eval_query(&pred, &q.relevant, us));
                }
                MethodResult {
                    name: "shuffled_hier_control",
                    build_ms,
                    heap_bytes: idx.heap_bytes(),
                    storage_bytes: idx.storage_bytes(),
                    rss_kb_after: rss,
                    per_query: pq,
                    build_complexity: "O(T + N log B)",
                    query_complexity: "O(|Q|*B + sum_{b in top-B} df_b(t))",
                    space_complexity: "O(T + B*V_b + 3N)",
                    notes: "Ablation control: rust_hier_candidate with randomly permuted (L0,L1) buckets",
                }
            }
            _ => {
                let t0 = Instant::now();
                let idx = RandomControlIndex::build(notes, 0xCAFE_BABE_0000 + run_id as u64);
                let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rss = read_vm_rss_kb();
                let mut pq = Vec::with_capacity(queries.len());
                for (qi, q) in queries.iter().enumerate() {
                    let qt0 = Instant::now();
                    let pred = idx.search_topk(qi, 10);
                    let us = qt0.elapsed().as_secs_f64() * 1_000_000.0;
                    pq.push(eval_query(&pred, &q.relevant, us));
                }
                MethodResult {
                    name: "randomized_control",
                    build_ms,
                    heap_bytes: idx.heap_bytes(),
                    storage_bytes: idx.storage_bytes(),
                    rss_kb_after: rss,
                    per_query: pq,
                    build_complexity: "O(N)",
                    query_complexity: "O(k)",
                    space_complexity: "O(N)",
                    notes: "Seeded uniform random top-10 ranking control (chance floor)",
                }
            }
        };
        let _ = include_per_query; // kept for clarity
        results.push((m, mr));
    }
    results.sort_by_key(|(m, _)| *m);
    (
        raw_jsonl_bytes,
        results.into_iter().map(|(_, mr)| mr).collect(),
    )
}

fn write_frozen_data(out_dir: &str, notes: &[Note], queries: &[Query]) {
    fs::create_dir_all(out_dir).expect("create data dir");
    let corpus_path = Path::new(out_dir).join("corpus_3600.tsv");
    let mut cf = fs::File::create(&corpus_path).expect("create corpus file");
    writeln!(cf, "seq\tagent\tscope\ttext").unwrap();
    for n in notes {
        writeln!(cf, "{}\t{}\t{}\t{}", n.seq, n.agent, n.scope, n.text).unwrap();
    }
    let query_path = Path::new(out_dir).join("queries_180.tsv");
    let mut qf = fs::File::create(&query_path).expect("create query file");
    writeln!(qf, "qid\tstratum\ttext\trelevant_seqs").unwrap();
    for q in queries {
        let rel_s: Vec<String> = q.relevant.iter().map(|v| v.to_string()).collect();
        writeln!(
            qf,
            "{}\t{}\t{}\t{}",
            q.qid,
            q.stratum,
            q.text,
            rel_s.join(",")
        )
        .unwrap();
    }
    let _ = mem_vec_string(&[]);
}

fn load_frozen_data(data_dir: &str) -> (Vec<Note>, Vec<Query>) {
    let corpus_raw =
        fs::read_to_string(Path::new(data_dir).join("corpus_3600.tsv")).expect("read corpus");
    let mut notes = Vec::new();
    for line in corpus_raw.lines().skip(1) {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() == 4 {
            notes.push(Note {
                seq: parts[0].parse().unwrap(),
                agent: parts[1].to_string(),
                scope: parts[2].to_string(),
                text: parts[3].to_string(),
                l2_idx: 0,
                facet_idx: 0,
            });
        }
    }
    let query_raw =
        fs::read_to_string(Path::new(data_dir).join("queries_180.tsv")).expect("read queries");
    let mut queries = Vec::new();
    for line in query_raw.lines().skip(1) {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() == 4 {
            let stratum: &'static str = match parts[1] {
                "phrase_exact" => "phrase_exact",
                "leaf_specific" => "leaf_specific",
                "branch_ambiguous" => "branch_ambiguous",
                "cross_level" => "cross_level",
                _ => "unknown",
            };
            let relevant: Vec<u64> = parts[3]
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| s.parse().unwrap())
                .collect();
            queries.push(Query {
                qid: parts[0].to_string(),
                stratum,
                text: parts[2].to_string(),
                relevant,
            });
        }
    }
    (notes, queries)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("bench");

    const CORPUS_SEED: u64 = 2026_1226_01;
    const QUERY_SEED: u64 = 2026_1226_99;

    match mode {
        "generate" => {
            let data_dir = args.get(2).map(|s| s.as_str()).unwrap_or("data");
            let (notes, queries) = generate_dataset(20, CORPUS_SEED, QUERY_SEED);
            write_frozen_data(data_dir, &notes, &queries);
            println!(
                "{{\"ok\":true,\"corpus_notes\":{},\"heldout_queries\":{},\"corpus_seed\":{},\"query_seed\":{}}}",
                notes.len(),
                queries.len(),
                CORPUS_SEED,
                QUERY_SEED
            );
        }
        "bench" => {
            let data_dir = args.get(2).map(|s| s.as_str()).unwrap_or("data");
            let run_id: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1);
            let out_path = args
                .get(4)
                .map(|s| s.as_str())
                .unwrap_or("results/run_1.json");
            let (notes, queries) = load_frozen_data(data_dir);
            let (raw_jsonl_bytes, methods) = run_suite(&notes, &queries, run_id, true);

            let strata: Vec<String> = queries
                .iter()
                .map(|q| format!("\"{}\"", q.stratum))
                .collect();
            let qids: Vec<String> = queries.iter().map(|q| format!("\"{}\"", q.qid)).collect();
            let m_json: Vec<String> = methods.iter().map(|m| m.to_json(true)).collect();

            let payload = format!(
                "{{\"run_id\":{},\"n_docs\":{},\"n_queries\":{},\"raw_jsonl_bytes\":{},\"qids\":[{}],\"strata\":[{}],\"methods\":[{}]}}\n",
                run_id,
                notes.len(),
                queries.len(),
                raw_jsonl_bytes,
                qids.join(","),
                strata.join(","),
                m_json.join(",")
            );
            if let Some(parent) = Path::new(out_path).parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(out_path, payload).expect("write run json");
            // Print concise stdout summary
            println!(
                "run={} n_docs={} n_queries={} raw_jsonl_bytes={}",
                run_id,
                notes.len(),
                queries.len(),
                raw_jsonl_bytes
            );
            for m in &methods {
                let n = m.per_query.len() as f64;
                let r5 = m.per_query.iter().map(|x| x.recall5).sum::<f64>() / n;
                let r10 = m.per_query.iter().map(|x| x.recall10).sum::<f64>() / n;
                let mrr = m.per_query.iter().map(|x| x.mrr10).sum::<f64>() / n;
                let ndcg = m.per_query.iter().map(|x| x.ndcg10).sum::<f64>() / n;
                let mut lats: Vec<f64> = m.per_query.iter().map(|x| x.latency_us).collect();
                lats.sort_by(|a, b| a.partial_cmp(b).unwrap());
                println!(
                    "  {:<22} R@5={:.3} R@10={:.3} MRR={:.3} nDCG@10={:.3} build={:.2}ms p50={:.1}us p95={:.1}us heap={}B disk={}B",
                    m.name,
                    r5,
                    r10,
                    mrr,
                    ndcg,
                    m.build_ms,
                    percentile(&lats, 0.50),
                    percentile(&lats, 0.95),
                    m.heap_bytes,
                    m.storage_bytes
                );
            }
        }
        "scaling" => {
            let out_path = args
                .get(2)
                .map(|s| s.as_str())
                .unwrap_or("results/scaling.json");
            let mut entries = Vec::new();
            for &docs_per_leaf in &[8usize, 20, 80] {
                let (notes, queries) = generate_dataset(docs_per_leaf, CORPUS_SEED, QUERY_SEED);
                let (raw_bytes, methods) = run_suite(&notes, &queries, 0, false);
                let m_json: Vec<String> = methods.iter().map(|m| m.to_json(false)).collect();
                entries.push(format!(
                    "{{\"n_docs\":{},\"docs_per_leaf\":{},\"raw_jsonl_bytes\":{},\"methods\":[{}]}}",
                    notes.len(),
                    docs_per_leaf,
                    raw_bytes,
                    m_json.join(",")
                ));
                println!(
                    "scaling n_docs={} raw_jsonl_bytes={}",
                    notes.len(),
                    raw_bytes
                );
            }
            let payload = format!("{{\"scaling\":[{}]}}\n", entries.join(","));
            if let Some(parent) = Path::new(out_path).parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(out_path, payload).expect("write scaling json");
            let _ = json_str_array(&[]);
        }
        _ => {
            eprintln!("usage: nexus-fractal-bench <generate|bench|scaling> ...");
            std::process::exit(2);
        }
    }
}
