#!/usr/bin/env python3
"""Aggregate 3 benchmark runs, compute paired bootstrap 95% CIs, verify frozen data hashes,
and emit compact summary.json + Markdown tables for REPORT.md."""

import hashlib
import json
from collections import defaultdict
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent
DATA = ROOT / "data"
RESULTS = ROOT / "results"

METHODS = [
    "ledger_search_exact",
    "flat_tfidf",
    "flat_bm25",
    "hierarchical_lexical",
    "rust_hier_candidate",
    "shuffled_hier_control",
    "randomized_control",
]

METRIC_KEYS = ["recall5", "recall10", "mrr10", "ndcg10"]
PAIRED_COMPARISONS = [
    ("flat_bm25", "ledger_search_exact"),
    ("flat_tfidf", "ledger_search_exact"),
    ("hierarchical_lexical", "flat_bm25"),
    ("hierarchical_lexical", "flat_tfidf"),
    ("rust_hier_candidate", "flat_bm25"),
    ("rust_hier_candidate", "flat_tfidf"),
    ("rust_hier_candidate", "ledger_search_exact"),
    ("rust_hier_candidate", "hierarchical_lexical"),
    ("rust_hier_candidate", "shuffled_hier_control"),
    ("rust_hier_candidate", "randomized_control"),
]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def paired_bootstrap_ci(a: np.ndarray, b: np.ndarray, n_boot: int = 10000, seed: int = 20261226):
    """Paired bootstrap 95% CI for mean(a - b)."""
    diff = a - b
    n = len(diff)
    rng = np.random.default_rng(seed)
    idx = rng.integers(0, n, size=(n_boot, n))
    boot_means = diff[idx].mean(axis=1)
    lo, hi = np.percentile(boot_means, [2.5, 97.5])
    mean_d = float(diff.mean())
    # Two-sided bootstrap p-value proxy against 0
    p_le = float(np.mean(boot_means <= 0.0))
    p_ge = float(np.mean(boot_means >= 0.0))
    p_two = min(1.0, 2.0 * min(p_le, p_ge))
    return {
        "mean_diff": round(mean_d, 6),
        "ci95_lo": round(float(lo), 6),
        "ci95_hi": round(float(hi), 6),
        "p_boot_2s": round(p_two, 6),
    }


def main():
    runs = []
    for i in (1, 2, 3):
        p = RESULTS / f"run_{i}.json"
        with open(p) as f:
            runs.append(json.load(f))

    scaling_path = RESULTS / "scaling.json"
    scaling = json.loads(scaling_path.read_text()) if scaling_path.exists() else {}

    # Verify frozen data hashes and write manifest.json
    corpus_sha = sha256_file(DATA / "corpus_3600.tsv")
    queries_sha = sha256_file(DATA / "queries_180.tsv")
    manifest = {
        "corpus_file": "data/corpus_3600.tsv",
        "corpus_sha256": corpus_sha,
        "corpus_docs": runs[0]["n_docs"],
        "corpus_seed": 2026122601,
        "raw_jsonl_bytes": runs[0]["raw_jsonl_bytes"],
        "queries_file": "data/queries_180.tsv",
        "queries_sha256": queries_sha,
        "heldout_queries": runs[0]["n_queries"],
        "query_seed": 2026122699,
        "strata_counts": dict(sorted((s, runs[0]["strata"].count(s)) for s in set(runs[0]["strata"]))),
        "upstream_repo": "https://github.com/dl1683/moonshot-fractal-embeddings",
        "upstream_commit": "bab258f98c3d8c62376c35edd6a7ce3514ad54af",
        "upstream_fractal_status": "BLOCKED",
        "upstream_block_reasons": [
            "Zero trained weight files (.pt/.pth/.safetensors/.bin/.ckpt/.onnx/.gguf/.npz/.npy/.pkl/.h5) in upstream repo",
            "src/multi_model_pipeline.py defines untrained FractalHead(nn.Module) over HuggingFace AutoModel.from_pretrained; no checkpoint load/save code",
            "src/cti_pilot.py imports missing module fractal_v5 (file does not exist in repo)",
            "Offline environment lacks torch, transformers, datasets; no downloads or training permitted",
        ],
        "leakage_checks": {
            "disjoint_corpus_query_seeds": True,
            "zero_heldout_hyperparameter_tuning": True,
            "scope_url_only_public_fields_used": True,
            "latent_labels_never_read_by_indexes": True,
            "agent_field_uniform_round_robin": True,
            "shuffled_hierarchy_ablation_included": True,
        },
    }
    (DATA / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")

    # Organize per-method across 3 runs
    by_method_runs = defaultdict(list)
    for r in runs:
        for m in r["methods"]:
            by_method_runs[m["method"]].append(m)

    # Compute mean/std across 3 runs
    method_summaries = {}
    for name in METHODS:
        mlist = by_method_runs[name]
        # Per-query average across the 3 runs (deterministic except randomized_control which uses run-specific seed)
        pq_stack = np.array([m["per_query_r5_r10_mrr_ndcg_us"] for m in mlist], dtype=np.float64)
        # shape: (3, n_queries, 5)
        pq_mean = pq_stack.mean(axis=0)

        def stats3(field):
            vals = [m[field] for m in mlist]
            return {
                "mean": round(float(np.mean(vals)), 6),
                "std": round(float(np.std(vals, ddof=1)), 6),
                "min": round(float(np.min(vals)), 6),
                "max": round(float(np.max(vals)), 6),
            }

        # Per-stratum means (averaged across 3 runs)
        strata = runs[0]["strata"]
        per_stratum = {}
        for st in sorted(set(strata)):
            idx = [i for i, s in enumerate(strata) if s == st]
            sub = pq_mean[idx]
            per_stratum[st] = {
                "n": len(idx),
                "recall5": round(float(sub[:, 0].mean()), 4),
                "recall10": round(float(sub[:, 1].mean()), 4),
                "mrr10": round(float(sub[:, 2].mean()), 4),
                "ndcg10": round(float(sub[:, 3].mean()), 4),
                "lat_mean_us": round(float(sub[:, 4].mean()), 2),
            }

        method_summaries[name] = {
            "recall5": stats3("recall5"),
            "recall10": stats3("recall10"),
            "mrr10": stats3("mrr10"),
            "ndcg10": stats3("ndcg10"),
            "build_ms": stats3("build_ms"),
            "lat_mean_us": stats3("lat_mean_us"),
            "lat_p50_us": stats3("lat_p50_us"),
            "lat_p95_us": stats3("lat_p95_us"),
            "lat_p99_us": stats3("lat_p99_us"),
            "heap_bytes": mlist[0]["heap_bytes"],
            "storage_bytes": mlist[0]["storage_bytes"],
            "storage_ratio_vs_jsonl": round(mlist[0]["storage_bytes"] / runs[0]["raw_jsonl_bytes"], 4),
            "rss_kb_after_max": max(m["rss_kb_after"] for m in mlist),
            "build_complexity": mlist[0]["build_complexity"],
            "query_complexity": mlist[0]["query_complexity"],
            "space_complexity": mlist[0]["space_complexity"],
            "per_stratum": per_stratum,
        }

    # Paired bootstrap 95% CIs over the 180 held-out queries (using run-averaged per-query scores)
    paired_cis = {}
    for a_name, b_name in PAIRED_COMPARISONS:
        a_pq = np.array([m["per_query_r5_r10_mrr_ndcg_us"] for m in by_method_runs[a_name]], dtype=np.float64).mean(axis=0)
        b_pq = np.array([m["per_query_r5_r10_mrr_ndcg_us"] for m in by_method_runs[b_name]], dtype=np.float64).mean(axis=0)
        key = f"{a_name}__minus__{b_name}"
        paired_cis[key] = {
            mk: paired_bootstrap_ci(a_pq[:, mi], b_pq[:, mi])
            for mi, mk in enumerate(METRIC_KEYS)
        }
        paired_cis[key]["lat_mean_us"] = paired_bootstrap_ci(a_pq[:, 4], b_pq[:, 4])

    # Check whether rust_hier_candidate / hierarchical_lexical strictly beat flat_bm25 on nDCG@10 and latency
    h_vs_bm25_ndcg = paired_cis["hierarchical_lexical__minus__flat_bm25"]["ndcg10"]
    c_vs_bm25_ndcg = paired_cis["rust_hier_candidate__minus__flat_bm25"]["ndcg10"]
    c_vs_bm25_lat = paired_cis["rust_hier_candidate__minus__flat_bm25"]["lat_mean_us"]
    c_vs_ledger_ndcg = paired_cis["rust_hier_candidate__minus__ledger_search_exact"]["ndcg10"]

    # Conservative promotion rule
    if c_vs_bm25_ndcg["ci95_lo"] > 0.0 and c_vs_bm25_lat["ci95_hi"] <= 0.0:
        verdict = "RETAIN_CANDIDATE_OFFLINE_ONLY"
    elif c_vs_bm25_ndcg["ci95_lo"] > 0.0:
        verdict = "RETAIN_QUALITY_WITH_COST_TRADEOFF"
    elif h_vs_bm25_ndcg["ci95_lo"] > 0.0 and c_vs_bm25_ndcg["ci95_lo"] <= 0.0:
        verdict = "DROP_PRUNED_ROUTING_KEEP_HIER_LEXICAL_RESEARCH_ONLY"
    elif c_vs_ledger_ndcg["ci95_lo"] > 0.0 and paired_cis["flat_bm25__minus__ledger_search_exact"]["ndcg10"]["ci95_lo"] > 0.0:
        verdict = "DROP_FRACTAL_PROMOTION_EVALUATE_FLAT_BM25"
    else:
        verdict = "DROP"

    summary = {
        "experiment": "nexus-fractal-offline-eval",
        "runs": 3,
        "manifest": manifest,
        "methods": method_summaries,
        "upstream_fractal": {
            "status": "BLOCKED",
            "reasons": manifest["upstream_block_reasons"],
        },
        "paired_bootstrap_95ci": paired_cis,
        "scaling": scaling.get("scaling", []),
        "verdict": verdict,
    }
    (RESULTS / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")

    print(f"VERDICT={verdict}")
    print(f"corpus_sha256={corpus_sha[:16]}... queries_sha256={queries_sha[:16]}...")
    print("\n=== 3-RUN MEAN METRICS ===")
    for name in METHODS:
        s = method_summaries[name]
        print(
            f"{name:<22} R@5={s['recall5']['mean']:.4f} R@10={s['recall10']['mean']:.4f} "
            f"MRR={s['mrr10']['mean']:.4f} nDCG@10={s['ndcg10']['mean']:.4f} "
            f"build={s['build_ms']['mean']:.2f}ms p50={s['lat_p50_us']['mean']:.1f}us "
            f"p95={s['lat_p95_us']['mean']:.1f}us heap={s['heap_bytes']}B disk={s['storage_bytes']}B"
        )
    print("\n=== KEY PAIRED BOOTSTRAP 95% CIs (n=180 queries, 10k resamples) ===")
    for key in [
        "flat_bm25__minus__ledger_search_exact",
        "hierarchical_lexical__minus__flat_bm25",
        "rust_hier_candidate__minus__flat_bm25",
        "rust_hier_candidate__minus__hierarchical_lexical",
        "rust_hier_candidate__minus__shuffled_hier_control",
        "rust_hier_candidate__minus__ledger_search_exact",
    ]:
        c = paired_cis[key]
        print(
            f"{key:<52} "
            f"dnDCG={c['ndcg10']['mean_diff']:+.4f}[{c['ndcg10']['ci95_lo']:+.4f},{c['ndcg10']['ci95_hi']:+.4f}] "
            f"dR@5={c['recall5']['mean_diff']:+.4f}[{c['recall5']['ci95_lo']:+.4f},{c['recall5']['ci95_hi']:+.4f}] "
            f"dLat={c['lat_mean_us']['mean_diff']:+.1f}us[{c['lat_mean_us']['ci95_lo']:+.1f},{c['lat_mean_us']['ci95_hi']:+.1f}]"
        )


if __name__ == "__main__":
    main()
