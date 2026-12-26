# Offline Fractal / Hierarchical Retrieval Experiment Report

**Verdict: `DROP_FRACTAL_PROMOTION_EVALUATE_FLAT_BM25`** (No promotion to Nexus production.)

- **Upstream fractal embeddings**: **BLOCKED** — inspected source of [`dl1683/moonshot-fractal-embeddings`](https://github.com/dl1683/moonshot-fractal-embeddings) at commit `bab258f98c3d8c62376c35edd6a7ce3514ad54af` (source files, not README):
  - Zero trained weight files (`.pt`, `.pth`, `.safetensors`, `.bin`, `.ckpt`, `.onnx`, `.gguf`, `.npz`, `.npy`, `.pkl`, `.h5`) exist anywhere in the repo (`results/` contains only 563 `.json` and 5 `.png` files).
  - Out of 310 files in `src/`, only 3 mention `fractal`:
    - `src/multi_model_pipeline.py:204` defines an untrained `FractalHead(nn.Module)` over a frozen HuggingFace `AutoModel.from_pretrained` backbone with no checkpoint save/load logic.
    - `src/cti_pilot.py:56` imports `from fractal_v5 import FractalModelV5, V5Trainer, split_train_val`, which **does not exist** in the repo.
    - `src/hierarchical_datasets.py` relies on HuggingFace `datasets` or missing `deep_hierarchy_datasets.py` (`hupd`/`hwv`).
  - Remaining scripts (`cti_*.py`) are CTI scaling/geometry analysis scripts, not retrieval models.
  - Offline environment has `numpy 2.2.6` and `scipy 1.15.3`; `torch`, `transformers`, and `datasets` are missing. No downloads or training performed.

## Methodology & Leakage Controls

- **Code inspected in Nexus**:
  - `native/src/ledger.rs:889-899` — `Ledger::search(&self, query: &str)`: linear ASCII case-insensitive substring scan (`contains(&q)`) over `agent`, `scope`, `text`; unranked insertion order; 0 auxiliary index.
  - `native/src/docgen.rs:495-550` — `RagIndex`: local inverted index TF-IDF (`tokenize` alphanumeric `len > 1`, `idf = ln(1 + N/df)`, `(1 + ln(tf)) * idf / sqrt(doc_len)`).
- **Standalone reimplementations**: this benchmark binary does not link the Nexus crate. `ledger_search_exact` (`LedgerSearchIndex`) is a standalone reimplementation of `Ledger::search` (scanning synthetic `text: String` rather than `Option<String>`, skipping `self.notes()` cloning/filtering, and stopping early at `k=10`); `flat_tfidf` (`FlatTfIdfIndex`) is a standalone reimplementation of `RagIndex` (same tokenizer and TF-IDF formula, adding deterministic `seq` tie-breaking).
- **Frozen dataset** (pure synthetic public-domain-style hierarchy, 0 external data):
  - `data/corpus_3600.tsv` (SHA-256: `a2e40d3a3884230dd8f074a14682cd8b944c66ff58761c9370949a37ffcd1890`, seed `2026122601`): 6 `L0` × 6 `L1` × 5 `L2` = 180 leaves × 20 notes (4 facets × 5 docs) = **3,600 notes** (`968,135` bytes as `ledger.jsonl`). 50% of notes omit the `L0` word from body text (present only in `scope` URL); 30% include a cross-domain noise term; `agent` is round-robin (`agent-a..h`).
  - `data/queries_180.tsv` (SHA-256: `a5c31e2fe1d68e99055a7a800bf9effc51b8bf07dd012dd44c75c9d40254f362`, disjoint seed `2026122699`): **180 held-out queries** (1 per leaf, 45 per stratum: `phrase_exact`, `leaf_specific`, `branch_ambiguous`, `cross_level`), 5 binary-relevant target docs each.
- **No-leakage guarantees**: disjoint corpus/query seeds; zero hyperparameter tuning on held-out queries; retrieval indexes read only public `Note { seq, agent, scope, text }` fields (never latent labels); `rust_hier_candidate` parses `(L0, L1, L2)` strictly from `scope` URL path; `shuffled_hier_control` permutes `(L0, L1)` buckets to verify whether hierarchy structure drives results.
- **Protocol & regeneration**: standalone pure-`std` Rust binary (`cargo build --release --offline`, 0 external crates), 3 independent runs with rotated method execution order (`results/run_{1,2,3}.json`), 5 warm query repeats for sub-100 µs timing stability, 10,000-resample paired bootstrap 95% CIs over the 180 held-out queries (`analyze.py` → `results/summary.json`). `target/` and generated `data/*.tsv` are ignored via the local `.gitignore`; regenerate them and re-run the full benchmark from `benchmarks/fractal` with `bash run.sh` (creates `data/` and `results/` if absent).

## 3-Run Mean Results (N = 3,600 notes, 180 held-out queries)

| Method | R@5 | R@10 | MRR@10 | nDCG@10 | Build (ms) | Lat p50 (µs) | Lat p95 (µs) | Heap (B) | Disk (B) | Disk / JSONL | Complexity (Build / Query / Space) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `ledger_search_exact` | 0.1833 | 0.2444 | 0.1935 | 0.2164 | 0.79 | 511.2 | 1951.9 | 987,242 | 0 | 0.00× | `O(N)` / `O(N·L)` / `O(N·L)` |
| `flat_tfidf` (`RagIndex`) | 0.8200 | 0.9289 | 0.9382 | 0.8953 | 40.31 | 95.5 | 442.8 | 1,645,704 | 883,476 | 0.91× | `O(T)` / `O(Σdf + D log D)` / `O(T+V)` |
| `flat_bm25` | **0.8211** | **0.9300** | **0.9383** | **0.8956** | 39.07 | 93.8 | 439.3 | 1,631,304 | 869,084 | 0.90× | `O(T)` / `O(Σdf + D log D)` / `O(T+V)` |
| `hierarchical_lexical` | 0.8156 | 0.9178 | 0.9369 | 0.8877 | 31.00 | 87.0 | 338.8 | **970,217** | **607,561** | 0.63× | `O(T+3N)` / `O(Σdf + D log D)` / `O(T+3N+V)` |
| `rust_hier_candidate` | 0.6811 | 0.7556 | 0.7587 | 0.7315 | 35.82 | **22.9** | **93.7** | 1,557,872 | 699,080 | 0.72× | `O(T+N log B)` / `O(|Q|·B + Σ_B df_b)` / `O(T+B·V_b+3N)` |
| `shuffled_hier_control` | 0.4870 | 0.5100 | 0.7941 | 0.5639 | 31.88 | 24.1 | 129.0 | 2,485,459 | 901,841 | 0.93× | same as `rust_hier_candidate` |
| `randomized_control` | 0.0019 | 0.0044 | 0.0100 | 0.0043 | 0.03 | 0.3 | 0.4 | 28,800 | 28,800 | 0.03× | `O(N)` / `O(k)` / `O(N)` |
| `upstream_fractal` | — | — | — | — | — | — | — | — | — | — | **BLOCKED** (no weights/deps) |

*Note*: `hierarchical_lexical` uses 40% less heap and 30% less disk than `flat_bm25`/`flat_tfidf` because it parses URL segments instead of indexing 3,600 unique `n-XXXXX` URL doc-ID tokens. All `R@5`/`R@10`/`MRR`/`nDCG` are deterministic (SD = 0.0000) except `shuffled_hier_control` (SD nDCG = 0.0115 across run seeds) and `randomized_control` (SD nDCG = 0.0022).

## Paired Bootstrap 95% CIs (n = 180 queries, 10,000 resamples)

| Comparison | ΔnDCG@10 [95% CI] | ΔRecall@5 [95% CI] | ΔMean Lat (µs) [95% CI] |
|---|---:|---:|---:|
| `flat_bm25 − ledger_search_exact` | `+0.6792 [+0.6116, +0.7437]` | `+0.6378 [+0.5600, +0.7100]` | `-599.9 [-681.8, -523.2]` |
| `hierarchical_lexical − flat_bm25` | `-0.0079 [-0.0151, -0.0019]` | `-0.0056 [-0.0111, -0.0011]` | `-22.8 [-38.1, -8.1]` |
| `rust_hier_candidate − flat_bm25` | **`-0.1641 [-0.2137, -0.1172]`** | **`-0.1400 [-0.1833, -0.0989]`** | `-111.6 [-127.7, -96.2]` |
| `rust_hier_candidate − hierarchical_lexical` | `-0.1562 [-0.2055, -0.1098]` | `-0.1344 [-0.1778, -0.0944]` | `-88.9 [-101.6, -76.5]` |
| `rust_hier_candidate − shuffled_hier_control` | `+0.1676 [+0.1180, +0.2163]` | `+0.1941 [+0.1467, +0.2411]` | `-5.8 [-14.2, +2.7]` |
| `rust_hier_candidate − ledger_search_exact` | `+0.5151 [+0.4080, +0.6152]` | `+0.4978 [+0.3944, +0.5945]` | `-711.5 [-792.7, -637.7]` |

## Per-Stratum Breakdown (nDCG@10, 3-run mean, n = 45 per stratum)

| Method | `phrase_exact` | `leaf_specific` | `branch_ambiguous` | `cross_level` |
|---|---:|---:|---:|---:|
| `ledger_search_exact` | **0.8656** | 0.0000 | 0.0000 | 0.0000 |
| `flat_tfidf` | 0.8451 | **1.0000** | 0.7359 | **1.0000** |
| `flat_bm25` | 0.8451 | **1.0000** | **0.7371** | **1.0000** |
| `hierarchical_lexical` | 0.8451 | **1.0000** | 0.7055 | **1.0000** |
| `rust_hier_candidate` | 0.2334 | **1.0000** | 0.6925 | **1.0000** |
| `shuffled_hier_control` | 0.4068 | 0.7073 | 0.2489 | 0.8924 |

*Root cause of `rust_hier_candidate` failure*: on un-scoped 2-term `phrase_exact` queries, Stage-1 coarse bucket routing (`B=6/36`) scores individual token `df_in_b` without joint co-occurrence and permanently prunes the true bucket (nDCG@10 collapses from `0.8451` to `0.2334`). Even without pruning, `hierarchical_lexical` slightly lags `flat_bm25` on `branch_ambiguous` (`0.7055` vs `0.7371`).

## Empirical Scaling Sweep (`results/scaling.json`)

| N docs | `ledger_search_exact` mean µs | `flat_bm25` mean µs | `hierarchical_lexical` mean µs | `rust_hier_candidate` mean µs | `flat_bm25` heap (MB) | `rust_hier_candidate` heap (MB) |
|---:|---:|---:|---:|---:|---:|---:|
| 1,440 | 480.1 | 45.4 | 45.3 | 16.2 | 0.70 | 1.00 |
| 3,600 | 911.8 | 140.5 | 158.2 | 24.0 | 1.63 | 1.56 |
| 14,400 | 3,300.3 | 550.9 | 523.6 | 76.8 | 6.51 | 4.05 |

*Scaling caveat*: `docs_per_leaf` scales to 80 (`20/facet`) while `relevant` is capped at 5 per query, so absolute IR quality drops across all methods at N=14,400; latency/memory ratios are valid.

## Verdict & Recommendation

- **DROP fractal/hierarchical-routing promotion** into Nexus:
  1. Upstream fractal embeddings cannot be evaluated offline (`BLOCKED`: no weights, missing `fractal_v5.py`, missing ML runtime).
  2. Coarse-to-fine `rust_hier_candidate` cuts query latency 4×–7× vs flat BM25 (and ~40× vs `Ledger::search`), **but degrades nDCG@10 by `-0.1641 [-0.2137, -0.1172]`** due to un-scoped Stage-1 bucket pruning.
  3. Even unpruned `hierarchical_lexical` is `-0.0079 [-0.0151, -0.0019]` below `flat_bm25` (though it saves ~40% heap by stripping unique URL IDs).
- **Separate actionable finding (out of scope for this task)**: Nexus's existing `Ledger::search` fails completely (`0.000`) on non-contiguous multi-term queries. If ledger search quality is prioritized later, evaluate a simple flat inverted index (`flat_bm25` or existing `docgen.rs` `RagIndex` TF-IDF, stripping unique URL doc-IDs) rather than hierarchical/fractal routing.
