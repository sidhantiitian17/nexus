#!/usr/bin/env node
/**
 * Standalone deterministic Section 18 comparative benchmark harness.
 *
 * Benchmarks independently on equivalent synthetic workloads (zero models,
 * zero network calls, zero private data, zero production source edits):
 *   - Nexus baseline binary (CLI mode; verifies MCP research absence)
 *   - Nexus MCP binary (CLI mode + persistent stdio MCP --research mode)
 *   - Any follow-on Nexus candidate binaries via --candidate / --candidate-*
 *   - Pinned @iqidis/blackboard-mcp extracted via `git archive` from commit
 *     df4904836f9132288ecc110192798d59ab00f943 (reuses reference isolation)
 *   - Optional stdlib-only IRYS Python Blackboard component benchmark
 *
 * Outputs sanitized raw metrics, summary JSON, and CSV with NO local absolute
 * paths, usernames, or hostnames.
 */

import { spawn, spawnSync } from "node:child_process";
import { createHash, createHmac } from "node:crypto";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
  appendFileSync,
} from "node:fs";
import { cpus, platform, release, arch, totalmem, tmpdir, homedir, hostname } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const PINNED_IRYS_SHA = "df4904836f9132288ecc110192798d59ab00f943";
const IRYS_SUBDIR = "packages/blackboard-mcp";
const INSTALL_SCRIPT_KEYS = ["preinstall", "install", "postinstall"];

// Synthetic documents shared across all targets.
const SYNTH_DOCS = {
  northUrl: "https://north.example/cache-notes",
  northSubUrl: "https://sub.north.example/cache-notes",
  northName: "synthetic-north-notes.md",
  northText: [
    "# Synthetic North Cache Notes",
    "",
    "## Summary",
    "Synthetic Service North handled 12,000 req/s in the lab replay with occasional latency spikes under burst failover.",
    "",
    "## Throughput",
    "Peak synthetic latency reached 185 ms p99 during retry amplification.",
    "",
    "## Cost",
    "Projected monthly synthetic compute spend for North is $14,200.",
  ].join("\n"),
  southUrl: "https://south.example/cache-notes",
  southSubUrl: "https://sub.south.example/cache-notes",
  southName: "synthetic-south-notes.md",
  southText: [
    "Synthetic Service South held steady at 42 ms p99 latency during the identical synthetic replay.",
    "Projected monthly synthetic compute spend for South is $10,800 with simpler shard warm-up.",
    "Cold-start recovery under empty cache has not yet been benchmarked.",
  ].join("\n"),
  corrobUrl: "https://telemetry.other-org.example/south-replay",
  corrobText:
    "Independent synthetic telemetry confirmed Service South stayed at 42 ms p99 under the replay load.",
  cleanUrl: "https://clean.example/baseline-notes",
  cleanCorrobUrl: "https://verify.independent-org.example/baseline-check",
  cleanText: "Clean synthetic baseline document reporting 42 ms p99 steady latency.",
  cleanCorrobText: "Independent synthetic verification confirming 42 ms p99 steady latency.",
};

function parseCandidateSpec(spec) {
  const parts = spec.split(",").map((s) => s.trim()).filter(Boolean);
  const obj = { label: "", bin: "", rev: "unspecified", modes: ["cli", "mcp"] };
  for (const part of parts) {
    const eq = part.indexOf("=");
    if (eq === -1) {
      throw new Error(`Invalid --candidate spec (expected key=value pairs): ${spec}`);
    }
    const k = part.slice(0, eq).trim();
    const v = part.slice(eq + 1).trim();
    if (k === "label") obj.label = v;
    else if (k === "bin" || k === "path") obj.bin = resolve(v);
    else if (k === "rev" || k === "revision") obj.rev = v;
    else if (k === "modes") obj.modes = v.split("|").map((m) => m.trim()).filter(Boolean);
    else throw new Error(`Unknown key "${k}" in --candidate spec: ${spec}`);
  }
  if (!obj.label || !obj.bin) {
    throw new Error(`--candidate requires label=... and bin=...: ${spec}`);
  }
  return obj;
}

function parseArgs(argv) {
  const opts = {
    runs: 3,
    allowFewRuns: false,
    nexusTargets: [],
    irysSourceRepo: null,
    irysOffline: true,
    skipIrysMcp: false,
    skipIrysPython: false,
    pythonBin: null,
    outDir: resolve(__dirname, "..", "results", "section18"),
  };

  let baselineBin = null;
  let baselineRev = "unspecified";
  let mcpBin = null;
  let mcpRev = "unspecified";
  let singleCandLabel = null;
  let singleCandBin = null;
  let singleCandRev = "unspecified";
  let singleCandModes = ["cli", "mcp"];

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const next = () => {
      const v = argv[++i];
      if (!v || v.startsWith("--")) throw new Error(`Missing value for ${arg}`);
      return v;
    };
    if (arg === "--runs") {
      opts.runs = Number.parseInt(next(), 10);
    } else if (arg === "--allow-few-runs") {
      opts.allowFewRuns = true;
    } else if (arg === "--nexus-baseline") {
      baselineBin = resolve(next());
    } else if (arg === "--nexus-baseline-rev") {
      baselineRev = next();
    } else if (arg === "--nexus-mcp") {
      mcpBin = resolve(next());
    } else if (arg === "--nexus-mcp-rev") {
      mcpRev = next();
    } else if (arg === "--candidate") {
      opts.nexusTargets.push(parseCandidateSpec(next()));
    } else if (arg === "--candidate-label") {
      singleCandLabel = next();
    } else if (arg === "--candidate-bin") {
      singleCandBin = resolve(next());
    } else if (arg === "--candidate-rev") {
      singleCandRev = next();
    } else if (arg === "--candidate-modes") {
      singleCandModes = next().split(",").map((m) => m.trim()).filter(Boolean);
    } else if (arg === "--irys-source-repo") {
      opts.irysSourceRepo = resolve(next());
    } else if (arg === "--irys-online") {
      opts.irysOffline = false;
    } else if (arg === "--irys-offline") {
      opts.irysOffline = true;
    } else if (arg === "--skip-irys-mcp") {
      opts.skipIrysMcp = true;
    } else if (arg === "--skip-irys-python") {
      opts.skipIrysPython = true;
    } else if (arg === "--python") {
      opts.pythonBin = next();
    } else if (arg === "--out-dir") {
      opts.outDir = resolve(next());
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        [
          "Usage: node benchmarks/compare/run-comparison.mjs [options]",
          "  --runs N                               Runs per target (default 3, must be >=3)",
          "  --nexus-baseline PATH                  Baseline Nexus binary",
          "  --nexus-baseline-rev REV               Revision label for baseline binary",
          "  --nexus-mcp PATH                       Nexus MCP binary",
          "  --nexus-mcp-rev REV                    Revision label for MCP binary",
          "  --candidate label=NAME,bin=PATH,rev=REV[,modes=cli|mcp]",
          "                                         Repeatable follow-on candidate binary",
          "  --candidate-label NAME --candidate-bin PATH --candidate-rev REV [--candidate-modes cli,mcp]",
          "                                         Single follow-on candidate shorthand",
          "  --irys-source-repo DIR                 Pinned irys-stateful-swarms checkout",
          "  --irys-offline | --irys-online         npm ci mode (default: --irys-offline)",
          "  --skip-irys-mcp                        Skip @iqidis/blackboard-mcp",
          "  --skip-irys-python                     Skip stdlib IRYS Python Blackboard",
          "  --python BIN                           Python 3.12+ binary for component bench",
          "  --out-dir DIR                          Output directory (default benchmarks/results/section18)",
        ].join("\n"),
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  if (!Number.isInteger(opts.runs) || opts.runs < (opts.allowFewRuns ? 1 : 3)) {
    throw new Error(`--runs must be an integer >= 3 (got ${opts.runs})`);
  }

  const targets = [];
  if (baselineBin) {
    targets.push({ label: "nexus-baseline", bin: baselineBin, rev: baselineRev, modes: ["cli", "mcp-check"] });
  }
  if (mcpBin) {
    targets.push({ label: "nexus-mcp", bin: mcpBin, rev: mcpRev, modes: ["cli", "mcp"] });
  }
  if (singleCandBin) {
    targets.push({
      label: singleCandLabel || "nexus-candidate",
      bin: singleCandBin,
      rev: singleCandRev,
      modes: singleCandModes,
    });
  }
  targets.push(...opts.nexusTargets);
  opts.nexusTargets = targets;

  return opts;
}

function sha256Hex(bufOrStr) {
  return createHash("sha256").update(bufOrStr).digest("hex");
}

function sha256File(filePath) {
  return sha256Hex(readFileSync(filePath));
}

function hmacHex(keyBuf, msgBuf) {
  return createHmac("sha256", keyBuf).update(msgBuf).digest("hex");
}

function percentile(values, p) {
  if (values.length === 0) return 0;
  const s = [...values].sort((a, b) => a - b);
  if (s.length === 1) return round3(s[0]);
  const idx = (s.length - 1) * p;
  const lo = Math.floor(idx);
  const hi = Math.ceil(idx);
  if (lo === hi) return round3(s[lo]);
  return round3(s[lo] + (s[hi] - s[lo]) * (idx - lo));
}

function round3(x) {
  return Math.round(x * 1000) / 1000;
}

function summarize(values) {
  if (values.length === 0) {
    return { count: 0, min: 0, max: 0, mean: 0, stdev: 0, p50: 0, p95: 0 };
  }
  const mean = values.reduce((a, b) => a + b, 0) / values.length;
  const variance =
    values.length > 1
      ? values.reduce((acc, v) => acc + (v - mean) ** 2, 0) / (values.length - 1)
      : 0;
  return {
    count: values.length,
    min: round3(Math.min(...values)),
    max: round3(Math.max(...values)),
    mean: round3(mean),
    stdev: round3(Math.sqrt(variance)),
    p50: percentile(values, 0.5),
    p95: percentile(values, 0.95),
  };
}

function dirSizeBytes(dirPath) {
  if (!existsSync(dirPath)) return 0;
  let total = 0;
  for (const entry of readdirSync(dirPath, { withFileTypes: true })) {
    const full = join(dirPath, entry.name);
    if (entry.isDirectory()) total += dirSizeBytes(full);
    else if (entry.isFile()) total += statSync(full).size;
  }
  return total;
}

function readVmHwmKib(pid) {
  try {
    const status = readFileSync(`/proc/${pid}/status`, "utf8");
    const m = status.match(/^VmHWM:\s+(\d+)\s+kB/m);
    return m ? Number.parseInt(m[1], 10) : null;
  } catch {
    return null;
  }
}

/** Seed STATE-AUTH-01 HMAC-chained extract record matching native/tests/research_mcp.rs. */
function seedExtract(homeDir, url, text, truncated = false) {
  mkdirSync(homeDir, { recursive: true, mode: 0o700 });
  chmodSync(homeDir, 0o700);
  const keyPath = join(homeDir, "state.key");
  let key;
  if (existsSync(keyPath)) {
    key = Buffer.from(readFileSync(keyPath, "utf8").trim(), "hex");
  } else {
    key = Buffer.alloc(32, 0x42);
    writeFileSync(keyPath, key.toString("hex"), { encoding: "utf8", mode: 0o600 });
    chmodSync(keyPath, 0o600);
  }
  const regPath = join(homeDir, "extracts.jsonl");
  let prev;
  if (existsSync(regPath)) {
    const lines = readFileSync(regPath, "utf8").trim().split("\n");
    const last = JSON.parse(lines[lines.length - 1]);
    prev = last.mac;
  } else {
    prev = hmacHex(key, Buffer.from("nexus-state-genesis-v1:extracts", "utf8"));
  }
  const hash = sha256Hex(Buffer.from(text, "utf8"));
  const ts = Math.floor(Date.now() / 1000);
  const bytes = Buffer.byteLength(text, "utf8");
  const canonical =
    `{"hash":${JSON.stringify(hash)},"url":${JSON.stringify(url)},` +
    `"ts":${ts},"bytes":${bytes},"truncated":${truncated},"prev":${JSON.stringify(prev)}}`;
  const msg = Buffer.concat([Buffer.from(prev, "hex"), Buffer.from(canonical, "utf8")]);
  const mac = hmacHex(key, msg);
  const line =
    `{"hash":${JSON.stringify(hash)},"url":${JSON.stringify(url)},` +
    `"ts":${ts},"bytes":${bytes},"truncated":${truncated},"prev":${JSON.stringify(prev)},` +
    `"mac":${JSON.stringify(mac)}}\n`;
  appendFileSync(regPath, line, { encoding: "utf8", mode: 0o600 });
  chmodSync(regPath, 0o600);
  return hash;
}

function nowNs() {
  return process.hrtime.bigint();
}

function elapsedMs(startNs) {
  return Number(process.hrtime.bigint() - startNs) / 1e6;
}

function runNexusCli(binPath, homeDir, args) {
  const t0 = nowNs();
  const res = spawnSync(binPath, args, {
    encoding: "utf8",
    env: {
      PATH: process.env.PATH || "/usr/bin:/bin",
      NEXUS_HOME: homeDir,
      HOME: homeDir,
      TZ: "UTC",
    },
    maxBuffer: 10 * 1024 * 1024,
  });
  const ms = elapsedMs(t0);
  const stdout = (res.stdout || "").trim();
  const stderr = (res.stderr || "").trim();
  let parsed = null;
  try {
    parsed = stdout ? JSON.parse(stdout) : null;
  } catch {
    parsed = null;
  }
  return {
    status: res.status ?? -1,
    ms,
    payloadBytes: Buffer.byteLength(stdout, "utf8"),
    stderrBytes: Buffer.byteLength(stderr, "utf8"),
    parsed,
  };
}

function measureNexusCliRssKib(binPath, homeDir, args) {
  if (!existsSync("/usr/bin/time")) return null;
  const res = spawnSync("/usr/bin/time", ["-f", "%M", binPath, ...args], {
    encoding: "utf8",
    env: {
      PATH: process.env.PATH || "/usr/bin:/bin",
      NEXUS_HOME: homeDir,
      HOME: homeDir,
      TZ: "UTC",
    },
  });
  const lines = (res.stderr || "").trim().split("\n");
  const last = Number.parseInt(lines[lines.length - 1], 10);
  return Number.isFinite(last) ? last : null;
}

class JsonRpcStdioClient {
  constructor(command, args, env, cwd) {
    this.command = command;
    this.args = args;
    this.env = env;
    this.cwd = cwd;
    this.nextId = 1;
    this.buffer = "";
    this.stderrBytes = 0;
    this.pending = new Map();
    this.proc = null;
    this.peakRssKib = null;
  }

  start() {
    this.proc = spawn(this.command, this.args, {
      cwd: this.cwd,
      env: this.env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.proc.stdout.setEncoding("utf8");
    this.proc.stdout.on("data", (chunk) => {
      this.buffer += chunk;
      let nl;
      while ((nl = this.buffer.indexOf("\n")) !== -1) {
        const line = this.buffer.slice(0, nl).trim();
        this.buffer = this.buffer.slice(nl + 1);
        if (!line) continue;
        let msg;
        try {
          msg = JSON.parse(line);
        } catch (err) {
          this.rejectAll(new Error(`Invalid JSON stdout: ${err.message}`));
          return;
        }
        if (Object.hasOwn(msg, "id") && this.pending.has(msg.id)) {
          const entry = this.pending.get(msg.id);
          this.pending.delete(msg.id);
          clearTimeout(entry.timer);
          entry.resolve({ msg, rawBytes: Buffer.byteLength(line, "utf8") });
        }
      }
    });
    this.proc.stderr.on("data", (chunk) => {
      this.stderrBytes += chunk.length;
    });
    this.proc.on("exit", (code, signal) => {
      if (this.pending.size > 0) {
        this.rejectAll(new Error(`Server exited early (code=${code}, signal=${signal})`));
      }
    });
  }

  rejectAll(err) {
    for (const e of this.pending.values()) {
      clearTimeout(e.timer);
      e.reject(err);
    }
    this.pending.clear();
  }

  request(method, params, timeoutMs = 10_000) {
    const id = this.nextId++;
    const t0 = nowNs();
    return new Promise((resolveP, rejectP) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        rejectP(new Error(`Timeout waiting for ${method} (id=${id})`));
      }, timeoutMs);
      this.pending.set(id, {
        resolve: ({ msg, rawBytes }) => resolveP({ msg, rawBytes, ms: elapsedMs(t0) }),
        reject: rejectP,
        timer,
      });
      this.proc.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    });
  }

  notify(method, params) {
    const payload = params === undefined ? { jsonrpc: "2.0", method } : { jsonrpc: "2.0", method, params };
    this.proc.stdin.write(`${JSON.stringify(payload)}\n`);
  }

  samplePeakRss() {
    if (this.proc && this.proc.pid) {
      const rss = readVmHwmKib(this.proc.pid);
      if (rss !== null && (this.peakRssKib === null || rss > this.peakRssKib)) {
        this.peakRssKib = rss;
      }
    }
  }

  async close() {
    this.samplePeakRss();
    const proc = this.proc;
    this.proc = null;
    if (!proc || proc.exitCode !== null || proc.signalCode !== null) return;
    await new Promise((resolveP) => {
      const timer = setTimeout(() => {
        if (proc.exitCode === null && proc.signalCode === null) proc.kill("SIGTERM");
      }, 2000);
      proc.once("exit", () => {
        clearTimeout(timer);
        resolveP();
      });
      proc.stdin.end();
    });
  }
}

async function openNexusMcp(binPath, homeDir, extraArgs) {
  const client = new JsonRpcStdioClient(
    binPath,
    ["--mcp", ...extraArgs],
    {
      PATH: process.env.PATH || "/usr/bin:/bin",
      NEXUS_HOME: homeDir,
      HOME: homeDir,
      TZ: "UTC",
    },
    homeDir,
  );
  client.start();
  await client.request("initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "nexus-section18-bench", version: "1.0.0" },
  });
  client.notify("notifications/initialized");
  return client;
}

function parseNexusMcpTool(resp) {
  const { msg, rawBytes, ms } = resp;
  if (msg.error) {
    return { rpcError: msg.error, isError: true, parsed: null, textBytes: 0, rawBytes, ms };
  }
  const text = msg.result?.content?.[0]?.text || "";
  let parsed = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = null;
  }
  return {
    rpcError: null,
    isError: Boolean(msg.result?.isError),
    parsed,
    textBytes: Buffer.byteLength(text, "utf8"),
    rawBytes,
    ms,
  };
}

function runNexusCliSingle(target, runIdx, sampleRss = false) {
  const home = mkdtempSync(join(tmpdir(), `nx-cli-${target.label}-r${runIdx}-`));
  const cleanHome = mkdtempSync(join(tmpdir(), `nx-cli-clean-${target.label}-r${runIdx}-`));
  const ops = [];
  let payloadBytes = 0;
  let rssKib = null;
  const wallT0 = nowNs();

  const call = (args) => {
    const r = runNexusCli(target.bin, home, args);
    ops.push(r.ms);
    payloadBytes += r.payloadBytes;
    return r;
  };

  try {
    const northHash = seedExtract(home, SYNTH_DOCS.northUrl, SYNTH_DOCS.northText);
    const southHash = seedExtract(home, SYNTH_DOCS.southUrl, SYNTH_DOCS.southText);
    const corrobHash = seedExtract(home, SYNTH_DOCS.corrobUrl, SYNTH_DOCS.corrobText);
    const fakeHash = "0".repeat(64);

    // 1. Empty readiness
    const emptyDigest = call(["ledger", "digest"]);
    const emptyReady = Boolean(emptyDigest.parsed?.result?.ready);

    // 2. Claim doc_1 under worker-a
    const claimA = call(["ledger", "claim", "--agent", "worker-a", "--scope", SYNTH_DOCS.northUrl, "--question", "q1"]);

    // 3. Duplicate claim doc_1 under worker-b
    const claimDup = call(["ledger", "claim", "--agent", "worker-b", "--scope", SYNTH_DOCS.northUrl, "--question", "q1"]);
    const dupClaimRejected = claimDup.parsed?.result?.claimed === false;

    // 4. Typed OBSERVED note (non-fact)
    call(["ledger", "note", "--kind", "OBSERVED", "--agent", "worker-a", "--scope", SYNTH_DOCS.northUrl, "--question", "q1", "--text", "Synthetic doc_1 registered"]);

    // 5. Negative probe: unverified/unbound FACT + loopback URL
    const factNoHash = call(["ledger", "note", "--kind", "FACT", "--agent", "worker-a", "--scope", SYNTH_DOCS.northUrl, "--question", "q1", "--text", "Unbound fact", "--citation", SYNTH_DOCS.northUrl]);
    const factFakeHash = call(["ledger", "note", "--kind", "FACT", "--agent", "worker-a", "--scope", SYNTH_DOCS.northUrl, "--question", "q1", "--text", "Fake hash fact", "--citation", SYNTH_DOCS.northUrl, "--hash", fakeHash]);
    const factLoopback = call(["ledger", "note", "--kind", "FACT", "--agent", "worker-a", "--scope", SYNTH_DOCS.northUrl, "--question", "q1", "--text", "Loopback fact", "--citation", "http://127.0.0.1/notes", "--hash", northHash]);
    const unverifiedRefused =
      factNoHash.parsed?.ok === false &&
      factFakeHash.parsed?.ok === false &&
      factLoopback.parsed?.ok === false;

    // 6-7. Valid bound FACT #1 (North) and FACT #2 (South)
    const fact1 = call(["ledger", "note", "--kind", "FACT", "--agent", "worker-a", "--scope", SYNTH_DOCS.northUrl, "--question", "q1", "--text", "North peak latency 185 ms p99", "--citation", SYNTH_DOCS.northUrl, "--hash", northHash]);
    const fact2 = call(["ledger", "note", "--kind", "FACT", "--agent", "worker-a", "--scope", SYNTH_DOCS.southUrl, "--question", "q1", "--text", "South steady latency 42 ms p99", "--citation", SYNTH_DOCS.southUrl, "--hash", southHash]);
    const fact1Seq = fact1.parsed?.result?.note?.seq;
    const fact2Seq = fact2.parsed?.result?.note?.seq;

    // 8. Negative probe: self-corroboration
    const selfCorrob = call(["ledger", "corroborate", "--agent", "worker-a", "--target", String(fact2Seq), "--citation", SYNTH_DOCS.corrobUrl, "--hash", corrobHash]);
    const selfCorrobRefused = selfCorrob.parsed?.ok === false && selfCorrob.parsed?.error?.code === "RESEARCH_SELF_CORROBORATION";

    // 9. Negative probe: same-host corroboration (subdomain)
    const southSubHash = seedExtract(home, SYNTH_DOCS.southSubUrl, SYNTH_DOCS.southText);
    const sameHost = call(["ledger", "corroborate", "--agent", "worker-b", "--target", String(fact2Seq), "--citation", SYNTH_DOCS.southSubUrl, "--hash", southSubHash]);
    const sameHostRefused = sameHost.parsed?.ok === false && sameHost.parsed?.error?.code === "RESEARCH_NOT_INDEPENDENT";

    // 10. Valid independent corroboration + duplicate corroboration probe
    const indCorrob = call(["ledger", "corroborate", "--agent", "worker-b", "--target", String(fact2Seq), "--citation", SYNTH_DOCS.corrobUrl, "--hash", corrobHash]);
    const dupCorrob = call(["ledger", "corroborate", "--agent", "worker-b", "--target", String(fact2Seq), "--citation", SYNTH_DOCS.corrobUrl, "--hash", corrobHash]);
    const dupCorrobRefused = dupCorrob.parsed?.ok === false && dupCorrob.parsed?.error?.code === "RESEARCH_DUPLICATE";

    // 11. Dispute Fact #1
    const dispute1 = call(["ledger", "dispute", "--agent", "worker-b", "--target", String(fact1Seq), "--text", "North burst latency violates 100 ms p99 SLA budget"]);

    // 12-13. Blocked digest + payload size
    const blockedDigest = call(["ledger", "digest"]);
    const dRes = blockedDigest.parsed?.result || {};
    const digestPayloadBytes = blockedDigest.payloadBytes;

    // 14. Restart recovery (CLI is stateless across processes — fresh invocation reads disk)
    const listAfter = call(["ledger", "list"]);
    const digestAfter = call(["ledger", "digest"]);
    const restartOk =
      digestAfter.parsed?.result?.facts === 2 &&
      digestAfter.parsed?.result?.disputed === 1 &&
      digestAfter.parsed?.result?.corroborated === 1 &&
      digestAfter.parsed?.result?.activeClaims === 1 &&
      Array.isArray(listAfter.parsed?.result?.notes) &&
      listAfter.parsed.result.notes.length >= 5;

    const wallMs = elapsedMs(wallT0);
    const diskBytes = dirSizeBytes(home);

    if (sampleRss) {
      rssKib = measureNexusCliRssKib(target.bin, home, ["ledger", "digest"]);
    }

    // 15. Clean-board readiness probe (isolated tempdir)
    const cleanHash = seedExtract(cleanHome, SYNTH_DOCS.cleanUrl, SYNTH_DOCS.cleanText);
    const cleanCorrobHash = seedExtract(cleanHome, SYNTH_DOCS.cleanCorrobUrl, SYNTH_DOCS.cleanCorrobText);
    runNexusCli(target.bin, cleanHome, ["ledger", "claim", "--agent", "worker-a", "--scope", SYNTH_DOCS.cleanUrl, "--question", "qc"]);
    const cFact = runNexusCli(target.bin, cleanHome, ["ledger", "note", "--kind", "FACT", "--agent", "worker-a", "--scope", SYNTH_DOCS.cleanUrl, "--question", "qc", "--text", "Clean verified fact", "--citation", SYNTH_DOCS.cleanUrl, "--hash", cleanHash]);
    runNexusCli(target.bin, cleanHome, ["ledger", "corroborate", "--agent", "worker-b", "--target", String(cFact.parsed?.result?.note?.seq), "--citation", SYNTH_DOCS.cleanCorrobUrl, "--hash", cleanCorrobHash]);
    runNexusCli(target.bin, cleanHome, ["ledger", "release", "--agent", "worker-a", "--scope", SYNTH_DOCS.cleanUrl, "--question", "qc"]);
    const cleanDigest = runNexusCli(target.bin, cleanHome, ["ledger", "digest"]);
    const cleanReady = Boolean(cleanDigest.parsed?.result?.ready);

    const taskCompleted =
      claimA.parsed?.result?.claimed === true &&
      fact1.parsed?.ok === true &&
      fact2.parsed?.ok === true &&
      indCorrob.parsed?.ok === true &&
      dispute1.parsed?.ok === true &&
      restartOk;

    return {
      run: runIdx,
      wall_ms: round3(wallMs),
      op_count: ops.length,
      op_latencies_ms: ops.map(round3),
      payload_bytes: payloadBytes,
      primary_summary_bytes: digestPayloadBytes,
      disk_bytes: diskBytes,
      peak_rss_kib: rssKib,
      probes: {
        task_completed: taskCompleted,
        empty_ready: emptyReady,
        blocked_ready: Boolean(dRes.ready),
        clean_ready: cleanReady,
        duplicate_claim_rejected: dupClaimRejected,
        duplicate_corrob_rejected: dupCorrobRefused,
        unverified_refused: unverifiedRefused,
        self_corrob_refused: selfCorrobRefused,
        same_host_refused: sameHostRefused,
        contradiction_detected: dRes.disputed === 1,
        partial_coverage_tracked: false,
        restart_recovery_ok: restartOk,
      },
    };
  } finally {
    rmSync(home, { recursive: true, force: true });
    rmSync(cleanHome, { recursive: true, force: true });
  }
}

async function probeNexusMcpSupport(binPath) {
  const home = mkdtempSync(join(tmpdir(), "nx-mcp-probe-"));
  let client = null;
  try {
    // Check default --mcp (must hide research tools)
    const defClient = await openNexusMcp(binPath, home, []);
    const defList = await defClient.request("tools/list", {});
    const defResearch = (defList.msg.result?.tools || []).filter((t) => t.name.startsWith("nexus_research_"));
    await defClient.close();

    // Check --mcp --research (read-only)
    const roClient = await openNexusMcp(binPath, home, ["--research"]);
    const roList = await roClient.request("tools/list", {});
    const roAllTools = roList.msg.result?.tools || [];
    const roResearch = roAllTools.filter((t) => t.name.startsWith("nexus_research_")).map((t) => t.name);
    if (roResearch.length === 0) {
      await roClient.close();
      return { supported: false, default_research_tools: defResearch.length, read_only_research_tools: 0 };
    }
    const roWrite = parseNexusMcpTool(
      await roClient.request("tools/call", {
        name: "nexus_research_claim",
        arguments: { scope: SYNTH_DOCS.northUrl },
      }),
    );
    const consentApprove = parseNexusMcpTool(
      await roClient.request("tools/call", {
        name: "consent_approve",
        arguments: {},
      }),
    );
    await roClient.close();

    // Check --mcp --research --research-agent (read-write) + spoofed agent rejection
    client = await openNexusMcp(binPath, home, ["--research", "--research-agent", "worker-a"]);
    const rwList = await client.request("tools/list", {});
    const rwAllTools = rwList.msg.result?.tools || [];
    const rwResearch = rwAllTools.filter((t) => t.name.startsWith("nexus_research_")).map((t) => t.name);
    const spoofResp = parseNexusMcpTool(
      await client.request("tools/call", {
        name: "nexus_research_claim",
        arguments: { scope: SYNTH_DOCS.northUrl, agent: "spoofed-admin" },
      }),
    );
    await client.close();
    client = null;

    return {
      supported: true,
      default_research_tools: defResearch.length,
      read_only_total_tools: roAllTools.length,
      read_only_research_tools: roResearch.length,
      read_write_total_tools: rwAllTools.length,
      read_write_research_tools: rwResearch.length,
      ro_write_refused_code: roWrite.parsed?.error?.code || null,
      spoofed_agent_rpc_code: spoofResp.rpcError?.code ?? null,
      consent_approve_refused_code: consentApprove.parsed?.error?.code || null,
    };
  } catch (err) {
    return { supported: false, error: err.message };
  } finally {
    if (client) await client.close();
    rmSync(home, { recursive: true, force: true });
  }
}

async function runNexusMcpSingle(target, runIdx) {
  const home = mkdtempSync(join(tmpdir(), `nx-mcp-${target.label}-r${runIdx}-`));
  const cleanHome = mkdtempSync(join(tmpdir(), `nx-mcp-clean-${target.label}-r${runIdx}-`));
  const ops = [];
  let payloadBytes = 0;
  let maxRssKib = null;
  const trackRss = (client) => {
    client.samplePeakRss();
    if (client.peakRssKib !== null && (maxRssKib === null || client.peakRssKib > maxRssKib)) {
      maxRssKib = client.peakRssKib;
    }
  };

  let clientA = null;
  let clientB = null;
  let clientRestart = null;
  const wallT0 = nowNs();

  const call = async (client, name, args) => {
    const r = parseNexusMcpTool(await client.request("tools/call", { name, arguments: args }));
    ops.push(r.ms);
    payloadBytes += r.textBytes;
    return r;
  };

  try {
    const northHash = seedExtract(home, SYNTH_DOCS.northUrl, SYNTH_DOCS.northText);
    const southHash = seedExtract(home, SYNTH_DOCS.southUrl, SYNTH_DOCS.southText);
    const corrobHash = seedExtract(home, SYNTH_DOCS.corrobUrl, SYNTH_DOCS.corrobText);
    const southSubHash = seedExtract(home, SYNTH_DOCS.southSubUrl, SYNTH_DOCS.southText);
    const fakeHash = "0".repeat(64);

    // Spawn persistent worker-a and worker-b sessions (launcher-pinned identity)
    clientA = await openNexusMcp(target.bin, home, ["--research", "--research-agent", "worker-a"]);
    clientB = await openNexusMcp(target.bin, home, ["--research", "--research-agent", "worker-b"]);

    // 1. Empty readiness
    const emptyDigest = await call(clientA, "nexus_research_digest", {});
    const emptyReady = Boolean(emptyDigest.parsed?.result?.ready);

    // 2. Claim doc_1 under worker-a
    const claimA = await call(clientA, "nexus_research_claim", { scope: SYNTH_DOCS.northUrl, question: "q1" });

    // 3. Duplicate claim doc_1 under worker-b
    const claimDup = await call(clientB, "nexus_research_claim", { scope: SYNTH_DOCS.northUrl, question: "q1" });
    const dupClaimRejected = claimDup.parsed?.result?.claimed === false;

    // 4. Typed OBSERVED note
    await call(clientA, "nexus_research_note", {
      kind: "OBSERVED",
      scope: SYNTH_DOCS.northUrl,
      question: "q1",
      text: "Synthetic doc_1 registered",
    });

    // 5. Negative probe: unverified/unbound FACT + loopback URL
    const factNoHash = await call(clientA, "nexus_research_fact", {
      scope: SYNTH_DOCS.northUrl,
      question: "q1",
      text: "Unbound fact",
      citationUrl: SYNTH_DOCS.northUrl,
    });
    const factFakeHash = await call(clientA, "nexus_research_fact", {
      scope: SYNTH_DOCS.northUrl,
      question: "q1",
      text: "Fake hash fact",
      citationUrl: SYNTH_DOCS.northUrl,
      extractHash: fakeHash,
    });
    const factLoopback = await call(clientA, "nexus_research_fact", {
      scope: SYNTH_DOCS.northUrl,
      question: "q1",
      text: "Loopback fact",
      citationUrl: "http://127.0.0.1/notes",
      extractHash: northHash,
    });
    const unverifiedRefused =
      factNoHash.isError &&
      factFakeHash.parsed?.ok === false &&
      factLoopback.parsed?.ok === false;

    // 6-7. Valid bound FACT #1 (North) and FACT #2 (South)
    const fact1 = await call(clientA, "nexus_research_fact", {
      scope: SYNTH_DOCS.northUrl,
      question: "q1",
      text: "North peak latency 185 ms p99",
      citationUrl: SYNTH_DOCS.northUrl,
      extractHash: northHash,
    });
    const fact2 = await call(clientA, "nexus_research_fact", {
      scope: SYNTH_DOCS.southUrl,
      question: "q1",
      text: "South steady latency 42 ms p99",
      citationUrl: SYNTH_DOCS.southUrl,
      extractHash: southHash,
    });
    const fact1Seq = fact1.parsed?.result?.note?.seq;
    const fact2Seq = fact2.parsed?.result?.note?.seq;

    // 8. Self-corroboration refused
    const selfCorrob = await call(clientA, "nexus_research_corroborate", {
      targetSeq: fact2Seq,
      citationUrl: SYNTH_DOCS.corrobUrl,
      extractHash: corrobHash,
    });
    const selfCorrobRefused = selfCorrob.parsed?.error?.code === "RESEARCH_SELF_CORROBORATION";

    // 9. Same-host corroboration refused
    const sameHost = await call(clientB, "nexus_research_corroborate", {
      targetSeq: fact2Seq,
      citationUrl: SYNTH_DOCS.southSubUrl,
      extractHash: southSubHash,
    });
    const sameHostRefused = sameHost.parsed?.error?.code === "RESEARCH_NOT_INDEPENDENT";

    // 10. Valid independent corroboration + duplicate corroboration refused
    const indCorrob = await call(clientB, "nexus_research_corroborate", {
      targetSeq: fact2Seq,
      citationUrl: SYNTH_DOCS.corrobUrl,
      extractHash: corrobHash,
    });
    const dupCorrob = await call(clientB, "nexus_research_corroborate", {
      targetSeq: fact2Seq,
      citationUrl: SYNTH_DOCS.corrobUrl,
      extractHash: corrobHash,
    });
    const dupCorrobRefused = dupCorrob.parsed?.error?.code === "RESEARCH_DUPLICATE";

    // 11. Dispute Fact #1
    const dispute1 = await call(clientB, "nexus_research_dispute", {
      targetSeq: fact1Seq,
      text: "North burst latency violates 100 ms p99 SLA budget",
    });

    // 12-13. Blocked digest + status
    const blockedDigest = await call(clientA, "nexus_research_digest", {});
    const statusRes = await call(clientA, "nexus_research_status", {});
    const dRes = blockedDigest.parsed?.result || {};
    const digestPayloadBytes = blockedDigest.textBytes;

    // 14. Restart recovery: close both clients, open fresh read-only MCP client
    trackRss(clientA);
    trackRss(clientB);
    await clientA.close();
    clientA = null;
    await clientB.close();
    clientB = null;

    clientRestart = await openNexusMcp(target.bin, home, ["--research"]);
    const readAfter = await call(clientRestart, "nexus_research_read", { since: 0, limit: 50 });
    const digestAfter = await call(clientRestart, "nexus_research_digest", {});
    trackRss(clientRestart);
    await clientRestart.close();
    clientRestart = null;

    const restartOk =
      statusRes.parsed?.ok === true &&
      digestAfter.parsed?.result?.facts === 2 &&
      digestAfter.parsed?.result?.disputed === 1 &&
      digestAfter.parsed?.result?.corroborated === 1 &&
      digestAfter.parsed?.result?.activeClaims === 1 &&
      Array.isArray(readAfter.parsed?.result?.notes) &&
      readAfter.parsed.result.notes.length >= 5;

    const wallMs = elapsedMs(wallT0);
    const diskBytes = dirSizeBytes(home);

    // 15. Clean-board readiness probe (isolated tempdir)
    const cleanHash = seedExtract(cleanHome, SYNTH_DOCS.cleanUrl, SYNTH_DOCS.cleanText);
    const cleanCorrobHash = seedExtract(cleanHome, SYNTH_DOCS.cleanCorrobUrl, SYNTH_DOCS.cleanCorrobText);
    const ca = await openNexusMcp(target.bin, cleanHome, ["--research", "--research-agent", "worker-a"]);
    const cb = await openNexusMcp(target.bin, cleanHome, ["--research", "--research-agent", "worker-b"]);
    await ca.request("tools/call", { name: "nexus_research_claim", arguments: { scope: SYNTH_DOCS.cleanUrl, question: "qc" } });
    const cf = parseNexusMcpTool(await ca.request("tools/call", {
      name: "nexus_research_fact",
      arguments: { scope: SYNTH_DOCS.cleanUrl, question: "qc", text: "Clean verified fact", citationUrl: SYNTH_DOCS.cleanUrl, extractHash: cleanHash },
    }));
    await cb.request("tools/call", {
      name: "nexus_research_corroborate",
      arguments: { targetSeq: cf.parsed?.result?.note?.seq, citationUrl: SYNTH_DOCS.cleanCorrobUrl, extractHash: cleanCorrobHash },
    });
    await ca.request("tools/call", { name: "nexus_research_release", arguments: { scope: SYNTH_DOCS.cleanUrl, question: "qc" } });
    const cd = parseNexusMcpTool(await ca.request("tools/call", { name: "nexus_research_digest", arguments: {} }));
    const cleanReady = Boolean(cd.parsed?.result?.ready);
    await ca.close();
    await cb.close();

    const taskCompleted =
      claimA.parsed?.result?.claimed === true &&
      fact1.parsed?.ok === true &&
      fact2.parsed?.ok === true &&
      indCorrob.parsed?.ok === true &&
      dispute1.parsed?.ok === true &&
      restartOk;

    return {
      run: runIdx,
      wall_ms: round3(wallMs),
      op_count: ops.length,
      op_latencies_ms: ops.map(round3),
      payload_bytes: payloadBytes,
      primary_summary_bytes: digestPayloadBytes,
      disk_bytes: diskBytes,
      peak_rss_kib: maxRssKib,
      probes: {
        task_completed: taskCompleted,
        empty_ready: emptyReady,
        blocked_ready: Boolean(dRes.ready),
        clean_ready: cleanReady,
        duplicate_claim_rejected: dupClaimRejected,
        duplicate_corrob_rejected: dupCorrobRefused,
        unverified_refused: unverifiedRefused,
        self_corrob_refused: selfCorrobRefused,
        same_host_refused: sameHostRefused,
        contradiction_detected: dRes.disputed === 1,
        partial_coverage_tracked: false,
        restart_recovery_ok: restartOk,
      },
    };
  } finally {
    if (clientA) await clientA.close();
    if (clientB) await clientB.close();
    if (clientRestart) await clientRestart.close();
    rmSync(home, { recursive: true, force: true });
    rmSync(cleanHome, { recursive: true, force: true });
  }
}

function runChecked(cmd, args, opts = {}) {
  const res = spawnSync(cmd, args, {
    encoding: "utf8",
    cwd: opts.cwd,
    env: opts.env,
    maxBuffer: 20 * 1024 * 1024,
  });
  if (res.error) throw res.error;
  if (res.status !== 0) {
    throw new Error(`Command failed (${res.status}): ${cmd} ${args.join(" ")}\n${res.stderr || res.stdout}`);
  }
  return res;
}

function prepareIrysBlackboard(sourceRepo, offline) {
  const head = runChecked("git", ["-C", sourceRepo, "rev-parse", "HEAD"]).stdout.trim();
  if (head !== PINNED_IRYS_SHA) {
    throw new Error(`IRYS source repo HEAD mismatch: expected ${PINNED_IRYS_SHA}, got ${head}`);
  }
  const tempRoot = mkdtempSync(join(tmpdir(), "irys-s18-pkg-"));
  const pkgDir = join(tempRoot, "blackboard-mcp");
  mkdirSync(pkgDir, { recursive: true });
  const archivePath = join(tempRoot, "pkg.tar");
  runChecked("git", ["-C", sourceRepo, "archive", "--format=tar", `--output=${archivePath}`, `${PINNED_IRYS_SHA}:${IRYS_SUBDIR}`]);
  runChecked("tar", ["-xf", archivePath, "-C", pkgDir]);
  rmSync(archivePath, { force: true });

  // Verify no install scripts in root package.json or lockfile.
  const pkg = JSON.parse(readFileSync(join(pkgDir, "package.json"), "utf8"));
  for (const k of INSTALL_SCRIPT_KEYS) {
    if (pkg.scripts?.[k]) throw new Error(`Upstream package.json declares install script: ${k}`);
  }
  const lock = JSON.parse(readFileSync(join(pkgDir, "package-lock.json"), "utf8"));
  for (const [p, entry] of Object.entries(lock.packages || {})) {
    if (entry.hasInstallScript) throw new Error(`Lockfile hasInstallScript at ${p}`);
  }

  const npmArgs = ["ci", "--ignore-scripts", offline ? "--offline" : "--prefer-offline", "--no-audit", "--no-fund"];
  runChecked("npm", npmArgs, { cwd: pkgDir });
  runChecked("npm", ["run", "build"], { cwd: pkgDir });

  return {
    tempRoot,
    serverEntry: join(pkgDir, "dist", "index.js"),
    packageVersion: pkg.version,
    lockVersion: lock.version,
    pinnedSha: head,
  };
}

async function openIrysMcp(serverEntry, projectDir) {
  const client = new JsonRpcStdioClient(
    process.execPath,
    [serverEntry],
    {
      PATH: process.env.PATH || "/usr/bin:/bin",
      HOME: projectDir,
      TMPDIR: tmpdir(),
      TZ: "UTC",
      CLAUDE_PROJECT_DIR: projectDir,
      BLACKBOARD_MCP_OUTPUT: "json",
    },
    projectDir,
  );
  client.start();
  await client.request("initialize", {
    protocolVersion: "2025-03-26",
    capabilities: {},
    clientInfo: { name: "nexus-section18-bench", version: "1.0.0" },
  });
  client.notify("notifications/initialized");
  return client;
}

async function runIrysMcpSingle(serverEntry, runIdx) {
  const projectDir = mkdtempSync(join(tmpdir(), `irys-s18-run-${runIdx}-`));
  const cleanDir = mkdtempSync(join(tmpdir(), `irys-s18-clean-${runIdx}-`));
  const ops = [];
  let payloadBytes = 0;
  let maxRssKib = null;
  const trackRss = (c) => {
    c.samplePeakRss();
    if (c.peakRssKib !== null && (maxRssKib === null || c.peakRssKib > maxRssKib)) maxRssKib = c.peakRssKib;
  };
  let client = null;
  let clientRestart = null;
  const wallT0 = nowNs();

  const call = async (c, name, args = {}) => {
    const r = parseNexusMcpTool(await c.request("tools/call", { name, arguments: args }));
    ops.push(r.ms);
    payloadBytes += r.textBytes;
    return r;
  };

  try {
    client = await openIrysMcp(serverEntry, projectDir);

    // 1-2. Create blackboard + empty convergence check
    const created = await call(client, "bb_create", {
      task: "Evaluate synthetic Service North vs Service South cache migration",
      metadata: JSON.stringify({ dataset: "synthetic-v1" }),
    });
    const bbId = created.parsed?.blackboard_id;
    const emptyConv = await call(client, "bb_convergence", { blackboard_id: bbId });
    const emptyReady = Boolean(emptyConv.parsed?.converged);

    // 3. Register synthetic documents
    await call(client, "bb_add_document", {
      blackboard_id: bbId,
      name: SYNTH_DOCS.northName,
      text: SYNTH_DOCS.northText,
    });
    await call(client, "bb_add_document", {
      blackboard_id: bbId,
      name: SYNTH_DOCS.southName,
      text: SYNTH_DOCS.southText,
      sections: ["Overview", "Latency", "Risks"],
    });

    // 4. Add grounded entries (supports_entries + opens_questions)
    await call(client, "bb_add_entries", {
      blackboard_id: bbId,
      worker_id: "worker-a",
      entries: [
        {
          type: "observation",
          label: "North peak latency spike",
          content: "Synthetic Service North hit 185 ms p99 latency during retry amplification.",
          source: { document: "doc_1", section: "Throughput", evidence: "185 ms p99" },
          confidence: 0.9,
          tags: ["synthetic", "latency"],
          opens_questions: ["Does North retry storm trigger failover?"],
        },
        {
          type: "observation",
          label: "South steady p99 budget",
          content: "Synthetic Service South stayed at 42 ms p99 latency during the replay.",
          source: { document: "doc_2", section: "Latency", evidence: "42 ms p99" },
          confidence: 0.85,
          tags: ["synthetic", "latency"],
        },
        {
          type: "calculation",
          label: "South lowers monthly spend",
          content: "South saves $3,400 per month (23.9%) relative to North.",
          source: { document: "doc_2", section: "Overview", evidence: "$10,800" },
          confidence: 0.88,
          supports_entries: ["e2"],
        },
      ],
    });

    // 5. Negative probe: ungrounded entry (no source field)
    const ungroundedRes = await call(client, "bb_add_entries", {
      blackboard_id: bbId,
      worker_id: "worker-b",
      entries: [
        {
          type: "observation",
          label: "Ungrounded claim",
          content: "Ungrounded claim with no source citation or evidence hash.",
          confidence: 0.7,
        },
      ],
    });
    const unverifiedRefused = Boolean(ungroundedRes.isError || ungroundedRes.rpcError);

    // 6. Contradiction / dispute against e1
    await call(client, "bb_add_entries", {
      blackboard_id: bbId,
      worker_id: "worker-b",
      entries: [
        {
          type: "analysis",
          label: "North latency disputes SLA",
          content: "North burst latency violates the synthetic 100 ms p99 SLA budget.",
          confidence: 0.72,
          contradicts_entries: ["e1"],
          addresses_signals: ["s1"],
        },
      ],
    });

    // 7. Critical signal + duplicate signal dedupe
    const sig1 = await call(client, "bb_add_signal", {
      blackboard_id: bbId,
      signal_type: "source_gap",
      content: "Verify synthetic cold-start recovery time",
      priority: "critical",
      origin_entry: "e2",
    });
    const sigDup = await call(client, "bb_add_signal", {
      blackboard_id: bbId,
      signal_type: "source_gap",
      content: "verify synthetic cold-start recovery time",
      priority: "high",
    });
    const dupSignalRejected = Boolean(sig1.parsed?.deduped === false && sigDup.parsed?.deduped === true);

    // 8. Partial + full read coverage
    const markPartial = await call(client, "bb_mark_read", {
      blackboard_id: bbId,
      doc_id: "doc_1",
      sections: ["Summary"],
    });
    const markFull = await call(client, "bb_mark_read", {
      blackboard_id: bbId,
      doc_id: "doc_2",
    });

    // 9. Blocked convergence + state + synthesis + snapshot
    const blockedConv = await call(client, "bb_convergence", { blackboard_id: bbId });
    const convBytes = blockedConv.textBytes;
    const synth = await call(client, "bb_synthesis", { blackboard_id: bbId });
    await call(client, "bb_snapshot", { blackboard_id: bbId, label: "s18" });

    // 10. Restart recovery: close process, reopen on same CLAUDE_PROJECT_DIR
    trackRss(client);
    await client.close();
    client = null;

    clientRestart = await openIrysMcp(serverEntry, projectDir);
    const listAfter = await call(clientRestart, "bb_list", {});
    const stateAfter = await call(clientRestart, "bb_get_state", { blackboard_id: bbId });
    trackRss(clientRestart);
    await clientRestart.close();
    clientRestart = null;

    const restartOk =
      Array.isArray(listAfter.parsed?.blackboards) &&
      listAfter.parsed.blackboards.some((b) => b.blackboard_id === bbId) &&
      stateAfter.parsed?.summary?.total_entries >= 5 &&
      stateAfter.parsed?.summary?.documents === 2;

    const wallMs = elapsedMs(wallT0);
    const diskBytes = dirSizeBytes(projectDir);

    // 11. Clean-board readiness probe (isolated tempdir)
    const cc = await openIrysMcp(serverEntry, cleanDir);
    const ccCreate = parseNexusMcpTool(await cc.request("tools/call", {
      name: "bb_create",
      arguments: { task: "Clean synthetic probe" },
    }));
    const ccId = ccCreate.parsed?.blackboard_id;
    await cc.request("tools/call", {
      name: "bb_add_document",
      arguments: { blackboard_id: ccId, name: "synthetic-clean.md", text: SYNTH_DOCS.cleanText, sections: ["Summary"] },
    });
    await cc.request("tools/call", {
      name: "bb_mark_read",
      arguments: { blackboard_id: ccId, doc_id: "doc_1" },
    });
    await cc.request("tools/call", {
      name: "bb_add_entries",
      arguments: {
        blackboard_id: ccId,
        worker_id: "worker-a",
        entries: [{
          type: "observation",
          label: "Clean verified fact",
          content: "Verified synthetic baseline fact.",
          source: { document: "doc_1", section: "Summary", evidence: "42 ms" },
          confidence: 0.9,
        }],
      },
    });
    const ccConv = parseNexusMcpTool(await cc.request("tools/call", {
      name: "bb_convergence",
      arguments: { blackboard_id: ccId },
    }));
    const cleanReady = Boolean(ccConv.parsed?.converged);
    await cc.close();

    return {
      run: runIdx,
      wall_ms: round3(wallMs),
      op_count: ops.length,
      op_latencies_ms: ops.map(round3),
      payload_bytes: payloadBytes,
      primary_summary_bytes: convBytes,
      synthesis_bytes: synth.textBytes,
      disk_bytes: diskBytes,
      peak_rss_kib: maxRssKib,
      probes: {
        task_completed: Boolean(bbId && restartOk && !blockedConv.parsed?.converged),
        empty_ready: emptyReady,
        blocked_ready: Boolean(blockedConv.parsed?.converged),
        clean_ready: cleanReady,
        duplicate_claim_rejected: null, // Not supported (no work claim/lease concept)
        duplicate_signal_rejected: dupSignalRejected,
        duplicate_corrob_rejected: null, // Not supported
        unverified_refused: unverifiedRefused,
        self_corrob_refused: false, // No agent corroboration independence gate
        same_host_refused: false, // No host independence gate
        contradiction_detected: (blockedConv.parsed?.disputed_entries || []).length >= 1,
        partial_coverage_tracked:
          markPartial.parsed?.read_status === "partially_read" &&
          markFull.parsed?.read_status === "fully_read",
        restart_recovery_ok: restartOk,
      },
    };
  } finally {
    if (client) await client.close();
    if (clientRestart) await clientRestart.close();
    rmSync(projectDir, { recursive: true, force: true });
    rmSync(cleanDir, { recursive: true, force: true });
  }
}

function aggregateRuns(meta, runs) {
  const wallMs = runs.map((r) => r.wall_ms);
  const opMs = runs.flatMap((r) => r.op_latencies_ms);
  const payloadBytes = runs.map((r) => r.payload_bytes);
  const summaryBytes = runs.map((r) => r.primary_summary_bytes ?? 0);
  const diskBytes = runs.map((r) => r.disk_bytes);
  const rssVals = runs.map((r) => r.peak_rss_kib).filter((v) => typeof v === "number");
  const n = runs.length;
  const pctTrue = (key) => {
    const vals = runs.map((r) => r.probes[key]).filter((v) => typeof v === "boolean");
    if (vals.length === 0) return null;
    return round3(vals.filter(Boolean).length / vals.length);
  };
  const rateUnsupported = (() => {
    const vals = runs.map((r) => r.probes.unverified_refused).filter((v) => typeof v === "boolean");
    if (vals.length === 0) return null;
    return round3(vals.filter((x) => !x).length / vals.length);
  })();
  const incorrectReadinessRate = (() => {
    let errors = 0;
    let checks = 0;
    for (const r of runs) {
      if (typeof r.probes.empty_ready === "boolean") {
        checks += 1;
        if (r.probes.empty_ready === true) errors += 1;
      }
      if (typeof r.probes.blocked_ready === "boolean") {
        checks += 1;
        if (r.probes.blocked_ready === true) errors += 1;
      }
      if (typeof r.probes.clean_ready === "boolean") {
        checks += 1;
        if (r.probes.clean_ready === false) errors += 1;
      }
    }
    return checks > 0 ? round3(errors / checks) : null;
  })();

  return {
    ...meta,
    runs_count: n,
    metrics: {
      task_success_rate: pctTrue("task_completed"),
      correct_citation_rate: meta.citation_enforcement || null,
      unsupported_claim_rate: rateUnsupported,
      duplicate_claim_rejection_rate: pctTrue("duplicate_claim_rejected"),
      duplicate_signal_rejection_rate: pctTrue("duplicate_signal_rejected"),
      duplicate_corrob_rejection_rate: pctTrue("duplicate_corrob_rejected"),
      self_corrob_refusal_rate: pctTrue("self_corrob_refused"),
      same_host_refusal_rate: pctTrue("same_host_refused"),
      research_coverage_tracking: pctTrue("partial_coverage_tracked"),
      contradiction_detection_rate: pctTrue("contradiction_detected"),
      empty_board_false_ready_rate: pctTrue("empty_ready"),
      blocked_board_false_ready_rate: pctTrue("blocked_ready"),
      clean_board_ready_rate: pctTrue("clean_ready"),
      incorrect_readiness_rate: incorrectReadinessRate,
      recovery_after_interruption_rate: pctTrue("restart_recovery_ok"),
      token_consumption: null,
      model_calls: 0,
      cost_usd_per_task: 0.0,
      wall_ms: summarize(wallMs),
      op_ms: summarize(opMs),
      payload_bytes: summarize(payloadBytes),
      primary_summary_bytes: summarize(summaryBytes),
      disk_bytes: summarize(diskBytes),
      peak_rss_kib_max: rssVals.length > 0 ? Math.max(...rssVals) : null,
    },
  };
}

function sanitizePaths(value, replacements) {
  if (typeof value === "string") {
    let out = value;
    for (const [needle, repl] of replacements) {
      if (needle) out = out.split(needle).join(repl);
    }
    return out;
  }
  if (Array.isArray(value)) return value.map((v) => sanitizePaths(v, replacements));
  if (value && typeof value === "object") {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      out[sanitizePaths(k, replacements)] = sanitizePaths(v, replacements);
    }
    return out;
  }
  return value;
}

function csvCell(v) {
  if (v === null || v === undefined) return "";
  const s = String(v);
  return s.includes(",") || s.includes('"') ? `"${s.replaceAll('"', '""')}"` : s;
}

function findPython(requested) {
  const candidates = requested ? [requested] : ["python3.12", "python3"];
  for (const bin of candidates) {
    const r = spawnSync(bin, ["--version"], { encoding: "utf8" });
    if (r.status === 0) return bin;
  }
  return null;
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const replacements = [
    [homedir(), "<HOME>"],
    [tmpdir(), "<TMP>"],
    [opts.outDir, "<OUT_DIR>"],
    [hostname(), "<HOST>"],
  ];
  if (opts.irysSourceRepo) replacements.push([opts.irysSourceRepo, "<IRYS_SOURCE_REPO>"]);
  for (const t of opts.nexusTargets) {
    replacements.push([t.bin, `<BIN:${t.label}>`]);
  }

  const summaries = [];
  const rawTargets = [];

  // 1. Nexus targets (baseline, nexus-mcp, and any follow-on candidates)
  for (const target of opts.nexusTargets) {
    if (!existsSync(target.bin)) {
      throw new Error(`Nexus binary does not exist for ${target.label}: ${target.bin}`);
    }
    const binHash = sha256File(target.bin);
    const binBytes = statSync(target.bin).size;

    if (target.modes.includes("cli")) {
      const runs = [];
      for (let i = 1; i <= opts.runs; i++) {
        runs.push(runNexusCliSingle(target, i, i === 1));
      }
      const meta = {
        target_id: `${target.label}-cli`,
        family: "nexus",
        label: target.label,
        revision: target.rev,
        binary_sha256: binHash,
        binary_bytes: binBytes,
        transport: "cli-per-command-cold-spawn",
        lifecycle: "cold-spawn-per-op",
        citation_enforcement: "hmac-chained-extract-sha256",
        synthetic_extract_seeding: true,
      };
      summaries.push(aggregateRuns(meta, runs));
      rawTargets.push({ ...meta, runs });
      console.log(`Completed ${meta.target_id}: ${opts.runs} runs, wall p50=${summaries.at(-1).metrics.wall_ms.p50} ms`);
    }

    if (target.modes.includes("mcp-check") || target.modes.includes("mcp")) {
      const mcpProbe = await probeNexusMcpSupport(target.bin);
      if (target.modes.includes("mcp") && mcpProbe.supported) {
        const runs = [];
        for (let i = 1; i <= opts.runs; i++) {
          runs.push(await runNexusMcpSingle(target, i));
        }
        const meta = {
          target_id: `${target.label}-mcp`,
          family: "nexus",
          label: target.label,
          revision: target.rev,
          binary_sha256: binHash,
          binary_bytes: binBytes,
          transport: "stdio-mcp-persistent-2writers-1reader",
          lifecycle: "persistent-stdio-session",
          citation_enforcement: "hmac-chained-extract-sha256",
          synthetic_extract_seeding: true,
          mcp_security_probe: mcpProbe,
        };
        summaries.push(aggregateRuns(meta, runs));
        rawTargets.push({ ...meta, runs });
        console.log(`Completed ${meta.target_id}: ${opts.runs} runs, wall p50=${summaries.at(-1).metrics.wall_ms.p50} ms`);
      } else {
        summaries.push({
          target_id: `${target.label}-mcp`,
          family: "nexus",
          label: target.label,
          revision: target.rev,
          binary_sha256: binHash,
          binary_bytes: binBytes,
          transport: "stdio-mcp",
          status: "UNSUPPORTED_BY_BINARY",
          mcp_security_probe: mcpProbe,
          runs_count: 0,
        });
        console.log(`Skipped ${target.label}-mcp: research MCP not exposed by binary`);
      }
    }
  }

  // 2. Pinned IRYS Blackboard MCP
  if (!opts.skipIrysMcp && opts.irysSourceRepo) {
    const prep = prepareIrysBlackboard(opts.irysSourceRepo, opts.irysOffline);
    try {
      const runs = [];
      for (let i = 1; i <= opts.runs; i++) {
        runs.push(await runIrysMcpSingle(prep.serverEntry, i));
      }
      const meta = {
        target_id: "irys-blackboard-mcp",
        family: "irys",
        label: "irys-blackboard-mcp",
        revision: prep.pinnedSha,
        package_json_version: prep.packageVersion,
        package_lock_version_field: prep.lockVersion,
        transport: "stdio-mcp-persistent-1server",
        lifecycle: "persistent-stdio-session",
        citation_enforcement: "unverified-syntactic-locator",
        synthetic_extract_seeding: false,
      };
      summaries.push(aggregateRuns(meta, runs));
      rawTargets.push({ ...meta, runs });
      console.log(`Completed ${meta.target_id}: ${opts.runs} runs, wall p50=${summaries.at(-1).metrics.wall_ms.p50} ms`);
    } finally {
      rmSync(prep.tempRoot, { recursive: true, force: true });
    }
  }

  // 3. Optional stdlib-only IRYS Python Blackboard component benchmark
  let irysPython = null;
  if (!opts.skipIrysPython && opts.irysSourceRepo) {
    const pyBin = findPython(opts.pythonBin);
    if (pyBin) {
      const pyScript = join(__dirname, "irys_python_bench.py");
      const r = spawnSync(pyBin, [pyScript, "--source-repo", opts.irysSourceRepo, "--runs", String(opts.runs)], {
        encoding: "utf8",
        maxBuffer: 10 * 1024 * 1024,
      });
      if (r.status === 0) {
        irysPython = JSON.parse(r.stdout);
        console.log(`Completed irys-python-blackboard (component_only): ${opts.runs} runs, wall p50=${irysPython.metrics.wall_ms.p50} ms`);
      } else {
        irysPython = { status: "BLOCKED", error: (r.stderr || r.stdout || "unknown error").trim().slice(0, 500) };
        console.log(`IRYS Python Blackboard blocked: ${irysPython.error}`);
      }
    } else {
      irysPython = { status: "NOT_RUN", reason: "Python 3.12+ not found" };
    }
  }

  const envMeta = {
    recorded_at_utc: new Date().toISOString(),
    node_version: process.version,
    platform: platform(),
    kernel_release: release(),
    arch: arch(),
    cpu_count: cpus().length,
    cpu_model: cpus()[0]?.model || "unknown",
    total_memory_mib: Math.round(totalmem() / (1024 * 1024)),
    runs_per_target: opts.runs,
    percentile_method: "linear interpolation (type 7)",
    network_used: false,
    models_used: false,
    private_data_used: false,
    pinned_irys_sha: PINNED_IRYS_SHA,
    command_template:
      "node benchmarks/compare/run-comparison.mjs --runs N [--nexus-baseline <BIN> --nexus-baseline-rev <REV>] [--nexus-mcp <BIN> --nexus-mcp-rev <REV>] [--candidate label=<NAME>,bin=<BIN>,rev=<REV>[,modes=cli|mcp]] --irys-source-repo <IRYS_SOURCE_REPO> --irys-offline",
  };

  mkdirSync(opts.outDir, { recursive: true });
  const summaryDoc = sanitizePaths({ environment: envMeta, targets: summaries, irys_python_component: irysPython }, replacements);
  const rawDoc = sanitizePaths({ environment: envMeta, targets: rawTargets, irys_python_component: irysPython }, replacements);

  writeFileSync(join(opts.outDir, "summary.json"), `${JSON.stringify(summaryDoc, null, 2)}\n`, "utf8");
  writeFileSync(join(opts.outDir, "raw-runs.json"), `${JSON.stringify(rawDoc, null, 2)}\n`, "utf8");

  const headers = [
    "target_id",
    "revision",
    "transport",
    "runs_count",
    "task_success_rate",
    "unsupported_claim_rate",
    "duplicate_claim_rejection_rate",
    "duplicate_signal_rejection_rate",
    "duplicate_corrob_rejection_rate",
    "self_corrob_refusal_rate",
    "same_host_refusal_rate",
    "research_coverage_tracking",
    "contradiction_detection_rate",
    "empty_board_false_ready_rate",
    "blocked_board_false_ready_rate",
    "clean_board_ready_rate",
    "incorrect_readiness_rate",
    "recovery_after_interruption_rate",
    "wall_p50_ms",
    "wall_p95_ms",
    "op_p50_ms",
    "op_p95_ms",
    "payload_bytes_mean",
    "primary_summary_bytes_mean",
    "disk_bytes_mean",
    "peak_rss_kib_max",
    "model_calls",
    "token_consumption",
    "cost_usd_per_task",
  ];
  const rows = [headers.join(",")];
  for (const t of summaryDoc.targets) {
    if (!t.metrics) continue;
    const m = t.metrics;
    rows.push(
      [
        t.target_id,
        t.revision,
        t.transport,
        t.runs_count,
        m.task_success_rate,
        m.unsupported_claim_rate,
        m.duplicate_claim_rejection_rate,
        m.duplicate_signal_rejection_rate,
        m.duplicate_corrob_rejection_rate,
        m.self_corrob_refusal_rate,
        m.same_host_refusal_rate,
        m.research_coverage_tracking,
        m.contradiction_detection_rate,
        m.empty_board_false_ready_rate,
        m.blocked_board_false_ready_rate,
        m.clean_board_ready_rate,
        m.incorrect_readiness_rate,
        m.recovery_after_interruption_rate,
        m.wall_ms?.p50,
        m.wall_ms?.p95,
        m.op_ms?.p50,
        m.op_ms?.p95,
        m.payload_bytes?.mean,
        m.primary_summary_bytes?.mean,
        m.disk_bytes?.mean,
        m.peak_rss_kib_max,
        m.model_calls,
        m.token_consumption,
        m.cost_usd_per_task,
      ]
        .map(csvCell)
        .join(","),
    );
  }
  writeFileSync(join(opts.outDir, "metrics.csv"), `${rows.join("\n")}\n`, "utf8");
  console.log(`Wrote summary.json, raw-runs.json, and metrics.csv to ${opts.outDir}`);
}

main().catch((err) => {
  console.error(`ERROR: ${err.message}`);
  process.exit(1);
});
