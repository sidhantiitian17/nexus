#!/usr/bin/env node
/**
 * Isolated, repeatable golden reference harness for @iqidis/blackboard-mcp
 * pinned at irys-stateful-swarms@df4904836f9132288ecc110192798d59ab00f943.
 *
 * - Extracts ONLY committed files under packages/blackboard-mcp from pinned HEAD
 *   via `git archive` into a temp dir (ignores modified or untracked working files).
 * - Does not vendor upstream source code, dist/, or node_modules/ into Nexus.
 * - Inspects package.json, package-lock.json, and installed node_modules for
 *   install/lifecycle scripts and native binding.gyp files.
 * - Runs `npm ci --ignore-scripts`, `npm run build`, and `npm test` on Node 24.
 * - Captures real stdio MCP `initialize`, `tools/list`, and all 14 tools
 *   (including `bb_snapshot` and `bb_export` file outputs) using synthetic data.
 * - Normalizes volatile IDs, temp paths, and timestamps.
 * - Verifies deterministic fixtures across `--repeat N` runs (default: 3).
 */

import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = dirname(fileURLToPath(import.meta.url));
const FIXTURES_DIR = join(__dirname, "fixtures");
const REPO_URL = "https://github.com/dl1683/irys-stateful-swarms.git";
const PINNED_SHA = "df4904836f9132288ecc110192798d59ab00f943";
const SOURCE_SUBDIR = "packages/blackboard-mcp";
const EXPECTED_TOOL_COUNT = 14;

const INSTALL_SCRIPT_KEYS = ["preinstall", "install", "postinstall"];
const OTHER_LIFECYCLE_KEYS = [
  "prepare",
  "prepublish",
  "prepublishOnly",
  "preprepare",
  "postprepare",
  "preuninstall",
  "uninstall",
  "postuninstall",
];
const ALL_LIFECYCLE_KEYS = new Set([
  ...INSTALL_SCRIPT_KEYS,
  ...OTHER_LIFECYCLE_KEYS,
]);

function parseArgs(argv) {
  const opts = {
    sourceRepo: null,
    repeat: 3,
    updateFixtures: false,
    skipUpstreamTest: false,
    keepTemp: false,
    offline: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--source-repo") {
      const value = argv[++i];
      if (!value || value.startsWith("--")) {
        throw new Error("Missing value for --source-repo");
      }
      opts.sourceRepo = resolve(value);
    } else if (arg === "--repeat") {
      const value = argv[++i];
      if (!value || value.startsWith("--")) {
        throw new Error("Missing value for --repeat");
      }
      opts.repeat = Number.parseInt(value, 10);
      if (!Number.isInteger(opts.repeat) || opts.repeat < 1) {
        throw new Error(`Invalid --repeat value: ${value}`);
      }
    } else if (arg === "--update-fixtures") {
      opts.updateFixtures = true;
    } else if (arg === "--skip-upstream-test") {
      opts.skipUpstreamTest = true;
    } else if (arg === "--keep-temp") {
      opts.keepTemp = true;
    } else if (arg === "--offline") {
      opts.offline = true;
    } else if (arg === "--help" || arg === "-h") {
      console.log(
        "Usage: node run-reference.mjs --source-repo DIR [--repeat N] [--update-fixtures] [--offline] [--skip-upstream-test] [--keep-temp]",
      );
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  if (!opts.sourceRepo) {
    throw new Error(
      `Missing required argument: --source-repo DIR (clone ${REPO_URL} and checkout ${PINNED_SHA})`,
    );
  }
  return opts;
}

function assertNode24() {
  const major = Number.parseInt(process.versions.node.split(".")[0], 10);
  if (major !== 24) {
    throw new Error(
      `Expected Node 24.x for pinned reference verification, got ${process.version}`,
    );
  }
}

function runChecked(cmd, args, opts = {}) {
  const res = spawnSync(cmd, args, {
    encoding: "utf8",
    stdio: opts.stdio || ["ignore", "pipe", "pipe"],
    cwd: opts.cwd,
    env: opts.env,
    maxBuffer: 20 * 1024 * 1024,
  });
  if (res.error) throw res.error;
  if (res.status !== 0) {
    const detail = [res.stdout, res.stderr].filter(Boolean).join("\n").trim();
    throw new Error(
      `Command failed (${res.status}): ${cmd} ${args.join(" ")}\n${detail}`,
    );
  }
  return res;
}

function extractPinnedFromArchive(sourceRepo, destDir, tempRoot) {
  if (!existsSync(sourceRepo)) {
    throw new Error(`Source repo path does not exist: ${sourceRepo}`);
  }
  const head = runChecked("git", ["-C", sourceRepo, "rev-parse", "HEAD"]).stdout.trim();
  if (head !== PINNED_SHA) {
    throw new Error(
      `Source repo HEAD mismatch: expected ${PINNED_SHA}, got ${head}`,
    );
  }

  const treeRes = runChecked("git", [
    "-C",
    sourceRepo,
    "ls-tree",
    "-r",
    "-z",
    PINNED_SHA,
    "--",
    SOURCE_SUBDIR,
  ]);
  const entries = treeRes.stdout.split("\0").filter(Boolean);
  if (entries.length === 0) {
    throw new Error(`No committed files found under ${SOURCE_SUBDIR} at ${PINNED_SHA}`);
  }

  const prefix = `${SOURCE_SUBDIR}/`;
  for (const entry of entries) {
    const tabIdx = entry.indexOf("\t");
    if (tabIdx === -1) {
      throw new Error(`Unexpected git ls-tree entry: ${entry}`);
    }
    const meta = entry.slice(0, tabIdx).split(" ");
    const repoRel = entry.slice(tabIdx + 1);
    const [mode, type] = meta;
    if (type !== "blob" || (mode !== "100644" && mode !== "100755")) {
      throw new Error(
        `Unexpected non-regular git tree entry at ${PINNED_SHA}: ${mode} ${type} ${repoRel}`,
      );
    }
    if (!repoRel.startsWith(prefix)) {
      throw new Error(`Unexpected committed path outside ${prefix}: ${repoRel}`);
    }
    const pkgRel = repoRel.slice(prefix.length);
    if (pkgRel.split("/").includes("..")) {
      throw new Error(`Refusing parent-traversal path in git tree: ${repoRel}`);
    }
  }

  const archivePath = join(tempRoot, "pinned-package.tar");
  try {
    runChecked("git", [
      "-C",
      sourceRepo,
      "archive",
      "--format=tar",
      `--output=${archivePath}`,
      `${PINNED_SHA}:${SOURCE_SUBDIR}`,
    ]);
    runChecked("tar", ["-xf", archivePath, "-C", destDir]);
  } finally {
    rmSync(archivePath, { force: true });
  }

  return { head, trackedFileCount: entries.length };
}

function inspectPackageAndLockfile(pkgDir) {
  const pkg = JSON.parse(readFileSync(join(pkgDir, "package.json"), "utf8"));
  const lock = JSON.parse(readFileSync(join(pkgDir, "package-lock.json"), "utf8"));

  const rootInstallScripts = {};
  const rootAllScripts = pkg.scripts || {};
  for (const key of INSTALL_SCRIPT_KEYS) {
    if (rootAllScripts[key]) rootInstallScripts[key] = rootAllScripts[key];
  }

  const packages = lock.packages || {};
  const lockHasInstallScript = [];
  const lockWithScripts = [];
  const lockMissingIntegrity = [];
  for (const [pkgPath, entry] of Object.entries(packages)) {
    if (entry.hasInstallScript) lockHasInstallScript.push(pkgPath);
    if (entry.scripts && Object.keys(entry.scripts).length > 0) {
      lockWithScripts.push({ path: pkgPath, scripts: entry.scripts });
    }
    if (pkgPath !== "" && !entry.integrity) {
      lockMissingIntegrity.push(pkgPath);
    }
  }

  if (Object.keys(rootInstallScripts).length > 0) {
    throw new Error(
      `Root package.json declares install scripts: ${JSON.stringify(rootInstallScripts)}`,
    );
  }
  if (lockHasInstallScript.length > 0) {
    throw new Error(
      `package-lock.json hasInstallScript entries: ${JSON.stringify(lockHasInstallScript)}`,
    );
  }

  return {
    packageName: pkg.name,
    packageJsonVersion: pkg.version,
    packageLockVersionField: lock.version,
    lockfileVersion: lock.lockfileVersion,
    lockfilePackageCount: Object.keys(packages).length,
    rootScripts: rootAllScripts,
    rootInstallScripts,
    lockHasInstallScript,
    lockWithScripts,
    lockMissingIntegrity,
  };
}

function inspectInstalledNodeModules(pkgDir) {
  const nodeModulesDir = join(pkgDir, "node_modules");
  const installScripts = [];
  const otherLifecycleScripts = [];
  const bindingGypFiles = [];

  function walk(dir) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const fullPath = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(fullPath);
      } else if (entry.name === "binding.gyp") {
        bindingGypFiles.push(fullPath.slice(pkgDir.length + 1));
      } else if (entry.name === "package.json") {
        let parsed;
        try {
          parsed = JSON.parse(readFileSync(fullPath, "utf8"));
        } catch {
          continue;
        }
        const scripts = parsed.scripts || {};
        for (const [key, val] of Object.entries(scripts)) {
          if (!ALL_LIFECYCLE_KEYS.has(key)) continue;
          const record = {
            path: fullPath.slice(pkgDir.length + 1),
            name: parsed.name,
            version: parsed.version,
            script: key,
            command: val,
          };
          if (INSTALL_SCRIPT_KEYS.includes(key)) {
            installScripts.push(record);
          } else {
            otherLifecycleScripts.push(record);
          }
        }
      }
    }
  }

  walk(nodeModulesDir);
  if (installScripts.length > 0) {
    throw new Error(
      `Found install scripts in node_modules: ${JSON.stringify(installScripts, null, 2)}`,
    );
  }
  if (bindingGypFiles.length > 0) {
    throw new Error(
      `Found binding.gyp files in node_modules: ${JSON.stringify(bindingGypFiles)}`,
    );
  }
  return {
    installScriptsCount: installScripts.length,
    otherLifecycleScriptsCount: otherLifecycleScripts.length,
    otherLifecycleScriptKeys: [
      ...new Set(otherLifecycleScripts.map((x) => x.script)),
    ].sort(),
    bindingGypCount: bindingGypFiles.length,
  };
}

class McpStdioClient {
  constructor(serverEntry, projectDir) {
    this.serverEntry = serverEntry;
    this.projectDir = projectDir;
    this.nextId = 1;
    this.buffer = "";
    this.stderr = "";
    this.pending = new Map();
    this.proc = null;
  }

  async start() {
    this.proc = spawn(process.execPath, [this.serverEntry], {
      cwd: this.projectDir,
      stdio: ["pipe", "pipe", "pipe"],
      env: {
        PATH: process.env.PATH || "",
        HOME: process.env.HOME || "",
        TMPDIR: process.env.TMPDIR || tmpdir(),
        TZ: "UTC",
        CLAUDE_PROJECT_DIR: this.projectDir,
        BLACKBOARD_MCP_OUTPUT: "json",
      },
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
          this.rejectAll(new Error(`Invalid JSON on stdout: ${line}\n${err}`));
          return;
        }
        if (Object.hasOwn(msg, "id") && this.pending.has(msg.id)) {
          const entry = this.pending.get(msg.id);
          this.pending.delete(msg.id);
          clearTimeout(entry.timer);
          if (msg.error) {
            entry.reject(
              new Error(`JSON-RPC error for ${entry.label}: ${JSON.stringify(msg.error)}`),
            );
          } else {
            entry.resolve(msg.result);
          }
        }
      }
    });

    this.proc.stderr.setEncoding("utf8");
    this.proc.stderr.on("data", (chunk) => {
      this.stderr += chunk;
    });

    this.proc.on("exit", (code, signal) => {
      if (this.pending.size > 0) {
        this.rejectAll(
          new Error(
            `MCP server exited early (code=${code}, signal=${signal}). stderr=${this.stderr}`,
          ),
        );
      }
    });
  }

  rejectAll(err) {
    for (const entry of this.pending.values()) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    this.pending.clear();
  }

  request(method, params, label = method, timeoutMs = 10_000) {
    const id = this.nextId++;
    return new Promise((resolvePromise, rejectPromise) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        rejectPromise(new Error(`Timeout waiting for ${label} (id=${id})`));
      }, timeoutMs);
      this.pending.set(id, { resolve: resolvePromise, reject: rejectPromise, timer, label });
      this.proc.stdin.write(
        `${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`,
      );
    });
  }

  notify(method, params) {
    const payload = params === undefined ? { jsonrpc: "2.0", method } : { jsonrpc: "2.0", method, params };
    this.proc.stdin.write(`${JSON.stringify(payload)}\n`);
  }

  async callTool(name, args = {}, label = name) {
    const result = await this.request("tools/call", { name, arguments: args }, label);
    const text = result?.content?.[0]?.text;
    if (typeof text !== "string") {
      throw new Error(`Unexpected tool result format for ${label}: ${JSON.stringify(result)}`);
    }
    const parsed = JSON.parse(text);
    return { raw: result, parsed };
  }

  async close() {
    const proc = this.proc;
    this.proc = null;
    if (!proc || proc.exitCode !== null || proc.signalCode !== null) return;
    await new Promise((resolvePromise) => {
      const killTimer = setTimeout(() => {
        if (proc.exitCode === null && proc.signalCode === null) {
          proc.kill("SIGTERM");
        }
      }, 2000);
      proc.once("exit", () => {
        clearTimeout(killTimer);
        resolvePromise();
      });
      proc.stdin.end();
    });
  }
}

function normalizeText(str, ctx) {
  let out = str;
  if (ctx.projectDir) {
    out = out.split(ctx.projectDir).join("<PROJECT_DIR>");
  }
  if (ctx.bbId) {
    out = out.split(ctx.bbId).join("<BB_ID>");
  }
  out = out.replace(
    /\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z/g,
    "<ISO_TIMESTAMP>",
  );
  out = out.replace(
    /\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}-\d{3}Z/g,
    "<FILE_TIMESTAMP>",
  );
  return out;
}

function normalizeValue(val, ctx) {
  if (typeof val === "string") return normalizeText(val, ctx);
  if (Array.isArray(val)) return val.map((item) => normalizeValue(item, ctx));
  if (val && typeof val === "object") {
    const out = {};
    for (const [k, v] of Object.entries(val)) {
      out[normalizeText(k, ctx)] = normalizeValue(v, ctx);
    }
    return out;
  }
  return val;
}

function sha256(str) {
  return createHash("sha256").update(str, "utf8").digest("hex");
}

function buildSyntheticDocs() {
  return {
    north: [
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
    south: [
      "Synthetic Service South held steady at 42 ms p99 latency during the identical synthetic replay.",
      "Projected monthly synthetic compute spend for South is $10,800 with simpler shard warm-up.",
      "Cold-start recovery under empty cache has not yet been benchmarked.",
    ].join("\n"),
  };
}

async function runSingleStdioCapture(serverEntry, runIndex) {
  const projectDir = mkdtempSync(join(tmpdir(), `irys-bb-run-${runIndex}-`));
  const client = new McpStdioClient(serverEntry, projectDir);
  try {
    await client.start();
    const ctx = { projectDir, bbId: null };

    const initResult = await client.request("initialize", {
      protocolVersion: "2025-03-26",
      capabilities: {},
      clientInfo: { name: "nexus-reference-harness", version: "1.0.0" },
    });
    client.notify("notifications/initialized");

    const toolsListResult = await client.request("tools/list", {});
    const toolNames = (toolsListResult.tools || []).map((t) => t.name);
    if (toolNames.length !== EXPECTED_TOOL_COUNT) {
      throw new Error(
        `Expected ${EXPECTED_TOOL_COUNT} tools, got ${toolNames.length}: ${toolNames.join(", ")}`,
      );
    }

    const calls = [];
    const docs = buildSyntheticDocs();
    const recordCall = (step, tool, args, resultObj) => {
      calls.push({
        step,
        tool,
        arguments: normalizeValue(args, ctx),
        result: normalizeValue(resultObj.parsed, ctx),
      });
    };

    // 1. bb_list (empty)
    {
      const args = {};
      const res = await client.callTool("bb_list", args, "bb_list_empty");
      recordCall("bb_list_empty", "bb_list", args, res);
    }

    // 2. bb_create
    let bbId;
    {
      const args = {
        task: "Evaluate synthetic Service North vs Service South cache migration",
        metadata: JSON.stringify({ dataset: "synthetic-v1", env: "reference" }),
      };
      const res = await client.callTool("bb_create", args, "bb_create");
      bbId = res.parsed.blackboard_id;
      if (!/^[0-9a-f]{8}$/.test(bbId)) {
        throw new Error(`Unexpected blackboard_id format: ${bbId}`);
      }
      ctx.bbId = bbId;
      recordCall("bb_create", "bb_create", args, res);
    }

    // 3. bb_add_document (auto-detected markdown headings)
    {
      const args = {
        blackboard_id: bbId,
        name: "synthetic-north-notes.md",
        text: docs.north,
      };
      const res = await client.callTool("bb_add_document", args, "bb_add_document_1");
      recordCall("bb_add_document_1", "bb_add_document", args, res);
    }

    // 4. bb_add_document (explicit sections)
    {
      const args = {
        blackboard_id: bbId,
        name: "synthetic-south-notes.md",
        text: docs.south,
        sections: ["Overview", "Latency", "Risks"],
      };
      const res = await client.callTool("bb_add_document", args, "bb_add_document_2");
      recordCall("bb_add_document_2", "bb_add_document", args, res);
    }

    // 5. bb_add_entries (structured array format)
    {
      const args = {
        blackboard_id: bbId,
        worker_id: "synth-worker-a",
        entries: [
          {
            type: "observation",
            label: "North peak latency spike",
            content: "Synthetic Service North hit 185 ms p99 latency during retry amplification.",
            source: {
              document: "doc_1",
              section: "Throughput",
              evidence: "185 ms p99",
            },
            confidence: 0.9,
            tags: ["synthetic", "latency"],
            opens_questions: ["Does North retry storm trigger failover?"],
          },
          {
            type: "observation",
            label: "South steady p99 budget",
            content: "Synthetic Service South stayed at 42 ms p99 latency during the replay.",
            source: {
              document: "doc_2",
              section: "Latency",
              evidence: "42 ms p99",
            },
            confidence: 0.85,
            tags: ["synthetic", "latency"],
          },
          {
            type: "observation",
            label: "North monthly compute cost",
            content: "North projected monthly compute spend is $14,200.",
            source: {
              document: "doc_1",
              section: "Cost",
              evidence: "$14,200",
            },
            confidence: 0.8,
            tags: ["synthetic", "cost"],
          },
          {
            type: "calculation",
            label: "South lowers monthly spend",
            content: "South saves $3,400 per month (23.9%) relative to North.",
            source: {
              document: "doc_2",
              section: "Overview",
              evidence: "$10,800",
            },
            confidence: 0.88,
            tags: ["synthetic", "cost"],
            supports_entries: ["e2"],
          },
        ],
      };
      const res = await client.callTool("bb_add_entries", args, "bb_add_entries_array");
      recordCall("bb_add_entries_array", "bb_add_entries", args, res);
    }

    // 6. bb_add_entries (legacy JSON string format: contradiction, signal resolution, gap)
    {
      const legacyPayload = [
        {
          type: "analysis",
          label: "North latency disputes SLA",
          content: "North burst latency violates the synthetic 100 ms p99 SLA budget.",
          confidence: 0.72,
          tags: ["synthetic", "sla"],
          contradicts_entries: ["e1"],
        },
        {
          type: "strategy",
          label: "Phase rollout to South",
          content: "Pilot synthetic traffic migration to South after retry failover check.",
          confidence: 0.78,
          tags: ["synthetic", "plan"],
          addresses_signals: ["s1"],
        },
        {
          type: "gap",
          label: "Missing cold-start benchmark",
          content: "No synthetic cold-start recovery measurement exists for South.",
          source: {
            document: "doc_2",
            section: "Risks",
            evidence: "not yet been benchmarked",
          },
          confidence: 0.5,
          tags: ["synthetic", "gap"],
        },
      ];
      const args = {
        blackboard_id: bbId,
        entries: JSON.stringify(legacyPayload),
      };
      const res = await client.callTool("bb_add_entries", args, "bb_add_entries_json_string");
      recordCall("bb_add_entries_json_string", "bb_add_entries", args, res);
    }

    // 7. bb_add_signal (new critical signal)
    {
      const args = {
        blackboard_id: bbId,
        signal_type: "source_gap",
        content: "Verify synthetic cold-start recovery time",
        priority: "critical",
        origin_entry: "e7",
      };
      const res = await client.callTool("bb_add_signal", args, "bb_add_signal_create");
      recordCall("bb_add_signal_create", "bb_add_signal", args, res);
    }

    // 8. bb_add_signal (deduplicated case-insensitive match)
    {
      const args = {
        blackboard_id: bbId,
        signal_type: "source_gap",
        content: "verify synthetic cold-start recovery time",
        priority: "high",
      };
      const res = await client.callTool("bb_add_signal", args, "bb_add_signal_deduped");
      recordCall("bb_add_signal_deduped", "bb_add_signal", args, res);
    }

    // 9. bb_mark_read (partial on doc_1)
    {
      const args = {
        blackboard_id: bbId,
        doc_id: "doc_1",
        sections: ["Summary"],
      };
      const res = await client.callTool("bb_mark_read", args, "bb_mark_read_partial");
      recordCall("bb_mark_read_partial", "bb_mark_read", args, res);
    }

    // 10. bb_mark_read (full on doc_2)
    {
      const args = {
        blackboard_id: bbId,
        doc_id: "doc_2",
      };
      const res = await client.callTool("bb_mark_read", args, "bb_mark_read_full");
      recordCall("bb_mark_read_full", "bb_mark_read", args, res);
    }

    // 11. bb_search
    {
      const args = {
        blackboard_id: bbId,
        query: "latency",
        max_results: 10,
        context_chars: 120,
      };
      const res = await client.callTool("bb_search", args, "bb_search");
      recordCall("bb_search", "bb_search", args, res);
    }

    // 12. bb_convergence
    {
      const args = { blackboard_id: bbId };
      const res = await client.callTool("bb_convergence", args, "bb_convergence");
      recordCall("bb_convergence", "bb_convergence", args, res);
    }

    // 13. bb_get_state
    {
      const args = { blackboard_id: bbId };
      const res = await client.callTool("bb_get_state", args, "bb_get_state");
      recordCall("bb_get_state", "bb_get_state", args, res);
    }

    // 14. bb_synthesis
    {
      const args = { blackboard_id: bbId };
      const res = await client.callTool("bb_synthesis", args, "bb_synthesis");
      recordCall("bb_synthesis", "bb_synthesis", args, res);
    }

    // 15. bb_iterate
    {
      const args = { blackboard_id: bbId, expire_stale: true };
      const res = await client.callTool("bb_iterate", args, "bb_iterate");
      recordCall("bb_iterate", "bb_iterate", args, res);
    }

    // 16. bb_snapshot
    let snapshotPath;
    {
      const args = { blackboard_id: bbId, label: "synthetic-checkpoint" };
      const res = await client.callTool("bb_snapshot", args, "bb_snapshot");
      snapshotPath = res.parsed.path;
      recordCall("bb_snapshot", "bb_snapshot", args, res);
    }
    if (!existsSync(snapshotPath)) {
      throw new Error(`Snapshot file missing: ${snapshotPath}`);
    }
    const snapshotArtifact = normalizeValue(
      JSON.parse(readFileSync(snapshotPath, "utf8")),
      ctx,
    );

    // 17. bb_list (populated)
    {
      const args = {};
      const res = await client.callTool("bb_list", args, "bb_list_populated");
      recordCall("bb_list_populated", "bb_list", args, res);
    }

    // 18. bb_diagram
    {
      const args = {
        blackboard_id: bbId,
        direction: "TD",
        include_signals: true,
      };
      const res = await client.callTool("bb_diagram", args, "bb_diagram");
      recordCall("bb_diagram", "bb_diagram", args, res);
    }

    // 19. bb_export (default path)
    let exportPath;
    {
      const args = { blackboard_id: bbId };
      const res = await client.callTool("bb_export", args, "bb_export");
      exportPath = res.parsed.path;
      recordCall("bb_export", "bb_export", args, res);
    }
    if (!existsSync(exportPath)) {
      throw new Error(`Export HTML file missing: ${exportPath}`);
    }
    const rawExportHtml = readFileSync(exportPath, "utf8");
    const normalizedExportHtml = normalizeText(rawExportHtml, ctx);
    const stateMatch = normalizedExportHtml.match(
      /<script id="bb-state" type="application\/json">([\s\S]*?)<\/script>/,
    );
    if (!stateMatch) {
      throw new Error("Export HTML missing embedded #bb-state JSON script");
    }
    const embeddedState = JSON.parse(stateMatch[1]);
    const exportArtifact = {
      normalized_path: normalizeText(exportPath, ctx),
      normalized_html_bytes: Buffer.byteLength(normalizedExportHtml, "utf8"),
      normalized_html_sha256: sha256(normalizedExportHtml),
      checks: {
        starts_with_doctype: normalizedExportHtml.startsWith("<!doctype html>"),
        ends_with_html_close: normalizedExportHtml.trimEnd().endsWith("</html>"),
        has_canvas_graph: normalizedExportHtml.includes('<canvas id="graph"></canvas>'),
        has_synthetic_task: normalizedExportHtml.includes(
          "Evaluate synthetic Service North vs Service South cache migration",
        ),
        has_synthetic_label: normalizedExportHtml.includes("Phase rollout to South"),
        has_embedded_bb_state: true,
        omits_document_full_text: embeddedState.documents.every((d) => !Object.hasOwn(d, "text")),
        no_raw_project_dir_leak: !normalizedExportHtml.includes(projectDir),
        no_raw_bb_id_leak: !normalizedExportHtml.includes(bbId),
      },
      embedded_bb_state: embeddedState,
    };

    const calledTools = [...new Set(calls.map((c) => c.tool))].sort();
    const expectedTools = [...toolNames].sort();
    if (JSON.stringify(calledTools) !== JSON.stringify(expectedTools)) {
      throw new Error(
        `Did not cover all ${EXPECTED_TOOL_COUNT} tools. Called=${calledTools.join(",")} Expected=${expectedTools.join(",")}`,
      );
    }

    await client.close();

    return {
      stderrBytes: Buffer.byteLength(client.stderr, "utf8"),
      exportRawBytes: statSync(exportPath).size,
      files: {
        "initialize.json": `${JSON.stringify(normalizeValue(initResult, ctx), null, 2)}\n`,
        "tools-list.json": `${JSON.stringify(normalizeValue(toolsListResult, ctx), null, 2)}\n`,
        "workflow.json": `${JSON.stringify(
          {
            tool_count: toolNames.length,
            call_count: calls.length,
            tools_covered: calledTools,
            calls,
          },
          null,
          2,
        )}\n`,
        "snapshot-artifact.json": `${JSON.stringify(snapshotArtifact, null, 2)}\n`,
        "export-artifact.json": `${JSON.stringify(exportArtifact, null, 2)}\n`,
      },
    };
  } finally {
    await client.close();
    rmSync(projectDir, { recursive: true, force: true });
  }
}

function firstDiffLine(expected, actual) {
  const eLines = expected.split("\n");
  const aLines = actual.split("\n");
  const max = Math.max(eLines.length, aLines.length);
  for (let i = 0; i < max; i++) {
    if (eLines[i] !== aLines[i]) {
      return `line ${i + 1}:\n  expected: ${JSON.stringify(eLines[i])}\n  actual:   ${JSON.stringify(aLines[i])}`;
    }
  }
  return "content differs";
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  assertNode24();

  const tempRoot = mkdtempSync(join(tmpdir(), "irys-bb-ref-"));
  const pkgDir = join(tempRoot, "blackboard-mcp");
  const upstreamTestProjectDir = join(tempRoot, "upstream-test-project");
  mkdirSync(pkgDir, { recursive: true });
  mkdirSync(upstreamTestProjectDir, { recursive: true });

  try {
    console.log(`Node: ${process.version}`);
    console.log(`Source repo: ${opts.sourceRepo}`);
    const copyInfo = extractPinnedFromArchive(opts.sourceRepo, pkgDir, tempRoot);
    console.log(
      `Verified HEAD=${copyInfo.head}; extracted ${copyInfo.trackedFileCount} committed files from ${PINNED_SHA}:${SOURCE_SUBDIR} via git archive to temp`,
    );

    const staticAudit = inspectPackageAndLockfile(pkgDir);
    console.log(
      `Static script audit: package=${staticAudit.packageName}@${staticAudit.packageJsonVersion} (lock version field=${staticAudit.packageLockVersionField}, lockfileVersion=${staticAudit.lockfileVersion}, packages=${staticAudit.lockfilePackageCount}, hasInstallScript=0, lockScripts=0, missingIntegrity=${staticAudit.lockMissingIntegrity.length})`,
    );

    const npmArgs = [
      "ci",
      "--ignore-scripts",
      opts.offline ? "--offline" : "--prefer-offline",
      "--no-audit",
      "--no-fund",
    ];
    console.log(`Running: npm ${npmArgs.join(" ")}`);
    const ciRes = runChecked("npm", npmArgs, { cwd: pkgDir });
    console.log(ciRes.stdout.trim());

    const nodeModulesAudit = inspectInstalledNodeModules(pkgDir);
    console.log(
      `Installed node_modules audit: installScripts=${nodeModulesAudit.installScriptsCount}, otherLifecycleScripts=${nodeModulesAudit.otherLifecycleScriptsCount} (${nodeModulesAudit.otherLifecycleScriptKeys.join(", ")}), bindingGyp=${nodeModulesAudit.bindingGypCount}`,
    );

    console.log("Running: npm run build");
    runChecked("npm", ["run", "build"], { cwd: pkgDir });

    let upstreamTestSummary = "skipped";
    if (!opts.skipUpstreamTest) {
      console.log("Running: npm test (isolated CLAUDE_PROJECT_DIR)");
      const testRes = runChecked("npm", ["test"], {
        cwd: pkgDir,
        env: {
          ...process.env,
          CLAUDE_PROJECT_DIR: upstreamTestProjectDir,
          TZ: "UTC",
        },
      });
      const summaryLine = testRes.stdout
        .split("\n")
        .find((l) => l.includes("=== Results:"));
      upstreamTestSummary = summaryLine ? summaryLine.trim() : "passed";
      console.log(upstreamTestSummary);
    }

    const serverEntry = join(pkgDir, "dist", "index.js");
    const runs = [];
    for (let i = 1; i <= opts.repeat; i++) {
      const result = await runSingleStdioCapture(serverEntry, i);
      const exportInfo = JSON.parse(result.files["export-artifact.json"]);
      for (const [checkName, ok] of Object.entries(exportInfo.checks)) {
        if (!ok) {
          throw new Error(`Export check failed on run ${i}: ${checkName}`);
        }
      }
      if (result.stderrBytes !== 0) {
        throw new Error(`Unexpected stderr output on run ${i}: ${result.stderrBytes} bytes`);
      }
      console.log(
        `Stdio capture run ${i}/${opts.repeat}: 14 tools covered, export sha256=${exportInfo.normalized_html_sha256.slice(0, 16)}... (${exportInfo.normalized_html_bytes} normalized bytes, ${result.exportRawBytes} raw bytes), stderr=0B`,
      );
      runs.push(result);
    }

    // Verify all repeat runs are byte-for-byte identical after normalization.
    const baseline = runs[0].files;
    for (let i = 1; i < runs.length; i++) {
      for (const [fileName, content] of Object.entries(baseline)) {
        if (runs[i].files[fileName] !== content) {
          throw new Error(
            `Non-deterministic output between run 1 and run ${i + 1} in ${fileName}: ${firstDiffLine(content, runs[i].files[fileName])}`,
          );
        }
      }
    }
    console.log(`Determinism verified across ${opts.repeat}/${opts.repeat} identical runs.`);

    if (opts.updateFixtures) {
      mkdirSync(FIXTURES_DIR, { recursive: true });
      for (const [fileName, content] of Object.entries(baseline)) {
        writeFileSync(join(FIXTURES_DIR, fileName), content, "utf8");
      }
      console.log(`Updated ${Object.keys(baseline).length} fixture files in ${FIXTURES_DIR}`);
    } else {
      for (const [fileName, content] of Object.entries(baseline)) {
        const fixturePath = join(FIXTURES_DIR, fileName);
        if (!existsSync(fixturePath)) {
          throw new Error(`Missing fixture file: ${fixturePath} (run with --update-fixtures)`);
        }
        const expected = readFileSync(fixturePath, "utf8");
        if (expected !== content) {
          throw new Error(
            `Fixture mismatch for ${fileName}: ${firstDiffLine(expected, content)}`,
          );
        }
      }
      console.log(
        `Verified ${Object.keys(baseline).length} golden fixture files match byte-for-byte.`,
      );
    }

    console.log("Fixture SHA-256 digests:");
    for (const [fileName, content] of Object.entries(baseline)) {
      console.log(`  ${fileName}: ${sha256(content)} (${Buffer.byteLength(content, "utf8")} bytes)`);
    }
  } finally {
    if (opts.keepTemp) {
      console.log(`Kept temp directory: ${tempRoot}`);
    } else {
      rmSync(tempRoot, { recursive: true, force: true });
    }
  }
}

main().catch((err) => {
  console.error(`ERROR: ${err.message}`);
  process.exit(1);
});
