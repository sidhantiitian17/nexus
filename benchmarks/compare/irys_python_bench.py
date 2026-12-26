#!/usr/bin/env python3
"""Deterministic stdlib-only component benchmark for IRYS Python Blackboard.

Strictly scoped to ``src.swarm.blackboard.Blackboard`` and ``src.swarm.models``
because the full IRYS swarm engine (``run_swarm``, ``check_convergence``,
``runner.py``, ``bench.py``) requires external packages and live LLM providers
that are unavailable in offline, zero-model benchmarks.
"""

from __future__ import annotations

import argparse
import json
import math
import resource
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

PINNED_SHA = "df4904836f9132288ecc110192798d59ab00f943"


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    s = sorted(values)
    if len(s) == 1:
        return round(s[0], 3)
    idx = (len(s) - 1) * p
    lo = math.floor(idx)
    hi = math.ceil(idx)
    if lo == hi:
        return round(s[lo], 3)
    frac = idx - lo
    return round(s[lo] + (s[hi] - s[lo]) * frac, 3)


def summarize(values: list[float]) -> dict:
    if not values:
        return {"count": 0, "min": 0.0, "max": 0.0, "mean": 0.0, "stdev": 0.0, "p50": 0.0, "p95": 0.0}
    return {
        "count": len(values),
        "min": round(min(values), 3),
        "max": round(max(values), 3),
        "mean": round(statistics.fmean(values), 3),
        "stdev": round(statistics.stdev(values), 3) if len(values) > 1 else 0.0,
        "p50": percentile(values, 0.50),
        "p95": percentile(values, 0.95),
    }


def dir_size_bytes(path: Path) -> int:
    total = 0
    for p in path.rglob("*"):
        if p.is_file():
            total += p.stat().st_size
    return total


def check_repo_head(source_repo: Path) -> str:
    res = subprocess.run(
        ["git", "-C", str(source_repo), "rev-parse", "HEAD"],
        check=True,
        capture_output=True,
        text=True,
    )
    head = res.stdout.strip()
    if head != PINNED_SHA:
        raise SystemExit(f"IRYS source repo HEAD mismatch: expected {PINNED_SHA}, got {head}")
    return head


def probe_full_engine_imports(source_repo: Path) -> dict:
    """Report which optional/external deps block the full LLM swarm engine offline."""
    deps = [
        "google.genai",
        "anthropic",
        "openai",
        "pdfplumber",
        "openpyxl",
        "markitdown",
        "docx",
        "pptx",
        "httpx",
        "trafilatura",
        "pandas",
        "mcp",
        "pytest",
    ]
    missing = []
    for mod in deps:
        try:
            __import__(mod)
        except Exception:
            missing.append(mod)
    return {
        "full_swarm_executable_offline": False,
        "missing_external_packages": missing,
        "requires_llm_provider": True,
        "note": (
            "Only src.swarm.blackboard.Blackboard (pure stdlib) is benchmarked here. "
            "src.swarm.convergence.check_convergence step 3, src.runner, src.bench, "
            "and src.mcp_server require external packages and/or live LLM providers."
        ),
    }


def deterministic_convergence_gate(bb) -> tuple[bool, list[str]]:
    """Mirror ONLY deterministic gates 0-2 from src/swarm/convergence.py (no LLM gate 3)."""
    blockers: list[str] = []
    total_docs = len(bb.documents)
    if total_docs > 0:
        read_docs = sum(1 for d in bb.documents if d.read_status != "unread")
        if read_docs == 0:
            blockers.append("no_documents_read")
    for doc in bb.documents:
        if doc.structural_profile:
            expected = doc.structural_profile.get("numbered_items", 0)
            if isinstance(expected, (int, float)) and expected > 0:
                actual = len([
                    e for e in bb.entries
                    if e.source and e.source.document == doc.name
                    and e.status == "active"
                    and e.type in ("observation", "analysis", "calculation")
                ])
                if actual < expected * 0.5:
                    blockers.append(f"structural_coverage_below_50pct:{doc.name}")
    if any(s.status == "open" and s.priority == "critical" for s in bb.signals):
        blockers.append("critical_signal_open")
    # Note: src/swarm/convergence.py gates 0-2 do NOT block on disputed entries alone
    # or empty (0-doc, 0-entry) boards. We report that exact behavior without altering it.
    return (len(blockers) == 0), blockers


def run_single(Blackboard, DocumentStatus, Entry, EntrySource, Signal, WorkerRecord, reset_id_counters, run_idx: int) -> dict:
    reset_id_counters()
    work_dir = Path(tempfile.mkdtemp(prefix=f"irys-py-bench-{run_idx}-"))
    op_latencies: list[float] = []
    payload_bytes = 0

    def timed(fn):
        t0 = time.perf_counter()
        out = fn()
        op_latencies.append((time.perf_counter() - t0) * 1000.0)
        return out

    wall_t0 = time.perf_counter()
    try:
        # 1. Create board + empty deterministic gate probe
        bb = timed(lambda: Blackboard(
            task_instruction="Evaluate synthetic Service North vs Service South cache migration",
            output_dir=str(work_dir),
        ))
        empty_ready, empty_blockers = timed(lambda: deterministic_convergence_gate(bb))

        # 2. Register documents
        doc1 = DocumentStatus(
            id="doc_1",
            name="synthetic-north-notes.md",
            headings=["Synthetic North Cache Notes", "Summary", "Throughput", "Cost"],
            sections_read=["Summary"],
            sections_unread=["Synthetic North Cache Notes", "Throughput", "Cost"],
            read_status="partially_read",
        )
        doc2 = DocumentStatus(
            id="doc_2",
            name="synthetic-south-notes.md",
            headings=["Overview", "Latency", "Risks"],
            sections_read=["Overview", "Latency", "Risks"],
            sections_unread=[],
            read_status="fully_read",
        )
        timed(lambda: bb.documents.extend([doc1, doc2]))

        # 3. Add grounded entries (including opens_questions -> signal)
        e1 = Entry(
            id="e1",
            type="observation",
            content="Synthetic Service North hit 185 ms p99 latency during retry amplification.",
            source=EntrySource(document="synthetic-north-notes.md", section="Throughput", evidence="185 ms p99"),
            created_by=WorkerRecord("worker-a", "observation", 0),
            confidence=0.9,
            tags=["synthetic", "latency"],
            opens_questions=["Does North retry storm trigger failover?"],
        )
        e2 = Entry(
            id="e2",
            type="observation",
            content="Synthetic Service South stayed at 42 ms p99 latency during the replay.",
            source=EntrySource(document="synthetic-south-notes.md", section="Latency", evidence="42 ms p99"),
            created_by=WorkerRecord("worker-a", "observation", 0),
            confidence=0.85,
            tags=["synthetic", "latency"],
        )
        e3 = Entry(
            id="e3",
            type="calculation",
            content="South saves $3,400 per month (23.9%) relative to North.",
            source=EntrySource(document="synthetic-south-notes.md", section="Overview", evidence="$10,800"),
            created_by=WorkerRecord("worker-a", "calculation", 0),
            confidence=0.88,
            supports_entries=["e2"],
        )
        timed(lambda: bb.add_entries_batch([e1, e2, e3]))

        # 4. Negative probe: ungrounded entry (source=None)
        e_ungrounded = Entry(
            id="e4",
            type="observation",
            content="Ungrounded claim with no source citation or evidence hash.",
            source=None,
            created_by=WorkerRecord("worker-b", "observation", 0),
            confidence=0.7,
        )
        timed(lambda: bb.add_entry(e_ungrounded))
        ungrounded_accepted = any(e.id == "e4" and e.status == "active" for e in bb.entries)

        # 5. Contradiction / dispute against e1
        e_contra = Entry(
            id="e5",
            type="analysis",
            content="North burst latency violates the synthetic 100 ms p99 SLA budget.",
            source=None,
            created_by=WorkerRecord("worker-b", "analysis", 0),
            confidence=0.72,
            contradicts_entries=["e1"],
            addresses_signals=["s1"],
        )
        timed(lambda: bb.add_entry(e_contra))
        e1_disputed = (bb.find_entry("e1").status == "disputed")

        # 6. Critical signal + duplicate signal dedupe check
        sig1 = Signal(
            id="s2",
            type="source_gap",
            content="Verify synthetic cold-start recovery time",
            origin_entry="e2",
            priority="critical",
            status="open",
            iteration_created=0,
        )
        sig2 = Signal(
            id="s3",
            type="source_gap",
            content="verify synthetic cold-start recovery time",
            origin_entry="e2",
            priority="high",
            status="open",
            iteration_created=0,
        )
        signals_before = len(bb.signals)
        timed(lambda: bb.add_signal(sig1))
        timed(lambda: bb.add_signal(sig2))
        duplicate_signal_deduped = (len(bb.signals) == signals_before + 1)

        # 7. Summary + blocked convergence gate
        summary = timed(lambda: bb.get_summary())
        payload_bytes += len(json.dumps({
            "iteration": summary["iteration"],
            "entry_counts": summary["entry_counts"],
            "total_active_entries": summary["total_active_entries"],
            "open_signals": len(summary["open_signals"]),
            "critical_signals": len(summary["critical_signals"]),
            "disputed_entries": len(summary["disputed_entries"]),
            "documents": summary["documents"],
        }).encode("utf-8"))
        blocked_ready, blocked_reasons = timed(lambda: deterministic_convergence_gate(bb))

        # 8. Persist snapshot + reload from disk (restart recovery)
        timed(lambda: bb.save_snapshot("bench"))
        snap_path = work_dir / "swarm" / "blackboard_iter_0_bench.json"
        disk_bytes = dir_size_bytes(work_dir)
        reloaded_data = timed(lambda: json.loads(snap_path.read_text(encoding="utf-8")))
        restart_ok = (
            len(reloaded_data.get("entries", [])) == len(bb.entries)
            and len(reloaded_data.get("signals", [])) == len(bb.signals)
            and len(reloaded_data.get("documents", [])) == 2
        )

        # 9. Separate clean-board readiness probe
        bb_clean = Blackboard(task_instruction="Clean synthetic probe")
        bb_clean.documents.append(DocumentStatus(
            id="doc_1",
            name="synthetic-clean.md",
            headings=["Summary"],
            sections_read=["Summary"],
            sections_unread=[],
            read_status="fully_read",
        ))
        bb_clean.add_entry(Entry(
            id="c1",
            type="observation",
            content="Verified synthetic baseline fact.",
            source=EntrySource(document="synthetic-clean.md", section="Summary", evidence="42 ms"),
            created_by=WorkerRecord("worker-a", "observation", 0),
            confidence=0.9,
        ))
        clean_ready, _ = deterministic_convergence_gate(bb_clean)

        wall_ms = (time.perf_counter() - wall_t0) * 1000.0
        peak_rss_kib = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss

        return {
            "run": run_idx,
            "wall_ms": round(wall_ms, 3),
            "op_count": len(op_latencies),
            "op_latencies_ms": [round(x, 3) for x in op_latencies],
            "payload_bytes": payload_bytes,
            "disk_bytes": disk_bytes,
            "peak_rss_kib": peak_rss_kib,
            "probes": {
                "task_completed": restart_ok and e1_disputed,
                "empty_ready": empty_ready,
                "empty_blockers": empty_blockers,
                "blocked_ready": blocked_ready,
                "blocked_reasons": blocked_reasons,
                "clean_ready": clean_ready,
                "ungrounded_accepted": ungrounded_accepted,
                "duplicate_signal_deduped": duplicate_signal_deduped,
                "contradiction_detected": e1_disputed,
                "partial_coverage_tracked": doc1.read_status == "partially_read" and doc2.read_status == "fully_read",
                "restart_recovery_ok": restart_ok,
                "snapshot_entries": len(reloaded_data.get("entries", [])),
                "snapshot_signals": len(reloaded_data.get("signals", [])),
            },
        }
    finally:
        shutil.rmtree(work_dir, ignore_errors=True)


def main() -> None:
    parser = argparse.ArgumentParser(description="Deterministic IRYS Python Blackboard component benchmark")
    parser.add_argument("--source-repo", required=True, help="Path to pinned irys-stateful-swarms checkout")
    parser.add_argument("--runs", type=int, default=5, help="Number of benchmark runs")
    args = parser.parse_args()

    source_repo = Path(args.source_repo).resolve()
    head = check_repo_head(source_repo)
    sys.path.insert(0, str(source_repo))

    from src.swarm.blackboard import Blackboard
    from src.swarm.models import DocumentStatus, Entry, EntrySource, Signal, WorkerRecord, reset_id_counters

    dep_probe = probe_full_engine_imports(source_repo)
    runs = [
        run_single(Blackboard, DocumentStatus, Entry, EntrySource, Signal, WorkerRecord, reset_id_counters, i + 1)
        for i in range(args.runs)
    ]

    all_op_ms = [x for r in runs for x in r["op_latencies_ms"]]
    wall_ms = [r["wall_ms"] for r in runs]
    disk_bytes = [r["disk_bytes"] for r in runs]
    payload_bytes = [r["payload_bytes"] for r in runs]
    peak_rss_kib = max(r["peak_rss_kib"] for r in runs)

    out = {
        "target_id": "irys-python-blackboard",
        "kind": "component_only",
        "transport": "in-process-python",
        "pinned_commit_sha": head,
        "python_version": sys.version.split()[0],
        "runs_count": len(runs),
        "dependency_probe": dep_probe,
        "metrics": {
            "wall_ms": summarize(wall_ms),
            "op_ms": summarize(all_op_ms),
            "payload_bytes": summarize(payload_bytes),
            "disk_bytes": summarize(disk_bytes),
            "peak_rss_kib_max": peak_rss_kib,
            "model_calls": 0,
            "token_consumption": None,
            "cost_usd_per_task": 0.0,
        },
        "runs": runs,
    }
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
