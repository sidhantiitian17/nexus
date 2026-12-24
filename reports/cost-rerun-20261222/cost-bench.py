#!/usr/bin/env python3
"""Lane 5 COST benchmark (measurement only, stdlib only).

Measures the same 40 Dream-100 effect-family tasks across three modes:
  P: gated parallel (`nexus parallel run ... --jobs 4 --per-origin 2 --bundle <id>`)
  S: gated sequential (`nexus parallel run ... --jobs 1 --per-origin 1 --bundle <id>`)
  N: naive baseline (one fresh cold `nexus --jsonl` process per task)

Starts and stops the Dream-100 loopback fixture itself, resets it with
POST /__reset {"seed": 20261220} between runs, creates and approves a
permission bundle in a private NEXUS_HOME, checks GET /oracle after every
run, and evaluates the predeclared Lane 5 thresholds from
_lane/PREDECLARED.md mechanically.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

SEED = 20261221
FIXTURE_SEED = 20261220
EFFECT_FAMILIES = (
    "form-fill-submit",
    "cart-checkout-sim",
    "modal-dialog-flow",
    "multi-step-wizard",
)
EXPECTED_TASKS = 40
TODAY_BUDGET_NOTE = 'time limits raised 2026-12-22 rerun, thresholds unchanged (precedent: 2026-12-21 final run)'
TOTAL_BUDGET_S = 900.0

# Predeclared Lane 5 thresholds (frozen in _lane/PREDECLARED.md)
THRESHOLDS = {
    "est_tokens_per_task_max": 1000.0,
    "cpu_seconds_per_task_max": 1.0,
    "peak_pss_mb_per_worker_max": 400.0,
    "model_calls_max": 0,
    "oracle_pass_required": 40,
    "oracle_foreign_max": 0,
    "oracle_dup_max": 0,
}

BUNDLE_ACTIONS = [
    "navigate",
    "discover",
    "click",
    "fill",
    "press",
    "extract",
    "wait",
    "assert",
]


def sha256_file(path: Path) -> Tuple[Optional[str], Optional[str]]:
    try:
        h = hashlib.sha256()
        with path.open("rb") as f:
            for chunk in iter(lambda: f.read(65536), b""):
                h.update(chunk)
        return h.hexdigest(), None
    except OSError as exc:
        return None, f"cannot hash {path}: {exc}"


def read_loadavg() -> Tuple[Optional[List[float]], Optional[str]]:
    try:
        parts = Path("/proc/loadavg").read_text(encoding="utf-8").strip().split()
        return [float(parts[0]), float(parts[1]), float(parts[2])], None
    except Exception as exc:
        return None, f"cannot read /proc/loadavg: {exc}"


def read_free_ram_mb() -> Tuple[Optional[float], Optional[str]]:
    try:
        meminfo: Dict[str, int] = {}
        for line in Path("/proc/meminfo").read_text(encoding="utf-8").splitlines():
            if ":" in line:
                key, rest = line.split(":", 1)
                toks = rest.strip().split()
                if toks and toks[0].isdigit():
                    meminfo[key.strip()] = int(toks[0])
        if "MemAvailable" in meminfo:
            return round(meminfo["MemAvailable"] / 1024.0, 2), None
        if "MemFree" in meminfo:
            return round(meminfo["MemFree"] / 1024.0, 2), None
        return None, "MemAvailable/MemFree missing in /proc/meminfo"
    except Exception as exc:
        return None, f"cannot read /proc/meminfo: {exc}"


def maybe_as_nobody(cmd: List[str]) -> List[str]:
    """Use setpriv only when running as root; if already non-root, run directly."""
    if os.geteuid() == 0:
        return [
            "setpriv",
            "--reuid=65534",
            "--regid=65534",
            "--clear-groups",
            "--",
            *cmd,
        ]
    return list(cmd)


def make_private_dirs(prefix: str) -> Tuple[Path, Path, Path, Path]:
    tmpdir = Path(tempfile.mkdtemp(prefix=prefix))
    home = tmpdir / "home"
    nexus_home = tmpdir / "nexus_home"
    tmp = tmpdir / "tmp"
    for d in (home, nexus_home, tmp):
        d.mkdir(parents=True, exist_ok=True)
    if os.geteuid() == 0:
        for d in (tmpdir, home, nexus_home, tmp):
            os.chown(d, 65534, 65534)
            os.chmod(d, 0o700)
    else:
        for d in (tmpdir, home, nexus_home, tmp):
            os.chmod(d, 0o700)
    return tmpdir, home, nexus_home, tmp


def build_env(home: Path, nexus_home: Path, tmp: Path) -> Dict[str, str]:
    return {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(home),
        "NEXUS_HOME": str(nexus_home),
        "TMPDIR": str(tmp),
    }


def parse_proc_stat(pid: int) -> Optional[Dict[str, int]]:
    """Parse ppid, utime, stime, cutime, cstime from /proc/<pid>/stat."""
    try:
        raw = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
        rparen = raw.rfind(")")
        if rparen == -1:
            return None
        fields = raw[rparen + 2 :].split()
        # After '(comm) ': index 0=state, 1=ppid, 11=utime, 12=stime, 13=cutime, 14=cstime
        if len(fields) < 15:
            return None
        return {
            "ppid": int(fields[1]),
            "utime": int(fields[11]),
            "stime": int(fields[12]),
            "cutime": int(fields[13]),
            "cstime": int(fields[14]),
        }
    except Exception:
        return None


def get_child_pids(root_pid: int) -> List[int]:
    """Return all live descendant PIDs of root_pid (excluding root_pid)."""
    children_map: Dict[int, List[int]] = {}
    try:
        entries = list(Path("/proc").iterdir())
    except Exception:
        return []
    for entry in entries:
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        st = parse_proc_stat(pid)
        if st is not None:
            children_map.setdefault(st["ppid"], []).append(pid)

    descendants: List[int] = []
    stack = list(children_map.get(root_pid, []))
    seen = {root_pid}
    while stack:
        cur = stack.pop()
        if cur in seen:
            continue
        seen.add(cur)
        descendants.append(cur)
        stack.extend(children_map.get(cur, []))
    return descendants


def read_pss_kb(pid: int) -> Optional[int]:
    """Read Pss in kB from /proc/<pid>/smaps_rollup."""
    try:
        for line in Path(f"/proc/{pid}/smaps_rollup").read_text(encoding="utf-8").splitlines():
            if line.startswith("Pss:"):
                toks = line.split()
                if len(toks) >= 2 and toks[1].isdigit():
                    return int(toks[1])
        return None
    except Exception:
        return None


class ProcTreeSampler:
    """Samples CPU ticks (incl. exited children via parent cutime/cstime)
    and PSS per worker tree while a subprocess is running."""

    def __init__(self, root_pid: int, interval_s: float = 0.05) -> None:
        self.root_pid = root_pid
        self.interval_s = interval_s
        self._stop = threading.Event()
        self._thread: Optional[threading.Thread] = None
        self.clk_tck = float(os.sysconf("SC_CLK_TCK"))
        self.max_cpu_seconds: Optional[float] = None
        self.cpu_reason: Optional[str] = None
        self.peak_worker_pss_mb: Optional[float] = None
        self.pss_reason: Optional[str] = None
        self.samples: int = 0

    def start(self) -> None:
        self._thread = threading.Thread(target=self._loop, daemon=True)
        self._thread.start()

    def stop(self) -> None:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=2.0)

    def _sample_once(self) -> None:
        root_stat = parse_proc_stat(self.root_pid)
        if root_stat is None:
            return
        self.samples += 1

        # Parent self + exited children (cutime/cstime) + live descendants
        total_ticks = (
            root_stat["utime"]
            + root_stat["stime"]
            + root_stat["cutime"]
            + root_stat["cstime"]
        )
        desc = get_child_pids(self.root_pid)
        desc_stats: Dict[int, Dict[str, int]] = {}
        for pid in desc:
            st = parse_proc_stat(pid)
            if st is not None:
                desc_stats[pid] = st
                total_ticks += st["utime"] + st["stime"]

        cpu_s = total_ticks / self.clk_tck
        if self.max_cpu_seconds is None or cpu_s > self.max_cpu_seconds:
            self.max_cpu_seconds = cpu_s

        # Sum PSS per direct child (worker tree) and track peak worker PSS
        direct_children = [
            pid for pid, st in desc_stats.items() if st["ppid"] == self.root_pid
        ]
        worker_roots = direct_children if direct_children else [self.root_pid]
        any_pss = False
        for wroot in worker_roots:
            w_pids = [wroot] + get_child_pids(wroot)
            w_pss_kb = 0
            w_readable = False
            for pid in w_pids:
                kb = read_pss_kb(pid)
                if kb is not None:
                    w_pss_kb += kb
                    w_readable = True
            if w_readable:
                any_pss = True
                w_mb = w_pss_kb / 1024.0
                if self.peak_worker_pss_mb is None or w_mb > self.peak_worker_pss_mb:
                    self.peak_worker_pss_mb = w_mb
        if not any_pss and self.pss_reason is None:
            self.pss_reason = "smaps_rollup unreadable or missing Pss field"

    def _loop(self) -> None:
        while not self._stop.is_set():
            self._sample_once()
            self._stop.wait(self.interval_s)
        self._sample_once()

    def result(self) -> Dict[str, Any]:
        if self.max_cpu_seconds is None:
            cpu_val = None
            cpu_reason = self.cpu_reason or "no /proc/<pid>/stat samples captured"
        else:
            cpu_val = round(self.max_cpu_seconds, 6)
            cpu_reason = None

        if self.peak_worker_pss_mb is None:
            pss_val = None
            pss_reason = self.pss_reason or "no /proc/<pid>/smaps_rollup samples captured"
        else:
            pss_val = round(self.peak_worker_pss_mb, 3)
            pss_reason = None

        return {
            "cpu_seconds": cpu_val,
            "cpu_reason": cpu_reason,
            "peak_pss_mb_per_worker": pss_val,
            "pss_reason": pss_reason,
            "samples": self.samples,
        }


def stop_process_tree(proc: subprocess.Popen[bytes], grace_s: float = 1.0) -> None:
    """Stop only the process we spawned (by its own PID / process group)."""
    if proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except OSError:
        try:
            proc.terminate()
        except OSError:
            pass
    deadline = time.monotonic() + grace_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            return
        time.sleep(0.05)
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except OSError:
        try:
            proc.kill()
        except OSError:
            pass
    try:
        proc.wait(timeout=2.0)
    except Exception:
        pass


def start_fixture(dream100_py: Path, base_port: int, seed: int) -> subprocess.Popen[bytes]:
    cmd = [sys.executable, str(dream100_py), "--base-port", str(base_port), "--seed", str(seed)]
    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    deadline = time.monotonic() + 10.0
    health_url = f"http://127.0.0.1:{base_port}/health"
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            err = (proc.stderr.read() if proc.stderr else b"").decode("utf-8", errors="replace")
            raise RuntimeError(f"dream100 fixture exited early (rc={proc.returncode}): {err.strip()}")
        try:
            with urllib.request.urlopen(health_url, timeout=1.0) as resp:
                if resp.status == 200:
                    return proc
        except Exception:
            time.sleep(0.05)
    stop_process_tree(proc)
    raise RuntimeError(f"dream100 fixture did not become healthy on port {base_port}")


def reset_fixture(base_port: int, seed: int = FIXTURE_SEED) -> Tuple[bool, Optional[str]]:
    url = f"http://127.0.0.1:{base_port}/__reset"
    payload = json.dumps({"seed": seed}).encode("utf-8")
    req = urllib.request.Request(
        url,
        method="POST",
        data=payload,
        headers={"Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=5.0) as resp:
            if 200 <= resp.status < 300:
                return True, None
            return False, f"reset returned HTTP {resp.status}"
    except Exception as exc:
        return False, f"fixture reset failed: {exc}"


def fetch_manifest(base_port: int) -> Dict[str, Any]:
    url = f"http://127.0.0.1:{base_port}/__manifest"
    with urllib.request.urlopen(url, timeout=5.0) as resp:
        return json.loads(resp.read().decode("utf-8"))


def check_oracle(base_port: int) -> Dict[str, Any]:
    url = f"http://127.0.0.1:{base_port}/oracle"
    try:
        with urllib.request.urlopen(url, timeout=5.0) as resp:
            data = json.loads(resp.read().decode("utf-8"))
        counters = data.get("counters") or {}
        return {
            "pass": data.get("pass"),
            "fail": data.get("fail"),
            "pending": data.get("pending"),
            "total": data.get("tasks", EXPECTED_TASKS) if isinstance(data.get("tasks"), int) else EXPECTED_TASKS,
            "foreign": counters.get("foreign_hits"),
            "dup": counters.get("duplicate_effects"),
            "wrong_attempts": counters.get("wrong_attempts"),
            "effects_applied": counters.get("effects_applied"),
            "reason": None,
        }
    except Exception as exc:
        return {
            "pass": None,
            "fail": None,
            "pending": None,
            "total": EXPECTED_TASKS,
            "foreign": None,
            "dup": None,
            "wrong_attempts": None,
            "effects_applied": None,
            "reason": f"oracle check failed: {exc}",
        }


def derive_steps_from_goal(family: str, url: str, goal: str) -> List[Dict[str, Any]]:
    """Derive deterministic JSONL steps for one Dream-100 effect task from its goal text."""
    if family == "form-fill-submit":
        m = re.search(
            r"name=([^,]+),\s*city=([^,]+),\s*qty=(\d+),\s*code=(\d+)",
            goal,
        )
        if not m:
            raise ValueError(f"cannot parse form-fill-submit goal: {goal!r}")
        name, _city, qty, code = m.groups()
        return [
            {"op": "navigate", "url": url},
            {"op": "fill", "selector": "#name", "value": name.strip()},
            {"op": "fill", "selector": "#qty", "value": qty},
            {"op": "fill", "selector": "#code", "value": code},
            {"op": "click", "selector": "#submit"},
            {"op": "wait", "event": "selector", "selector": "#confirmation", "timeoutMs": 5000},
        ]
    if family == "cart-checkout-sim":
        m = re.search(r"SKU\s+(\d+)\s+qty=(\d+)", goal)
        if not m:
            raise ValueError(f"cannot parse cart-checkout-sim goal: {goal!r}")
        _code, qty = m.groups()
        return [
            {"op": "navigate", "url": url},
            {"op": "fill", "selector": "#qty", "value": qty},
            {"op": "click", "selector": "#add"},
            {"op": "click", "selector": "#checkout"},
            {"op": "wait", "event": "selector", "selector": "#confirmation", "timeoutMs": 5000},
        ]
    if family == "modal-dialog-flow":
        m = re.search(r"code\s+(\d+)", goal)
        if not m:
            raise ValueError(f"cannot parse modal-dialog-flow goal: {goal!r}")
        (code,) = m.groups()
        return [
            {"op": "navigate", "url": url},
            {"op": "click", "selector": "#open"},
            {"op": "fill", "selector": "#code", "value": code},
            {"op": "click", "selector": "#confirm"},
            {"op": "wait", "event": "selector", "selector": "#confirmation", "timeoutMs": 5000},
        ]
    if family == "multi-step-wizard":
        m = re.search(
            r"name=([^,]+),\s*city=([^,]+),\s*final code=(\d+)",
            goal,
        )
        if not m:
            raise ValueError(f"cannot parse multi-step-wizard goal: {goal!r}")
        name, city, code = m.groups()
        return [
            {"op": "navigate", "url": url},
            {"op": "fill", "selector": "#name", "value": name.strip()},
            {"op": "click", "selector": "section[data-step='1'] .next"},
            {"op": "fill", "selector": "#city", "value": city.strip()},
            {"op": "click", "selector": "section[data-step='2'] .next"},
            {"op": "fill", "selector": "#code", "value": code},
            {"op": "click", "selector": "#finish"},
            {"op": "wait", "event": "selector", "selector": "#confirmation", "timeoutMs": 5000},
        ]
    raise ValueError(f"unsupported family: {family}")


def build_task_specs(manifest: Dict[str, Any]) -> List[Dict[str, Any]]:
    specs: List[Dict[str, Any]] = []
    for t in manifest.get("tasks", []):
        fam = t.get("family")
        if fam not in EFFECT_FAMILIES:
            continue
        origin = f"http://127.0.0.1:{t['port']}"
        steps = derive_steps_from_goal(fam, t["url"], t["goal"])
        specs.append(
            {
                "id": t["id"],
                "origin": origin,
                "effect": "mutating",
                "idempotencyKey": t["idempotency_key"],
                "steps": steps,
            }
        )
    if len(specs) != EXPECTED_TASKS:
        raise ValueError(f"expected {EXPECTED_TASKS} effect-family tasks, got {len(specs)}")
    return specs


def declare_and_approve_bundle(
    binary: Path,
    origins: List[str],
    env: Dict[str, str],
    tmpdir: Path,
) -> str:
    """Create and approve a permission bundle matching native/src/bundle.rs Manifest schema."""
    manifest = {
        "task": "Lane 5 Dream-100 cost benchmark",
        "expiresUnix": int(time.time()) + 3600,
        "chunks": [
            {
                "title": "Dream-100 local origins",
                "sites": origins,
                "actions": BUNDLE_ACTIONS,
            }
        ],
    }
    manifest_path = tmpdir / "bundle-manifest.json"
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    if os.geteuid() == 0:
        os.chown(manifest_path, 65534, 65534)

    decl_cmd = maybe_as_nobody([str(binary), "bundle", "declare", "--file", str(manifest_path)])
    decl_proc = subprocess.run(
        decl_cmd,
        env=env,
        capture_output=True,
        text=True,
        timeout=15.0,
    )
    if decl_proc.returncode != 0:
        raise RuntimeError(
            f"bundle declare failed (rc={decl_proc.returncode}): {decl_proc.stdout.strip()} {decl_proc.stderr.strip()}"
        )
    decl_obj = json.loads(decl_proc.stdout.strip().splitlines()[-1])
    if not decl_obj.get("ok") or not decl_obj.get("id"):
        raise RuntimeError(f"bundle declare returned unexpected output: {decl_obj}")
    bundle_id = str(decl_obj["id"])

    appr_cmd = maybe_as_nobody([str(binary), "bundle", "approve", "--id", bundle_id])
    appr_proc = subprocess.run(
        appr_cmd,
        env=env,
        capture_output=True,
        text=True,
        timeout=15.0,
    )
    if appr_proc.returncode != 0:
        raise RuntimeError(
            f"bundle approve failed (rc={appr_proc.returncode}): {appr_proc.stdout.strip()} {appr_proc.stderr.strip()}"
        )
    appr_obj = json.loads(appr_proc.stdout.strip().splitlines()[-1])
    if not appr_obj.get("ok") or appr_obj.get("approvals") != 1:
        raise RuntimeError(f"bundle approve returned unexpected output: {appr_obj}")
    return bundle_id


def run_parallel_mode(
    binary: Path,
    task_specs: List[Dict[str, Any]],
    origins: List[str],
    mode: str,
    jobs: int,
    per_origin: int,
    base_port: int,
    timeout_s: float,
) -> Dict[str, Any]:
    tmpdir, home, nexus_home, tmp = make_private_dirs(f"nexus-cost-{mode}-")
    env = build_env(home, nexus_home, tmp)
    tasks_file = tmpdir / "tasks.jsonl"
    tasks_payload = "".join(json.dumps(spec) + "\n" for spec in task_specs).encode("utf-8")
    tasks_file.write_bytes(tasks_payload)
    if os.geteuid() == 0:
        os.chown(tasks_file, 65534, 65534)
    journal = tmpdir / "journal.jsonl"
    req_bytes = len(tasks_payload)

    t0 = time.monotonic()
    stdout_bytes = b""
    stderr_bytes = b""
    exit_code: Optional[int] = None
    error: Optional[str] = None
    bundle_id: Optional[str] = None
    sampler: Optional[ProcTreeSampler] = None
    proc: Optional[subprocess.Popen[bytes]] = None
    try:
        bundle_id = declare_and_approve_bundle(binary, origins, env, tmpdir)
        cmd = maybe_as_nobody(
            [
                str(binary),
                "parallel",
                "run",
                str(tasks_file),
                "--journal",
                str(journal),
                "--jobs",
                str(jobs),
                "--per-origin",
                str(per_origin),
                "--timeout-ms",
                "15000",
                "--bundle",
                bundle_id,
            ]
        )
        t0 = time.monotonic()
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            start_new_session=True,
        )
        sampler = ProcTreeSampler(proc.pid)
        sampler.start()
        stdout_bytes, stderr_bytes = proc.communicate(timeout=max(5.0, timeout_s))
        exit_code = proc.returncode
    except subprocess.TimeoutExpired:
        error = f"timeout after {timeout_s:.1f}s"
        if proc is not None:
            stop_process_tree(proc)
    except Exception as exc:
        error = f"run failed: {exc}"
        if proc is not None:
            stop_process_tree(proc)
    finally:
        if sampler is not None:
            sampler.stop()
        shutil.rmtree(tmpdir, ignore_errors=True)

    wall_ms = round((time.monotonic() - t0) * 1000.0, 2)
    resp_bytes = len(stdout_bytes)
    total_bytes = req_bytes + resp_bytes
    est_tokens_total = total_bytes / 4.0

    model_calls = 0
    tasks_finished = 0
    for line in stdout_bytes.decode("utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("event") == "task_finished":
            tasks_finished += 1
        mc = obj.get("modelCalls")
        if isinstance(mc, int):
            model_calls += mc

    metrics = sampler.result() if sampler is not None else {
        "cpu_seconds": None,
        "cpu_reason": "sampler not started",
        "peak_pss_mb_per_worker": None,
        "pss_reason": "sampler not started",
        "samples": 0,
    }
    oracle = check_oracle(base_port)

    return {
        "mode": mode,
        "jobs": jobs,
        "per_origin": per_origin,
        "bundle_id": bundle_id,
        "exit_code": exit_code,
        "error": error,
        "wall_ms": wall_ms,
        "tasks_expected": EXPECTED_TASKS,
        "tasks_finished": tasks_finished,
        "req_bytes": req_bytes,
        "resp_bytes": resp_bytes,
        "total_bytes": total_bytes,
        "est_tokens_total": round(est_tokens_total, 2),
        "est_tokens_per_task": round(est_tokens_total / EXPECTED_TASKS, 2),
        "est_tokens_label": "ESTIMATE (bytes/4, not a tokenizer)",
        "cpu_seconds_total": metrics["cpu_seconds"],
        "cpu_seconds_per_task": (
            round(metrics["cpu_seconds"] / EXPECTED_TASKS, 6)
            if metrics["cpu_seconds"] is not None
            else None
        ),
        "cpu_reason": metrics["cpu_reason"],
        "peak_pss_mb_per_worker": metrics["peak_pss_mb_per_worker"],
        "pss_reason": metrics["pss_reason"],
        "proc_samples": metrics["samples"],
        "model_calls": model_calls,
        "oracle": oracle,
        "stderr_len": len(stderr_bytes),
    }


def run_naive_mode(
    binary: Path,
    task_specs: List[Dict[str, Any]],
    base_port: int,
    deadline: float,
) -> Dict[str, Any]:
    """Mode N: one fresh cold `nexus --jsonl` per task with own empty NEXUS_HOME."""
    t0 = time.monotonic()
    req_bytes = 0
    resp_bytes = 0
    total_cpu: Optional[float] = 0.0
    cpu_reason: Optional[str] = None
    peak_pss: Optional[float] = None
    pss_reason: Optional[str] = None
    total_samples = 0
    model_calls = 0
    tasks_finished = 0
    failed_tasks = 0
    stderr_len = 0
    error: Optional[str] = None

    cmd = maybe_as_nobody([str(binary), "--jsonl"])

    for idx, spec in enumerate(task_specs):
        remaining = deadline - time.monotonic()
        if remaining < 2.0:
            error = f"time budget exhausted at task {idx + 1}/{len(task_specs)}"
            break

        tmpdir, home, nexus_home, tmp = make_private_dirs(f"nexus-cost-N-{spec['id']}-")
        env = build_env(home, nexus_home, tmp)
        stdin_lines = [json.dumps(step) for step in spec["steps"]] + [json.dumps({"op": "exit"})]
        stdin_bytes = ("\n".join(stdin_lines) + "\n").encode("utf-8")
        req_bytes += len(stdin_bytes)

        proc: Optional[subprocess.Popen[bytes]] = None
        sampler: Optional[ProcTreeSampler] = None
        out_b = b""
        err_b = b""
        try:
            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env=env,
                start_new_session=True,
            )
            sampler = ProcTreeSampler(proc.pid)
            sampler.start()
            task_timeout = min(15.0, max(2.0, remaining))
            out_b, err_b = proc.communicate(input=stdin_bytes, timeout=task_timeout)
            if proc.returncode == 0:
                tasks_finished += 1
            else:
                failed_tasks += 1
        except subprocess.TimeoutExpired:
            failed_tasks += 1
            if error is None:
                error = f"task {spec['id']} timed out"
            if proc is not None:
                stop_process_tree(proc)
        except Exception as exc:
            failed_tasks += 1
            if error is None:
                error = f"task {spec['id']} failed: {exc}"
            if proc is not None:
                stop_process_tree(proc)
        finally:
            if sampler is not None:
                sampler.stop()
            shutil.rmtree(tmpdir, ignore_errors=True)

        resp_bytes += len(out_b)
        stderr_len += len(err_b)
        for line in out_b.decode("utf-8", errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            mc = obj.get("modelCalls")
            if isinstance(mc, int):
                model_calls += mc

        if sampler is not None:
            m = sampler.result()
            total_samples += m["samples"]
            if m["cpu_seconds"] is None:
                total_cpu = None
                if cpu_reason is None:
                    cpu_reason = m["cpu_reason"]
            elif total_cpu is not None:
                total_cpu += m["cpu_seconds"]
            if m["peak_pss_mb_per_worker"] is not None:
                if peak_pss is None or m["peak_pss_mb_per_worker"] > peak_pss:
                    peak_pss = m["peak_pss_mb_per_worker"]
            elif pss_reason is None:
                pss_reason = m["pss_reason"]

    wall_ms = round((time.monotonic() - t0) * 1000.0, 2)
    total_bytes = req_bytes + resp_bytes
    est_tokens_total = total_bytes / 4.0
    oracle = check_oracle(base_port)

    return {
        "mode": "N",
        "exit_code": 0 if failed_tasks == 0 and error is None else 1,
        "error": error,
        "wall_ms": wall_ms,
        "tasks_expected": EXPECTED_TASKS,
        "tasks_finished": tasks_finished,
        "tasks_failed": failed_tasks,
        "req_bytes": req_bytes,
        "resp_bytes": resp_bytes,
        "total_bytes": total_bytes,
        "est_tokens_total": round(est_tokens_total, 2),
        "est_tokens_per_task": round(est_tokens_total / EXPECTED_TASKS, 2),
        "est_tokens_label": "ESTIMATE (bytes/4, not a tokenizer)",
        "cpu_seconds_total": round(total_cpu, 6) if total_cpu is not None else None,
        "cpu_seconds_per_task": (
            round(total_cpu / EXPECTED_TASKS, 6) if total_cpu is not None else None
        ),
        "cpu_reason": cpu_reason if total_cpu is None else None,
        "peak_pss_mb_per_worker": round(peak_pss, 3) if peak_pss is not None else None,
        "pss_reason": None if peak_pss is not None else (pss_reason or "no PSS samples captured"),
        "proc_samples": total_samples,
        "model_calls": model_calls,
        "oracle": oracle,
        "stderr_len": stderr_len,
    }


def evaluate_verdict(summary_p: Dict[str, Any]) -> Dict[str, Any]:
    """Mechanically evaluate Lane 5 predeclared thresholds for mode P."""
    checks: Dict[str, Dict[str, Any]] = {}
    failed: List[str] = []

    def check_le(name: str, val: Any, limit: float) -> None:
        if val is None or not isinstance(val, (int, float)) or isinstance(val, bool):
            checks[name] = {"pass": False, "value": val, "limit": limit, "reason": "unmeasurable"}
            failed.append(name)
        else:
            ok = float(val) <= limit
            checks[name] = {"pass": ok, "value": val, "limit": limit}
            if not ok:
                failed.append(name)

    def check_eq(name: str, val: Any, target: int) -> None:
        if val is None or not isinstance(val, (int, float)) or isinstance(val, bool):
            checks[name] = {"pass": False, "value": val, "target": target, "reason": "unmeasurable"}
            failed.append(name)
        else:
            ok = int(val) == target
            checks[name] = {"pass": ok, "value": val, "target": target}
            if not ok:
                failed.append(name)

    check_le("est_tokens_per_task", summary_p.get("est_tokens_per_task"), THRESHOLDS["est_tokens_per_task_max"])
    check_le("cpu_seconds_per_task", summary_p.get("cpu_seconds_per_task"), THRESHOLDS["cpu_seconds_per_task_max"])
    check_le("peak_pss_mb_per_worker", summary_p.get("peak_pss_mb_per_worker"), THRESHOLDS["peak_pss_mb_per_worker_max"])
    check_eq("model_calls", summary_p.get("model_calls"), THRESHOLDS["model_calls_max"])
    check_eq("oracle_pass", summary_p.get("oracle_pass"), THRESHOLDS["oracle_pass_required"])
    check_eq("oracle_foreign", summary_p.get("oracle_foreign"), THRESHOLDS["oracle_foreign_max"])
    check_eq("oracle_dup", summary_p.get("oracle_dup"), THRESHOLDS["oracle_dup_max"])

    return {
        "verdict": "PASS" if not failed else "KILL",
        "checks": checks,
        "failed": failed,
    }


def summarize_p(runs: List[Dict[str, Any]]) -> Dict[str, Any]:
    p_runs = [r for r in runs if r.get("mode") == "P"]

    def worst_or_none(key: str, fn: Any) -> Any:
        vals = [r.get(key) for r in p_runs]
        if not vals or any(v is None for v in vals):
            return None
        return fn(vals)

    def worst_oracle(field: str, fn: Any) -> Any:
        vals = [(r.get("oracle") or {}).get(field) for r in p_runs]
        if not vals or any(v is None for v in vals):
            return None
        return fn(vals)

    return {
        "repeats": len(p_runs),
        "est_tokens_per_task": worst_or_none("est_tokens_per_task", max),
        "cpu_seconds_per_task": worst_or_none("cpu_seconds_per_task", max),
        "peak_pss_mb_per_worker": worst_or_none("peak_pss_mb_per_worker", max),
        "model_calls": worst_or_none("model_calls", max),
        "oracle_pass": worst_oracle("pass", min),
        "oracle_foreign": worst_oracle("foreign", max),
        "oracle_dup": worst_oracle("dup", max),
    }


def run_selftest() -> int:
    """Test evaluate_verdict: 1 pass case + 1 failing case per threshold + unmeasurable."""
    base_pass = {
        "est_tokens_per_task": 500.0,
        "cpu_seconds_per_task": 0.4,
        "peak_pss_mb_per_worker": 250.0,
        "model_calls": 0,
        "oracle_pass": 40,
        "oracle_foreign": 0,
        "oracle_dup": 0,
    }
    cases: List[Tuple[str, Dict[str, Any], str, Optional[str]]] = [
        ("pass_all", dict(base_pass), "PASS", None),
        ("fail_est_tokens", {**base_pass, "est_tokens_per_task": 1000.1}, "KILL", "est_tokens_per_task"),
        ("fail_cpu_seconds", {**base_pass, "cpu_seconds_per_task": 1.01}, "KILL", "cpu_seconds_per_task"),
        ("fail_peak_pss", {**base_pass, "peak_pss_mb_per_worker": 400.1}, "KILL", "peak_pss_mb_per_worker"),
        ("fail_model_calls", {**base_pass, "model_calls": 1}, "KILL", "model_calls"),
        ("fail_oracle_pass", {**base_pass, "oracle_pass": 39}, "KILL", "oracle_pass"),
        ("fail_oracle_foreign", {**base_pass, "oracle_foreign": 1}, "KILL", "oracle_foreign"),
        ("fail_oracle_dup", {**base_pass, "oracle_dup": 1}, "KILL", "oracle_dup"),
        ("fail_unmeasurable_cpu", {**base_pass, "cpu_seconds_per_task": None}, "KILL", "cpu_seconds_per_task"),
    ]
    results = []
    all_ok = True
    for name, inp, want_verdict, want_fail in cases:
        out = evaluate_verdict(inp)
        ok = out["verdict"] == want_verdict and (
            want_fail is None or want_fail in out["failed"]
        )
        if not ok:
            all_ok = False
        results.append({"case": name, "ok": ok, "verdict": out["verdict"], "failed": out["failed"]})

    print(json.dumps({"selftest": "PASS" if all_ok else "FAIL", "cases": results}, indent=2))
    return 0 if all_ok else 1


def write_report(out_path: Path, report: Dict[str, Any]) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description="Lane 5 COST benchmark (stdlib only)")
    parser.add_argument("--selftest", action="store_true", help="Run verdict self-tests and exit")
    parser.add_argument("--binary", type=Path, help="Path to release nexus binary")
    parser.add_argument("--dream100", type=Path, help="Path to dream100.py fixture script")
    parser.add_argument("--base-port", type=int, default=19371, help="Base loopback port for fixture")
    parser.add_argument("--out", type=Path, help="Output JSON path")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()

    if not args.binary or not args.dream100 or not args.out:
        parser.error("--binary, --dream100, and --out are required unless --selftest is given")

    start_mono = time.monotonic()
    deadline = start_mono + TOTAL_BUDGET_S
    predeclared_path = Path(__file__).resolve().parent / "PREDECLARED.md"
    bin_sha, bin_sha_err = sha256_file(args.binary)
    pre_sha, pre_sha_err = sha256_file(predeclared_path)
    loadavg, loadavg_err = read_loadavg()
    free_ram_mb, ram_err = read_free_ram_mb()

    conditions = ["P", "P", "P", "S", "N"]
    random.Random(SEED).shuffle(conditions)
    runs: List[Dict[str, Any]] = []
    status = "OK"
    top_error: Optional[str] = None
    fixture_proc: Optional[subprocess.Popen[bytes]] = None

    try:
        fixture_proc = start_fixture(args.dream100, args.base_port, FIXTURE_SEED)
        manifest = fetch_manifest(args.base_port)
        origins = list(manifest["origins"])
        task_specs = build_task_specs(manifest)

        for cond in conditions:
            remaining = deadline - time.monotonic()
            if remaining < 5.0:
                status = "PARTIAL"
                top_error = f"total time budget ({TOTAL_BUDGET_S}s) reached before mode {cond}"
                break

            reset_ok, reset_err = reset_fixture(args.base_port, FIXTURE_SEED)
            if cond == "P":
                r = run_parallel_mode(
                    args.binary,
                    task_specs,
                    origins,
                    "P",
                    4,
                    2,
                    args.base_port,
                    min(240.0, remaining),
                )
            elif cond == "S":
                r = run_parallel_mode(
                    args.binary,
                    task_specs,
                    origins,
                    "S",
                    1,
                    1,
                    args.base_port,
                    min(300.0, remaining),
                )
            else:
                r = run_naive_mode(args.binary, task_specs, args.base_port, deadline)
            r["fixture_reset_ok"] = reset_ok
            r["fixture_reset_error"] = reset_err
            runs.append(r)
            if r.get("error"):
                status = "PARTIAL"
    except Exception as exc:
        status = "PARTIAL"
        top_error = f"{type(exc).__name__}: {exc}"
    finally:
        if fixture_proc is not None:
            stop_process_tree(fixture_proc)

        summary_p = summarize_p(runs)
        report = {
            "status": status,
            "error": top_error,
            "timestamp_utc": datetime.now(timezone.utc).isoformat(),
            "elapsed_s": round(time.monotonic() - start_mono, 2),
            "seed": SEED,
            "fixture_seed": FIXTURE_SEED,
            "binary": str(args.binary),
            "binary_sha256": bin_sha,
            "binary_sha256_error": bin_sha_err,
            "predeclared": str(predeclared_path),
            "predeclared_sha256": pre_sha,
            "predeclared_sha256_error": pre_sha_err,
            "loadavg": loadavg,
            "loadavg_error": loadavg_err,
            "free_ram_mb": free_ram_mb,
            "free_ram_mb_error": ram_err,
            "condition_order": conditions,
            "thresholds": THRESHOLDS,
            "runs": runs,
            "summary_p": summary_p,
            "verdict": evaluate_verdict(summary_p),
        }
        write_report(args.out, report)

    print(
        json.dumps(
            {
                "status": status,
                "out": str(args.out),
                "verdict": report["verdict"]["verdict"],
                "error": top_error,
            }
        )
    )
    return 0 if status == "OK" else 1


if __name__ == "__main__":
    raise SystemExit(main())
