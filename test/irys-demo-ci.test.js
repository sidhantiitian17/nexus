import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import {
  chmodSync,
  existsSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const WORKFLOW_PATH = join(ROOT, '.github', 'workflows', 'ci.yml');
const WRAPPER_PATH = join(ROOT, 'scripts', 'irys-demo-ci.mjs');

const EXPECTED_SECCOMP_URL =
  'https://raw.githubusercontent.com/microsoft/playwright/3c14ce782706e0a5c474a7034e5eafbd4fe0b7a4/utils/docker/seccomp_profile.json';
const EXPECTED_SECCOMP_BLOB = 'fddc05fb520affb145404e6f6f647ca96af8087d';

const EXPECTED_READ_TOOLS = [
  'nexus_research_convergence',
  'nexus_research_coverage',
  'nexus_research_digest',
  'nexus_research_dispute_audit',
  'nexus_research_iteration_status',
  'nexus_research_read',
  'nexus_research_signal_list',
  'nexus_research_status',
  'nexus_research_synthesis',
];

function makeValidSummary(overrides = {}) {
  const base = {
    binaryPath: 'native/target/release/nexus',
    nodeVersion: '24.22.3',
    chromePathConfigured: true,
    isolatedHomeMode: '0700',
    networkAccess: 'none (127.0.0.1 ephemeral synthetic fixture server only)',
    syntheticFixtures: true,
    syntheticSeededEvidence: true,
    stepsPassed: 13,
    stepsTotal: 13,
    steps: {
      browserExtraction: {
        sourcesExtracted: 4,
        sandboxEnabled: true,
        allUntrusted: true,
        allLoopbackEvidenceRecordedFalse: true,
        extractsFileCreatedByLoopback: false,
        defaultMcpResearchTools: 0,
        defaultMcpStatusCode: 'UNSUPPORTED_OP',
      },
      syntheticEvidenceSeed: {
        label: 'SYNTHETIC_TEST_EVIDENCE',
        reason:
          'Loopback citations are refused by production evidence_ok and no extract-registration CLI exists.',
        initialSeededCount: 4,
        sources: [
          'https://alpha.example/report',
          'https://cdn.alpha.example/mirror',
          'https://beta.example/bulletin',
          'https://gamma.example/erratum',
        ],
        chainFormat: 'STATE-AUTH-01 HMAC-SHA256 (state.key 0600, extracts.jsonl 0600)',
      },
      readOnlySession: {
        researchReadTools: [...EXPECTED_READ_TOOLS],
        readToolCount: 9,
        writeRefusals: {
          nexus_research_claim: 'RESEARCH_AGENT_REQUIRED',
          nexus_research_doc_add: 'RESEARCH_AGENT_REQUIRED',
          nexus_research_signal_create: 'RESEARCH_AGENT_REQUIRED',
          nexus_research_resolve_dispute: 'RESEARCH_AGENT_REQUIRED',
          nexus_research_iteration_step: 'RESEARCH_AGENT_REQUIRED',
        },
      },
      pinnedWritersAndClaims: {
        researchToolCount: 23,
        spoofedAgentRpcErrorCode: -32602,
        convergenceOverrideRpcErrorCode: -32602,
        synthesisOverrideRpcErrorCode: -32602,
        iterationSpoofRpcErrorCode: -32602,
        alphaClaimed: true,
        canonicalCollisionClaimed: false,
        collisionHolder: 'worker-alpha',
        betaSeparateClaimed: true,
      },
      evidenceAndCorroboration: {
        loopbackFactRefusal: 'LEDGER_FACT_UNVERIFIED',
        unboundFactRefusal: 'LEDGER_EVIDENCE_UNBOUND',
        factSeq: 2,
        corrobSeq: 3,
        selfCorroborationRefusal: 'RESEARCH_SELF_CORROBORATION',
        sameHostCorroborationRefusal: 'RESEARCH_NOT_INDEPENDENT',
        activeClaimsBlockedReady: true,
        readyAfterCorroborationAndRelease: true,
        legacyConvergenceWrapperOmitted: true,
      },
      disputeAndMidRestart: {
        disputeSeq: 7,
        readyAfterDispute: false,
        disputedCount: 1,
        firstDigestStatus: 'DISPUTED',
        tightReadBytes: 427,
        tightReadTruncated: true,
        midRestartNoteCount: 7,
        midRestartHeadSeq: 7,
        midRestartDigestExactMatch: true,
      },
      docRevisionCoverage: {
        optionalDocId: 'doc_0123456789abcdef',
        requiredDocId: 'doc_fedcba9876543210',
        unknownSectionRefusal: 'COVERAGE_UNKNOWN_SECTION',
        staleCasRefusal: 'COVERAGE_REVISION_CONFLICT',
        rawV1Persisted: false,
        rawV2Persisted: false,
        selfReportedReadRemainedUnverified: true,
        rev1VerifiedWithExtract: true,
        rev2InvalidatedReadAndEvidence: true,
        tightCoverageBytes: 444,
      },
      protectedSignals: {
        protectedExpiryRefusals: {
          'KNOWLEDGE_GAP/CRITICAL': 'SIGNAL_TRANSITION_INVALID',
          'MISSING_EVIDENCE/LOW': 'SIGNAL_TRANSITION_INVALID',
          'CONTRADICTION/HIGH': 'SIGNAL_TRANSITION_INVALID',
        },
        acknowledgedProtectedStillBlocked: true,
        noSilentExpiryOnRead: true,
        nonProtectedStaleExpiredWithReason: true,
        closingContradictionLeftDisputeActive: true,
      },
      iterationControlAndCarryForward: {
        iter1Id: 'iter-0001',
        iter2Id: 'iter-0002',
        assignedAgent: 'worker-alpha',
        duplicateSameAgentCode: 'ITERATION_DUPLICATE_ASSIGNMENT',
        duplicateOtherAgentCode: 'ITERATION_DUPLICATE_ASSIGNMENT',
        interruptedDetected: true,
        priorSnapshotMatched: true,
        questionCarriedForward: true,
        criticalSignalCarriedForward: true,
        blockedSynthesisStatus: 'NOT_READY',
        blockedSynthesisVerifiedFindings: 0,
      },
      convergenceAndSynthesisReady: {
        simultaneousBlockers: [
          'CRITICAL_SIGNAL',
          'DISPUTED_FACTS',
          'MISSING_REQUIRED_EVIDENCE',
          'COVERAGE_REQUIRED_UNREAD',
          'COVERAGE_REQUIRED_UNVERIFIED',
          'UNRESOLVED_TASK',
          'UNRESOLVED_ITERATION_QUESTIONS',
        ],
        firstBlockerSeverity: 'CRITICAL',
        tightConvergenceBytes: 329,
        authorResolveRefusal: 'RESEARCH_NOT_INDEPENDENT',
        disputerResolveRefusal: 'RESEARCH_NOT_INDEPENDENT',
        questionClosedStopReason: 'CONVERGED',
        stoppedReopenRefusal: 'ITERATION_STOPPED',
        allFourSurfacesConverged: true,
        finalBlockerCount: 0,
        resolvedDisputes: 1,
        readySynthesisStatus: 'READY',
        readySynthesisVerifiedFindings: 1,
        readySynthesisVerifiedCitations: 2,
        budgetUsed: 25,
        budgetRemaining: 175,
      },
      finalRestartPersistence: {
        noteCount: 28,
        headSeq: 28,
        pagedSeqsCount: 28,
        converged: true,
        ready: true,
        iterationRunState: 'STOPPED',
        iterationStopReason: 'CONVERGED',
        synthesisStatus: 'READY',
        docRevision: 2,
        docEvidenceVerified: true,
        signalsResolved: 3,
        signalsExpired: 1,
        disputeAuditResolved: 1,
      },
      visualizeExports: {
        formats: ['json', 'markdown', 'mermaid', 'html'],
        runsPerFormat: 3,
        allDeterministic: true,
        readOnlyDiskUnchanged: true,
        budgetBytes: 32768,
        bytesByFormat: {
          json: 4096,
          markdown: 2048,
          mermaid: 1024,
          html: 5120,
        },
        rawDocBodiesAbsent: true,
      },
      memoryRestartIsolationForget: {
        tempHomeOnly: true,
        verification: 'unverified_memory',
        persistedAcrossRestart: true,
        projectMismatchCode: 'MEMORY_PROJECT_MISMATCH',
        otherProjectItems: 0,
        forgetState: 'forgotten',
        getAfterForgetCode: 'MEMORY_NOT_FOUND',
        searchAfterForgetItems: 0,
        sentinelLeakedInHistory: false,
      },
    },
    elapsedMs: 1234,
    ok: true,
  };
  return structuredClone({ ...base, ...overrides });
}

function makeTempFixture(fn) {
  const dir = mkdtempSync(join(tmpdir(), 'nexus-demo-ci-test-'));
  try {
    return fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

async function makeTempFixtureAsync(fn) {
  const dir = mkdtempSync(join(tmpdir(), 'nexus-demo-ci-test-'));
  try {
    return await fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function assertPidNotAlive(pid, msg) {
  try {
    process.kill(pid, 0);
  } catch (err) {
    assert.equal(err.code, 'ESRCH', `${msg} (unexpected error: ${err.code})`);
    return;
  }
  if (existsSync(`/proc/${pid}/stat`)) {
    const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
    const rparen = stat.lastIndexOf(')');
    const state = rparen === -1 ? '' : stat.slice(rparen + 2).trim().split(/\s+/)[0];
    assert.equal(state, 'Z', `${msg} (pid=${pid} still alive in state=${state})`);
    return;
  }
  assert.fail(`${msg} (pid=${pid} still responds to kill(0))`);
}

function writeFakeBinary(dir) {
  const binPath = join(dir, 'fake-nexus');
  writeFileSync(binPath, '#!/bin/sh\nexit 0\n', { mode: 0o755 });
  chmodSync(binPath, 0o755);
  return binPath;
}

function writeFakeDemo(dir, body) {
  const scriptPath = join(dir, 'fake-demo.mjs');
  writeFileSync(scriptPath, body, { mode: 0o644 });
  return scriptPath;
}

function extractJobBlock(yaml, jobName) {
  const lines = yaml.split('\n');
  const startIdx = lines.findIndex((l) => l === `  ${jobName}:`);
  if (startIdx === -1) return null;
  let endIdx = lines.length;
  for (let i = startIdx + 1; i < lines.length; i += 1) {
    if (/^  [a-zA-Z0-9_-]+:\s*$/.test(lines[i])) {
      endIdx = i;
      break;
    }
  }
  return lines.slice(startIdx, endIdx).join('\n');
}

async function loadWrapper() {
  assert.equal(existsSync(WRAPPER_PATH), true, 'missing scripts/irys-demo-ci.mjs wrapper');
  return import(pathToFileURL(WRAPPER_PATH).href);
}

test('CI workflow defines dedicated irys-demo gate with pinned Chrome Docker build and checked seccomp', () => {
  const yaml = readFileSync(WORKFLOW_PATH, 'utf8');
  const gateJob = extractJobBlock(yaml, 'gate');
  assert.ok(gateJob, 'existing gate job must remain present');
  assert.match(gateJob, /docker build -t nexus-gate \./);
  assert.ok(gateJob.includes(EXPECTED_SECCOMP_URL));
  assert.ok(gateJob.includes(EXPECTED_SECCOMP_BLOB));
  assert.match(gateJob, /docker run --rm --security-opt "seccomp=\$profile" nexus-gate\s*$/m);

  const demoJob = extractJobBlock(yaml, 'irys-demo');
  assert.ok(demoJob, 'missing dedicated irys-demo job in .github/workflows/ci.yml');
  assert.match(demoJob, /docker build -t nexus-gate \./, 'irys-demo job must build pinned nexus-gate image');
  assert.ok(demoJob.includes(EXPECTED_SECCOMP_URL), 'irys-demo job must use pinned Playwright seccomp URL');
  assert.ok(demoJob.includes(EXPECTED_SECCOMP_BLOB), 'irys-demo job must verify seccomp blob hash');
  assert.match(demoJob, /--security-opt "seccomp=\$profile"/, 'irys-demo job must apply checked seccomp profile');
  const demoCommandLines = demoJob
    .split('\n')
    .filter((l) => !l.trimStart().startsWith('#'))
    .join('\n');
  const dockerRunMatch = demoCommandLines.match(
    /docker run --rm --security-opt "seccomp=\$profile" nexus-gate\s*(?:\\\s*\n\s*)?sh -c '([^']+)'/,
  );
  assert.ok(
    dockerRunMatch,
    'irys-demo job must run sh -c inside seccomp-confined nexus-gate container',
  );
  assert.doesNotMatch(
    dockerRunMatch[1],
    /[;|]/,
    'irys-demo container commands must be fail-closed with && (no ; or ||)',
  );
  const containerCmds = dockerRunMatch[1].split('&&').map((part) => part.trim());
  assert.ok(
    containerCmds.includes('bash scripts/check-chrome.sh'),
    'irys-demo job must re-check pinned Chrome version at runtime',
  );
  assert.ok(
    containerCmds.includes('node --test test/irys-demo-ci.test.js'),
    'irys-demo job must run node --test test/irys-demo-ci.test.js',
  );
  assert.ok(
    containerCmds.includes('node scripts/irys-demo-ci.mjs native/target/release/nexus'),
    'irys-demo job must invoke scripts/irys-demo-ci.mjs on native/target/release/nexus',
  );
  assert.doesNotMatch(demoJob, /--no-sandbox/, 'irys-demo job must keep Chrome sandbox enabled');
  assert.doesNotMatch(demoJob, /--privileged/, 'irys-demo job must never use --privileged');
});

test('wrapper CLI fails closed when binary or demo script is missing', async () => {
  const { runDemoCi } = await loadWrapper();
  makeTempFixture((dir) => {
    const missingBin = join(dir, 'does-not-exist-nexus');
    const r = spawnSync(process.execPath, [WRAPPER_PATH, missingBin], {
      encoding: 'utf8',
    });
    assert.notEqual(r.status, 0, 'missing binary must fail closed');
  });

  await makeTempFixtureAsync(async (dir) => {
    const bin = writeFakeBinary(dir);
    await assert.rejects(
      () => runDemoCi({ demoScript: join(dir, 'missing-irys-demo.mjs'), binaryPath: bin, runs: 3 }),
      /missing|not found|ENOENT/i,
    );
  });
});

test('validator rejects malformed JSON and missing stages', async () => {
  const { validateDemoSummary, parseDemoOutput } = await loadWrapper();
  assert.throws(() => parseDemoOutput('not json at all'), /JSON/i);
  assert.throws(() => parseDemoOutput('log line\n{}\n'), /JSON/i);
  assert.throws(() => validateDemoSummary(null), /object/i);

  const missingSteps = makeValidSummary();
  delete missingSteps.steps;
  assert.throws(() => validateDemoSummary(missingSteps), /steps/i);

  const wrongPassed = makeValidSummary({ stepsPassed: 12 });
  assert.throws(() => validateDemoSummary(wrongPassed), /stepsPassed|13/i);

  const wrongTotal = makeValidSummary({ stepsTotal: 12 });
  assert.throws(() => validateDemoSummary(wrongTotal), /stepsTotal|13/i);

  const omittedStage = makeValidSummary();
  delete omittedStage.steps.protectedSignals;
  assert.throws(() => validateDemoSummary(omittedStage), /protectedSignals|stage/i);

  const extraStage = makeValidSummary();
  extraStage.steps.unexpectedExtraStage = { ok: true };
  assert.throws(() => validateDemoSummary(extraStage), /unexpected|stage/i);
});

test('validator rejects wrong intermediate blocking states', async () => {
  const { validateDemoSummary } = await loadWrapper();

  const cases = [
    ['sandbox disabled', (s) => { s.steps.browserExtraction.sandboxEnabled = false; }],
    ['loopback recorded evidence', (s) => { s.steps.browserExtraction.allLoopbackEvidenceRecordedFalse = false; }],
    ['default mcp leaked research tools', (s) => { s.steps.browserExtraction.defaultMcpResearchTools = 1; }],
    ['wrong read tool count', (s) => { s.steps.readOnlySession.readToolCount = 8; }],
    ['missing write refusal', (s) => { s.steps.readOnlySession.writeRefusals.nexus_research_claim = 'OK'; }],
    ['spoofed agent allowed', (s) => { s.steps.pinnedWritersAndClaims.spoofedAgentRpcErrorCode = 0; }],
    ['claim collision succeeded', (s) => { s.steps.pinnedWritersAndClaims.canonicalCollisionClaimed = true; }],
    ['self corroboration allowed', (s) => { s.steps.evidenceAndCorroboration.selfCorroborationRefusal = 'OK'; }],
    ['same host corroboration allowed', (s) => { s.steps.evidenceAndCorroboration.sameHostCorroborationRefusal = 'OK'; }],
    ['active claims did not block ready', (s) => { s.steps.evidenceAndCorroboration.activeClaimsBlockedReady = false; }],
    ['dispute stayed ready', (s) => { s.steps.disputeAndMidRestart.readyAfterDispute = true; }],
    ['tight read exceeded budget', (s) => { s.steps.disputeAndMidRestart.tightReadBytes = 600; }],
    ['raw doc leaked', (s) => { s.steps.docRevisionCoverage.rawV1Persisted = true; }],
    ['stale CAS allowed', (s) => { s.steps.docRevisionCoverage.staleCasRefusal = 'OK'; }],
    ['rev2 did not invalidate', (s) => { s.steps.docRevisionCoverage.rev2InvalidatedReadAndEvidence = false; }],
    ['protected signal expiry allowed', (s) => { s.steps.protectedSignals.protectedExpiryRefusals['KNOWLEDGE_GAP/CRITICAL'] = 'OK'; }],
    ['closing contradiction cleared dispute', (s) => { s.steps.protectedSignals.closingContradictionLeftDisputeActive = false; }],
    ['duplicate iteration assignment allowed', (s) => { s.steps.iterationControlAndCarryForward.duplicateOtherAgentCode = 'OK'; }],
    ['blocked synthesis promoted disputed fact', (s) => { s.steps.iterationControlAndCarryForward.blockedSynthesisVerifiedFindings = 1; }],
    ['missing simultaneous blocker', (s) => { s.steps.convergenceAndSynthesisReady.simultaneousBlockers = ['DISPUTED_FACTS']; }],
    ['author resolved own dispute', (s) => { s.steps.convergenceAndSynthesisReady.authorResolveRefusal = 'OK'; }],
    ['stopped iteration reopened', (s) => { s.steps.convergenceAndSynthesisReady.stoppedReopenRefusal = 'OK'; }],
    ['visualize not deterministic', (s) => { s.steps.visualizeExports.allDeterministic = false; }],
    ['visualize mutated disk', (s) => { s.steps.visualizeExports.readOnlyDiskUnchanged = false; }],
    ['memory isolation broken', (s) => { s.steps.memoryRestartIsolationForget.projectMismatchCode = 'OK'; }],
    ['memory forget leaked sentinel', (s) => { s.steps.memoryRestartIsolationForget.sentinelLeakedInHistory = true; }],
  ];

  for (const [label, mutate] of cases) {
    const s = makeValidSummary();
    mutate(s);
    assert.throws(() => validateDemoSummary(s), `expected rejection for: ${label}`);
  }
});

test('validator rejects final false and non-converged final state', async () => {
  const { validateDemoSummary } = await loadWrapper();

  const okFalse = makeValidSummary({ ok: false });
  assert.throws(() => validateDemoSummary(okFalse), /ok/i);

  const okMissing = makeValidSummary();
  delete okMissing.ok;
  assert.throws(() => validateDemoSummary(okMissing), /ok/i);

  const notConverged = makeValidSummary();
  notConverged.steps.finalRestartPersistence.converged = false;
  assert.throws(() => validateDemoSummary(notConverged), /converged/i);

  const notReady = makeValidSummary();
  notReady.steps.finalRestartPersistence.ready = false;
  assert.throws(() => validateDemoSummary(notReady), /ready/i);

  const synthNotReady = makeValidSummary();
  synthNotReady.steps.finalRestartPersistence.synthesisStatus = 'NOT_READY';
  assert.throws(() => validateDemoSummary(synthNotReady), /synthesisStatus|READY/i);
});

test('validator rejects restart mismatches', async () => {
  const { validateDemoSummary } = await loadWrapper();

  const midMismatch = makeValidSummary();
  midMismatch.steps.disputeAndMidRestart.midRestartDigestExactMatch = false;
  assert.throws(() => validateDemoSummary(midMismatch), /midRestart|restart/i);

  const pageMismatch = makeValidSummary();
  pageMismatch.steps.finalRestartPersistence.pagedSeqsCount = 27;
  assert.throws(() => validateDemoSummary(pageMismatch), /pagedSeqsCount|noteCount/i);

  const headRegressed = makeValidSummary();
  headRegressed.steps.finalRestartPersistence.headSeq = 5;
  assert.throws(() => validateDemoSummary(headRegressed), /headSeq/i);

  const wrongDocRev = makeValidSummary();
  wrongDocRev.steps.finalRestartPersistence.docRevision = 1;
  assert.throws(() => validateDemoSummary(wrongDocRev), /docRevision/i);

  const wrongStopReason = makeValidSummary();
  wrongStopReason.steps.finalRestartPersistence.iterationStopReason = 'CANCELLED';
  assert.throws(() => validateDemoSummary(wrongStopReason), /iterationStopReason|CONVERGED/i);
});

test('runner detects nondeterministic results across 3 runs and accepts elapsedMs-only drift', async () => {
  const { runDemoCi } = await loadWrapper();

  await makeTempFixtureAsync(async (dir) => {
    const bin = writeFakeBinary(dir);
    const counter = join(dir, 'count');
    const summaryTemplate = makeValidSummary();
    const demo = writeFakeDemo(
      dir,
      `
import fs from 'node:fs';
const n = fs.existsSync(${JSON.stringify(counter)}) ? Number(fs.readFileSync(${JSON.stringify(counter)}, 'utf8')) + 1 : 1;
fs.writeFileSync(${JSON.stringify(counter)}, String(n));
const s = ${JSON.stringify(summaryTemplate)};
s.elapsedMs = 1000 + n;
if (n === 2) s.steps.visualizeExports.bytesByFormat.json += 1;
process.stdout.write(JSON.stringify(s, null, 2) + '\\n');
`,
    );
    await assert.rejects(
      () => runDemoCi({ demoScript: demo, binaryPath: bin, runs: 3, timeoutMs: 5000 }),
      /reproduc|determinis|mismatch/i,
    );
  });

  await makeTempFixtureAsync(async (dir) => {
    const bin = writeFakeBinary(dir);
    const counter = join(dir, 'count');
    const argvLog = join(dir, 'argv.jsonl');
    const summaryTemplate = makeValidSummary();
    const demo = writeFakeDemo(
      dir,
      `
import fs from 'node:fs';
const n = fs.existsSync(${JSON.stringify(counter)}) ? Number(fs.readFileSync(${JSON.stringify(counter)}, 'utf8')) + 1 : 1;
fs.writeFileSync(${JSON.stringify(counter)}, String(n));
fs.appendFileSync(${JSON.stringify(argvLog)}, JSON.stringify(process.argv.slice(2)) + '\\n');
const s = ${JSON.stringify(summaryTemplate)};
s.elapsedMs = 1000 + n * 17;
process.stdout.write(JSON.stringify(s, null, 2) + '\\n');
`,
    );
    const report = await runDemoCi({ demoScript: demo, binaryPath: bin, runs: 3, timeoutMs: 5000 });
    assert.equal(report.ok, true);
    assert.equal(report.runsCompleted, 3);
    assert.equal(report.reproducible, true);
    const invocations = readFileSync(argvLog, 'utf8')
      .trim()
      .split('\n')
      .map((l) => JSON.parse(l));
    assert.equal(invocations.length, 3);
    for (const args of invocations) {
      assert.deepEqual(args, [bin, '--json']);
    }
  });
});

test('runner fails closed on leaked temp state and leaked subprocesses', async () => {
  const { runDemoCi } = await loadWrapper();

  await makeTempFixtureAsync(async (dir) => {
    const bin = writeFakeBinary(dir);
    const summaryTemplate = makeValidSummary();
    const demo = writeFakeDemo(
      dir,
      `
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
const leak = fs.mkdtempSync(path.join(os.tmpdir(), 'nexus-irys-demo-leak-'));
fs.writeFileSync(path.join(leak, 'state.txt'), 'leftover');
process.stdout.write(JSON.stringify(${JSON.stringify(summaryTemplate)}, null, 2) + '\\n');
`,
    );
    await assert.rejects(
      () => runDemoCi({ demoScript: demo, binaryPath: bin, runs: 3, timeoutMs: 5000 }),
      /temp|cleanup/i,
    );
  });

  await makeTempFixtureAsync(async (dir) => {
    const bin = writeFakeBinary(dir);
    const pidFile = join(dir, 'leaked.pid');
    const summaryTemplate = makeValidSummary();
    const demo = writeFakeDemo(
      dir,
      `
import fs from 'node:fs';
import { spawn } from 'node:child_process';
const child = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 30000)'], {
  stdio: 'ignore',
});
fs.writeFileSync(${JSON.stringify(pidFile)}, String(child.pid));
child.unref();
process.stdout.write(JSON.stringify(${JSON.stringify(summaryTemplate)}, null, 2) + '\\n');
process.exit(0);
`,
    );
    try {
      await assert.rejects(
        () => runDemoCi({ demoScript: demo, binaryPath: bin, runs: 3, timeoutMs: 5000 }),
        /subprocess|process|cleanup/i,
      );
      if (existsSync(pidFile)) {
        const leakedPid = Number(readFileSync(pidFile, 'utf8').trim());
        assertPidNotAlive(leakedPid, 'leaked subprocess must be cleaned up');
      }
    } finally {
      if (existsSync(pidFile)) {
        const leakedPid = Number(readFileSync(pidFile, 'utf8').trim());
        try {
          process.kill(leakedPid, 'SIGKILL');
        } catch {
          // already gone
        }
      }
    }
  });
});

test('runner fails closed on subprocess failure and timeout', async () => {
  const { runDemoCi } = await loadWrapper();

  await makeTempFixtureAsync(async (dir) => {
    const bin = writeFakeBinary(dir);
    const summaryTemplate = makeValidSummary();
    const demo = writeFakeDemo(
      dir,
      `
process.stdout.write(JSON.stringify(${JSON.stringify(summaryTemplate)}, null, 2) + '\\n');
process.exit(2);
`,
    );
    await assert.rejects(
      () => runDemoCi({ demoScript: demo, binaryPath: bin, runs: 3, timeoutMs: 5000 }),
      /exit|status|code|fail/i,
    );
  });

  await makeTempFixtureAsync(async (dir) => {
    const bin = writeFakeBinary(dir);
    const pidFile = join(dir, 'child.pid');
    const demo = writeFakeDemo(
      dir,
      `
import fs from 'node:fs';
import { spawn } from 'node:child_process';
const child = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 30000)'], {
  stdio: 'ignore',
});
fs.writeFileSync(${JSON.stringify(pidFile)}, String(child.pid));
setTimeout(() => {}, 30000);
`,
    );
    try {
      await assert.rejects(
        () => runDemoCi({ demoScript: demo, binaryPath: bin, runs: 3, timeoutMs: 300 }),
        /timeout/i,
      );
      if (existsSync(pidFile)) {
        const childPid = Number(readFileSync(pidFile, 'utf8').trim());
        assertPidNotAlive(childPid, 'timed-out child subprocess must be killed');
      }
    } finally {
      if (existsSync(pidFile)) {
        const childPid = Number(readFileSync(pidFile, 'utf8').trim());
        try {
          process.kill(childPid, 'SIGKILL');
        } catch {
          // already gone
        }
      }
    }
  });
});
