//! RESEARCH-01: multi-agent research synthesis gate on the swarm ledger.
//!
//! SWARM-01 stopped duplicate work; it could not say when research is
//! trustworthy or done. Workers post FACTs (citation + extract hash).
//! A FACT becomes CORROBORATED only when a *different* agent confirms it
//! with evidence from a *different registrable host* — self-confirmation
//! and same-source echoes are refused in infrastructure, not by prompt.
//! Any DISPUTE marks the fact DISPUTED until a human/frontier resolves
//! it. The frontier model never reads the whole board: `digest` returns
//! a byte-budgeted, priority-ordered summary (disputed first, then
//! unverified, unconfirmed, corroborated) plus a `ready` gate that is
//! true only when every fact is corroborated, none is disputed, and no
//! claim is still open. That is the frontier/worker split: cheap
//! workers generate evidence, the expensive model reads only the digest
//! and synthesizes only when the gate says the evidence is settled.
//!
//! Evidence binding (ADV-20261220 A11 core): admission refuses
//! invented citation+hash pairs, and the digest re-checks binding
//! independently — a FACT whose citation+hash matches no recorded
//! extract (pre-binding ledger entries, hand-edited notes) digests as
//! UNVERIFIED and can never make `ready` true, and only bound,
//! independent corroborations count. Re-extracting the same content
//! through Nexus records it and binds legacy facts retroactively.

use crate::ledger::{Ledger, NoteKind};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

use crate::ledger::citation_host;
#[cfg(test)]
use crate::ledger::registrable_host;

fn is_zero(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FactStatus {
    pub seq: u64,
    pub scope: String,
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
    /// Counted corroborations: bound to a recorded extract and
    /// independent (different agent, host and extract hash).
    pub corroborations: usize,
    pub disputes: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub resolved_disputes: usize,
    pub evidence_bound: bool,
    /// CORROBORATED | DISPUTED | UNVERIFIED | UNCONFIRMED
    pub status: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Digest {
    pub ready: bool,
    pub facts: usize,
    pub corroborated: usize,
    pub disputed: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub resolved_disputes: usize,
    /// FACTs whose evidence matches no recorded extract. They are
    /// readable history, never ready-making.
    pub unverified: usize,
    pub unconfirmed: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub evidence_registry_corrupt: bool,
    pub active_claims: usize,
    pub fails: usize,
    pub omitted: usize,
    pub truncated: bool,
    pub items: Vec<FactStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub convergence: Option<crate::convergence::DigestConvergence>,
}

/// Evaluated RESEARCH-01 fact/claim counters shared with `convergence.rs`
/// so validation runs once and zero logic is duplicated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FactEval {
    pub facts: usize,
    pub corroborated: usize,
    pub disputed: usize,
    pub resolved_disputes: usize,
    pub unverified: usize,
    pub unconfirmed: usize,
    pub evidence_registry_corrupt: bool,
    pub active_claims: usize,
    pub fails: usize,
}

/// Independently evaluate all FACT, CORROBORATE, DISPUTE, RESOLVE_DISPUTE,
/// and active claim state from the authenticated ledger.
pub(crate) fn evaluate_facts(ledger: &Ledger, now: u64) -> (FactEval, Vec<FactStatus>) {
    // Counted corroborations are re-validated here, not trusted from
    // admission: bound to a recorded extract, different agent
    // (case-insensitive), different registrable host, different
    // extract hash than the FACT. Pre-binding or hand-edited notes
    // that fail any check simply do not count.
    let notes_by_seq: HashMap<u64, &crate::ledger::Note> =
        ledger.notes().iter().map(|n| (n.seq, n)).collect();
    let facts_by_seq: HashMap<u64, &crate::ledger::Note> = ledger
        .notes()
        .iter()
        .filter(|n| n.kind == NoteKind::Fact)
        .map(|n| (n.seq, n))
        .collect();
    let mut resolved_dispute_seqs: HashSet<u64> = HashSet::new();
    for note in ledger.notes() {
        if note.kind != NoteKind::ResolveDispute {
            continue;
        }
        let (Some(fact_seq), Some(disp_seq), Some(corr_seq)) =
            (note.target_seq, note.dispute_seq, note.corroboration_seq)
        else {
            continue;
        };
        let (Some(&fact), Some(&disp), Some(&corr)) = (
            facts_by_seq.get(&fact_seq),
            notes_by_seq.get(&disp_seq),
            notes_by_seq.get(&corr_seq),
        ) else {
            continue;
        };
        if crate::ledger::dispute_resolution_valid(ledger, note, fact, disp, corr) {
            resolved_dispute_seqs.insert(disp_seq);
        }
    }
    let mut corroborators: HashMap<u64, HashSet<String>> = HashMap::new();
    let mut disputers: HashMap<u64, HashSet<String>> = HashMap::new();
    let mut resolved_per_fact: HashMap<u64, HashSet<String>> = HashMap::new();
    let mut fails = 0usize;
    for note in ledger.notes() {
        match (note.kind, note.target_seq) {
            (NoteKind::Corroborate, Some(target)) => {
                let Some(fact) = facts_by_seq.get(&target) else {
                    continue;
                };
                if crate::ledger::corroboration_valid(ledger, note, fact) {
                    corroborators
                        .entry(target)
                        .or_default()
                        .insert(note.agent.to_ascii_lowercase());
                }
            }
            (NoteKind::Dispute, Some(target)) => {
                if resolved_dispute_seqs.contains(&note.seq) {
                    resolved_per_fact
                        .entry(target)
                        .or_default()
                        .insert(note.agent.to_ascii_lowercase());
                } else {
                    disputers
                        .entry(target)
                        .or_default()
                        .insert(note.agent.to_ascii_lowercase());
                }
            }
            (NoteKind::Fail, _) => fails += 1,
            _ => {}
        }
    }
    let mut items: Vec<FactStatus> = ledger
        .notes()
        .iter()
        .filter(|n| n.kind == NoteKind::Fact)
        .map(|fact| {
            let corroborations = corroborators.get(&fact.seq).map_or(0, HashSet::len);
            let disputes = disputers.get(&fact.seq).map_or(0, HashSet::len);
            let resolved_disputes = resolved_per_fact.get(&fact.seq).map_or(0, HashSet::len);
            let evidence_bound =
                ledger.evidence_bound(fact.citation_url.as_deref(), fact.extract_hash.as_deref());
            let status = if disputes > 0 {
                "DISPUTED"
            } else if !evidence_bound {
                "UNVERIFIED"
            } else if corroborations > 0 {
                "CORROBORATED"
            } else {
                "UNCONFIRMED"
            };
            FactStatus {
                seq: fact.seq,
                scope: fact.scope.clone(),
                agent: fact.agent.clone(),
                text: fact.text.clone(),
                citation_host: fact.citation_url.as_deref().and_then(citation_host),
                corroborations,
                disputes,
                resolved_disputes,
                evidence_bound,
                status: status.to_string(),
            }
        })
        .collect();
    let facts = items.len();
    let disputed = items.iter().filter(|i| i.status == "DISPUTED").count();
    let resolved_disputes: usize = items.iter().map(|i| i.resolved_disputes).sum();
    let unverified = items.iter().filter(|i| i.status == "UNVERIFIED").count();
    let unconfirmed = items.iter().filter(|i| i.status == "UNCONFIRMED").count();
    let corroborated = facts - disputed - unverified - unconfirmed;
    let active_claims = ledger.active_claims(now).len();
    // Problems first: truncation must drop settled facts, never disputes.
    let rank = |status: &str| match status {
        "DISPUTED" => 0,
        "UNVERIFIED" => 1,
        "UNCONFIRMED" => 2,
        _ => 3,
    };
    items.sort_by_key(|i| (rank(&i.status), i.seq));
    let eval = FactEval {
        facts,
        corroborated,
        disputed,
        resolved_disputes,
        unverified,
        unconfirmed,
        evidence_registry_corrupt: ledger.registry_corrupt(),
        active_claims,
        fails,
    };
    (eval, items)
}

/// Byte-budgeted frontier digest. The serialized JSON of the returned
/// digest is <= `budget_bytes` whenever the budget can hold the counts
/// envelope at all; items are admitted disputed-first so truncation
/// drops corroborated facts, never problems. `ready` is always derived
/// from `convergence::evaluate_from_facts` (single decision source).
pub fn digest(ledger: &Ledger, now: u64, budget_bytes: usize) -> Digest {
    let (eval, items) = evaluate_facts(ledger, now);
    let decision = crate::convergence::evaluate_from_facts(ledger, &eval);
    let full_conv = crate::convergence::digest_summary(&decision);
    let ready = decision.converged;
    let facts = eval.facts;
    let mut conv_slot = full_conv
        .as_ref()
        .map(|c| crate::convergence::DigestConvergence {
            converged: c.converged,
            blocker_count: c.blocker_count,
            blockers: Vec::new(),
            blockers_omitted: c.blocker_count,
            truncated: c.blocker_count > 0,
        });
    let mut digest = Digest {
        ready,
        facts,
        corroborated: eval.corroborated,
        disputed: eval.disputed,
        resolved_disputes: eval.resolved_disputes,
        unverified: eval.unverified,
        unconfirmed: eval.unconfirmed,
        evidence_registry_corrupt: eval.evidence_registry_corrupt,
        active_claims: eval.active_claims,
        fails: eval.fails,
        omitted: facts,
        truncated: facts > 0,
        items: Vec::new(),
        convergence: conv_slot.clone(),
    };
    // Admit bounded convergence blockers only if they fit the budget.
    if let (Some(full), Some(ref mut slot)) = (&full_conv, &mut conv_slot) {
        for b in &full.blockers {
            slot.blockers.push(b.clone());
            slot.blockers_omitted = full.blocker_count.saturating_sub(slot.blockers.len());
            slot.truncated = slot.blockers_omitted > 0;
            digest.convergence = Some(slot.clone());
            if serde_json::to_string(&digest).map_or(usize::MAX, |j| j.len()) > budget_bytes {
                slot.blockers.pop();
                slot.blockers_omitted = full.blocker_count.saturating_sub(slot.blockers.len());
                slot.truncated = slot.blockers_omitted > 0;
                digest.convergence = Some(slot.clone());
                break;
            }
        }
        // If even the compact convergence envelope exceeds a tiny budget, drop it
        // while keeping `ready` exact.
        if serde_json::to_string(&digest).map_or(usize::MAX, |j| j.len()) > budget_bytes {
            digest.convergence = None;
        }
    }
    for item in items {
        digest.items.push(item);
        digest.omitted -= 1;
        digest.truncated = digest.omitted > 0;
        if serde_json::to_string(&digest).map_or(usize::MAX, |j| j.len()) > budget_bytes {
            digest.items.pop();
            digest.omitted += 1;
            digest.truncated = true;
            break;
        }
    }
    if digest.omitted == 0 {
        digest.truncated = false;
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::scope_key;

    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn seed(l: &mut Ledger, hash: &str, url: &str) {
        l.add_extract(crate::ledger::ExtractRecord {
            hash: hash.to_string(),
            url: url.to_string(),
            ts: 1,
            bytes: 10,
            truncated: false,
            prev: None,
            mac: None,
        });
    }

    fn ledger_with_fact() -> (Ledger, u64) {
        let mut l = Ledger::default();
        seed(&mut l, HASH, "https://shop.example.com/item");
        seed(&mut l, HASH2, "https://other.org/x");
        seed(&mut l, HASH2, "https://third.net/y");
        let scope = scope_key("https://example.com/a", Some("q")).unwrap();
        let fact = l
            .note(
                NoteKind::Fact,
                "worker-1",
                &scope,
                Some("price is 499"),
                Some("https://shop.example.com/item"),
                Some(HASH),
                100,
            )
            .unwrap();
        (l, fact.seq)
    }

    #[test]
    fn registrable_host_collapses_subdomains_and_co_uk() {
        assert_eq!(registrable_host("shop.example.com"), "example.com");
        assert_eq!(registrable_host("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(registrable_host("localhost"), "localhost");
        assert_eq!(registrable_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(registrable_host("EXAMPLE.com."), "example.com");
    }

    #[test]
    fn self_and_same_host_corroboration_refused() {
        let (mut l, seq) = ledger_with_fact();
        // Same agent, different host: still self-confirmation.
        let err = l
            .corroborate(
                "worker-1",
                seq,
                Some("https://other.org/x"),
                Some(HASH2),
                None,
                101,
            )
            .unwrap_err();
        assert_eq!(err, "RESEARCH_SELF_CORROBORATION");
        // Different agent, same registrable host (subdomain echo).
        let err = l
            .corroborate(
                "worker-2",
                seq,
                Some("https://cdn.example.com/mirror"),
                Some(HASH2),
                None,
                101,
            )
            .unwrap_err();
        assert_eq!(err, "RESEARCH_NOT_INDEPENDENT");
        // No evidence at all.
        let err = l
            .corroborate("worker-2", seq, None, None, None, 101)
            .unwrap_err();
        assert_eq!(err, "LEDGER_FACT_UNVERIFIED");
    }

    #[test]
    fn independent_corroboration_accepted_once_scope_inherited() {
        let (mut l, seq) = ledger_with_fact();
        let note = l
            .corroborate(
                "worker-2",
                seq,
                Some("https://other.org/x"),
                Some(HASH2),
                None,
                101,
            )
            .unwrap();
        assert_eq!(note.kind, NoteKind::Corroborate);
        assert_eq!(note.target_seq, Some(seq));
        assert!(note.scope.contains("example.com/a"));
        // Same agent again: duplicate, not a second vote.
        let err = l
            .corroborate(
                "worker-2",
                seq,
                Some("https://third.net/y"),
                Some(HASH2),
                None,
                102,
            )
            .unwrap_err();
        assert_eq!(err, "RESEARCH_DUPLICATE");
        // Missing / non-fact target.
        assert_eq!(
            l.corroborate(
                "worker-3",
                999,
                Some("https://other.org/x"),
                Some(HASH2),
                None,
                102
            )
            .unwrap_err(),
            "RESEARCH_TARGET_INVALID"
        );
        assert_eq!(
            l.corroborate(
                "worker-3",
                note.seq,
                Some("https://other.org/x"),
                Some(HASH2),
                None,
                102
            )
            .unwrap_err(),
            "RESEARCH_TARGET_INVALID"
        );
    }

    #[test]
    fn dispute_requires_reason_and_wins_over_corroboration() {
        let (mut l, seq) = ledger_with_fact();
        l.corroborate(
            "worker-2",
            seq,
            Some("https://other.org/x"),
            Some(HASH2),
            None,
            101,
        )
        .unwrap();
        assert_eq!(
            l.dispute("worker-3", seq, None, None, None, 102)
                .unwrap_err(),
            "RESEARCH_INVALID"
        );
        assert_eq!(
            l.dispute("worker-3", seq, Some("  "), None, None, 102)
                .unwrap_err(),
            "RESEARCH_INVALID"
        );
        l.dispute(
            "worker-3",
            seq,
            Some("price changed to 599"),
            None,
            None,
            103,
        )
        .unwrap();
        assert_eq!(
            l.dispute("worker-3", seq, Some("again"), None, None, 104)
                .unwrap_err(),
            "RESEARCH_DUPLICATE"
        );
        let d = digest(&l, 200, 4096);
        assert_eq!(d.disputed, 1);
        assert_eq!(d.items[0].status, "DISPUTED");
        assert!(!d.ready);
    }

    #[test]
    fn ready_gate_needs_all_corroborated_and_no_open_claims() {
        let (mut l, seq) = ledger_with_fact();
        let d = digest(&l, 200, 4096);
        assert_eq!((d.facts, d.unconfirmed, d.ready), (1, 1, false));
        l.corroborate(
            "worker-2",
            seq,
            Some("https://other.org/x"),
            Some(HASH2),
            None,
            101,
        )
        .unwrap();
        let d = digest(&l, 200, 4096);
        assert_eq!((d.corroborated, d.ready), (1, true));
        // An open claim means a worker is still out: not ready.
        let scope = scope_key("https://example.com/b", Some("q")).unwrap();
        l.claim("worker-9", &scope, 900, 150).unwrap();
        let d = digest(&l, 200, 4096);
        assert_eq!((d.active_claims, d.ready), (1, false));
        // After lease expiry it is ready again.
        assert!(digest(&l, 2000, 4096).ready);
    }

    #[test]
    fn digest_budget_prioritizes_problems_and_never_exceeds() {
        let mut l = Ledger::default();
        seed(&mut l, HASH, "https://example.com/a");
        seed(&mut l, HASH2, "https://other.org/x");
        let scope = scope_key("https://example.com/a", Some("q")).unwrap();
        let mut seqs = Vec::new();
        for i in 0..10 {
            let f = l
                .note(
                    NoteKind::Fact,
                    "worker-1",
                    &scope,
                    Some(&format!("fact number {i} with some text")),
                    Some("https://example.com/a"),
                    Some(HASH),
                    100 + i,
                )
                .unwrap();
            seqs.push(f.seq);
        }
        // Corroborate all but the last; dispute the first.
        for &seq in &seqs[..9] {
            l.corroborate(
                "worker-2",
                seq,
                Some("https://other.org/x"),
                Some(HASH2),
                None,
                200,
            )
            .unwrap();
        }
        l.dispute("worker-3", seqs[0], Some("wrong"), None, None, 201)
            .unwrap();
        // 256B cannot hold even one item (measured ~327B): counts-only,
        // still within budget, still truncated — never a silent overflow.
        let tiny = digest(&l, 300, 256);
        assert!(serde_json::to_string(&tiny).unwrap().len() <= 256);
        assert!(tiny.items.is_empty() && tiny.truncated && tiny.omitted == 10);
        for budget in [512usize, 1024] {
            let d = digest(&l, 300, budget);
            let bytes = serde_json::to_string(&d).unwrap().len();
            assert!(bytes <= budget, "budget {budget} got {bytes}");
            assert_eq!(d.items[0].status, "DISPUTED");
            if budget >= 1024 {
                assert_eq!(d.items[1].status, "UNCONFIRMED");
            }
            assert!(d.truncated);
            assert_eq!(d.omitted + d.items.len(), 10);
            assert_eq!(
                (d.facts, d.corroborated, d.disputed, d.unconfirmed),
                (10, 8, 1, 1)
            );
        }
        let full = digest(&l, 300, 1_000_000);
        assert_eq!(full.items.len(), 10);
        assert!(!full.truncated);
    }

    fn legacy_note(
        seq: u64,
        kind: NoteKind,
        agent: &str,
        citation: &str,
        hash: &str,
        target: Option<u64>,
    ) -> crate::ledger::Note {
        crate::ledger::Note {
            seq,
            ts: 100,
            kind,
            agent: agent.to_string(),
            scope: "https://example.com/moon".to_string(),
            text: Some("moon is cheese".to_string()),
            citation_url: Some(citation.to_string()),
            extract_hash: Some(hash.to_string()),
            lease_expiry: None,
            target_seq: target,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        }
    }

    // ADV-20261220 (A11 core), backward compat: a pre-binding ledger
    // (or hand-edited notes) with invented FACT + invented
    // corroboration digests UNVERIFIED and never ready — even though
    // admission would refuse these notes today, the digest gate does
    // not trust that they arrived through admission.
    #[test]
    fn legacy_unbound_fact_never_ready() {
        let l = Ledger::from_notes(vec![
            legacy_note(
                1,
                NoteKind::Fact,
                "alice",
                "https://example.com/moon",
                HASH,
                None,
            ),
            legacy_note(
                2,
                NoteKind::Corroborate,
                "bob",
                "https://other.org/moon",
                HASH2,
                Some(1),
            ),
        ]);
        let d = digest(&l, 200, 4096);
        assert_eq!(
            (d.facts, d.unverified, d.corroborated, d.ready),
            (1, 1, 0, false)
        );
        assert_eq!(d.items[0].status, "UNVERIFIED");
        assert!(!d.items[0].evidence_bound);
        assert_eq!(d.items[0].corroborations, 0);
    }

    // Retroactive binding: recording the same extracts (what
    // re-extracting the cited pages through Nexus does) binds the
    // legacy fact and its corroboration, and only then ready.
    #[test]
    fn legacy_fact_binds_after_recorded_extract() {
        let mut l = Ledger::from_notes(vec![
            legacy_note(
                1,
                NoteKind::Fact,
                "alice",
                "https://example.com/moon",
                HASH,
                None,
            ),
            legacy_note(
                2,
                NoteKind::Corroborate,
                "bob",
                "https://other.org/moon",
                HASH2,
                Some(1),
            ),
        ]);
        seed(&mut l, HASH, "https://example.com/moon");
        let d = digest(&l, 200, 4096);
        // Fact bound, corroboration still invented: unconfirmed.
        assert_eq!((d.unverified, d.unconfirmed, d.ready), (0, 1, false));
        seed(&mut l, HASH2, "https://other.org/moon");
        let d = digest(&l, 200, 4096);
        assert_eq!((d.corroborated, d.ready), (1, true));
    }

    // Digest re-validates independence: a hand-edited same-agent /
    // same-host / same-hash corroboration does not count even when
    // both evidence pairs are bound.
    #[test]
    fn digest_ignores_non_independent_corroboration() {
        for (agent, citation, hash) in [
            ("ALICE", "https://other.org/moon", HASH2),
            ("bob", "https://cdn.example.com/moon", HASH2),
            ("bob", "https://other.org/moon", HASH),
        ] {
            let mut l = Ledger::from_notes(vec![
                legacy_note(
                    1,
                    NoteKind::Fact,
                    "alice",
                    "https://example.com/moon",
                    HASH,
                    None,
                ),
                legacy_note(2, NoteKind::Corroborate, agent, citation, hash, Some(1)),
            ]);
            seed(&mut l, HASH, "https://example.com/moon");
            seed(&mut l, HASH2, "https://other.org/moon");
            seed(&mut l, HASH2, "https://cdn.example.com/moon");
            seed(&mut l, HASH, "https://other.org/moon");
            let d = digest(&l, 200, 4096);
            assert_eq!(
                (d.corroborated, d.unconfirmed, d.ready),
                (0, 1, false),
                "corroboration by {agent} from {citation} must not count"
            );
        }
    }

    #[test]
    fn empty_ledger_is_not_ready() {
        let d = digest(&Ledger::default(), 0, 4096);
        assert_eq!((d.facts, d.ready), (0, false));
    }

    #[test]
    fn digest_ignores_invalid_dispute_resolutions() {
        let mut l = Ledger::default();
        seed(&mut l, HASH, "https://origin.example/item");
        seed(&mut l, HASH2, "https://verify.example/item");
        let hash3 = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        seed(&mut l, hash3, "https://audit.example/item");
        let scope = scope_key("https://origin.example/item", None).unwrap();
        let fact = l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("price is 100"),
                Some("https://origin.example/item"),
                Some(HASH),
                1,
            )
            .unwrap();
        let disp = l
            .dispute("carol", fact.seq, Some("disputed"), None, None, 2)
            .unwrap();
        let cor = l
            .corroborate(
                "bob",
                fact.seq,
                Some("https://verify.example/item"),
                Some(HASH2),
                None,
                3,
            )
            .unwrap();
        // Hand-forged resolution by fact author must be ignored by digest.
        let mut forged = legacy_note(
            4,
            NoteKind::ResolveDispute,
            "alice",
            "https://audit.example/item",
            hash3,
            Some(fact.seq),
        );
        forged.dispute_seq = Some(disp.seq);
        forged.corroboration_seq = Some(cor.seq);
        let mut all = l.notes().to_vec();
        all.push(forged);
        let mut forged_l = Ledger::from_notes(all);
        seed(&mut forged_l, HASH, "https://origin.example/item");
        seed(&mut forged_l, HASH2, "https://verify.example/item");
        seed(&mut forged_l, hash3, "https://audit.example/item");
        let d = digest(&forged_l, 10, 4096);
        assert_eq!((d.disputed, d.resolved_disputes, d.ready), (1, 0, false));
    }
}
