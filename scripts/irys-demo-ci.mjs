#!/usr/bin/env node
// Fail-closed CI wrapper for `scripts/irys-demo.mjs`.
//
// Runs `node scripts/irys-demo.mjs <nexus-binary> --json` 3 consecutive times
// and validates on every run:
//   - Exit status 0 and no signal termination, within timeout.
//   - Strict single-JSON-object stdout with `ok: true`, `stepsPassed: 13`,
//     `stepsTotal: 13`, and exact 13 stage keys.
//   - Expected intermediate blocking/refusal invariants across all 13 stages.
//   - Final converged/ready state and mid/final restart persistence parity.
//   - Subprocess cleanup (process group + /proc TMPDIR scan) and temp state
//     cleanup (isolated per-run TMPDIR empty on exit).
//   - Normalized reproducibility across all 3 runs (only `elapsedMs` normalized).
//
// Usage:
//   node scripts/irys-demo-ci.mjs [path-to-nexus-binary]
//
// Defaults to `native/target/release/nexus` relative to repo root.

import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const DEFAULT_DEMO_SCRIPT = path.resolve(REPO_ROOT, 'scripts', 'irys-demo.mjs');
const DEFAULT_BIN = path.resolve(REPO_ROOT, 'native', 'target', 'release', 'nexus');
const REQUIRED_RUNS = 3;
const DEFAULT_TIMEOUT_MS = 180_000;
const MAX_OUTPUT_BYTES = 4 * 1024 * 1024;
const CLEANUP_SETTLE_MS = 2_000;

export const REQUIRED_STAGES = Object.freeze([
  'browserExtraction',
  'syntheticEvidenceSeed',
  'readOnlySession',
  'pinnedWritersAndClaims',
  'evidenceAndCorroboration',
  'disputeAndMidRestart',
  'docRevisionCoverage',
  'protectedSignals',
  'iterationControlAndCarryForward',
  'convergenceAndSynthesisReady',
  'finalRestartPersistence',
  'visualizeExports',
  'memoryRestartIsolationForget',
]);

const EXPECTED_READ_TOOLS = Object.freeze([
  'nexus_research_convergence',
  'nexus_research_coverage',
  'nexus_research_digest',
  'nexus_research_dispute_audit',
  'nexus_research_iteration_status',
  'nexus_research_read',
  'nexus_research_signal_list',
  'nexus_research_status',
  'nexus_research_synthesis',
]);

const EXPECTED_WRITE_REFUSALS = Object.freeze([
  'nexus_research_claim',
  'nexus_research_doc_add',
  'nexus_research_signal_create',
  'nexus_research_resolve_dispute',
  'nexus_research_iteration_step',
]);

const EXPECTED_SEEDED_INITIAL_SOURCES = Object.freeze([
  'https://alpha.example/report',
  'https://cdn.alpha.example/mirror',
  'https://beta.example/bulletin',
  'https://gamma.example/erratum',
]);

const EXPECTED_PROTECTED_SIGNALS = Object.freeze([
  'KNOWLEDGE_GAP/CRITICAL',
  'MISSING_EVIDENCE/LOW',
  'CONTRADICTION/HIGH',
]);

const EXPECTED_SIMULTANEOUS_BLOCKERS = Object.freeze([
  'DISPUTED_FACTS',
  'CRITICAL_SIGNAL',
  'MISSING_REQUIRED_EVIDENCE',
  'COVERAGE_REQUIRED_UNREAD',
  'COVERAGE_REQUIRED_UNVERIFIED',
  'UNRESOLVED_ITERATION_QUESTIONS',
]);

const EXPECTED_VIZ_FORMATS = Object.freeze(['json', 'markdown', 'mermaid', 'html']);

function fail(msg) {
  throw new Error(msg);
}

function isPlainObject(v) {
  return v !== null && typeof v === 'object' && !Array.isArray(v);
}

function assertExact(actual, expected, label) {
  if (actual !== expected) {
    fail(`${label}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

function assertPositiveInt(value, label) {
  if (!Number.isInteger(value) || value <= 0) {
    fail(`${label}: expected positive integer, got ${JSON.stringify(value)}`);
  }
}

function assertNonNegInt(value, label) {
  if (!Number.isInteger(value) || value < 0) {
    fail(`${label}: expected non-negative integer, got ${JSON.stringify(value)}`);
  }
}

function assertBoundedInt(value, max, label) {
  assertPositiveInt(value, label);
  if (value > max) {
    fail(`${label}: ${value} exceeded budget ${max}`);
  }
}

function assertExactKeys(obj, expectedKeys, label) {
  if (!isPlainObject(obj)) {
    fail(`${label}: expected plain object`);
  }
  const actual = Object.keys(obj).sort();
  const expected = [...expectedKeys].sort();
  if (actual.length !== expected.length || actual.some((k, i) => k !== expected[i])) {
    const missing = expected.filter((k) => !actual.includes(k));
    const unexpected = actual.filter((k) => !expected.includes(k));
    fail(
      `${label}: key mismatch (missing=${JSON.stringify(missing)}, unexpected=${JSON.stringify(unexpected)})`,
    );
  }
}

function assertStringArrayEqual(actual, expected, label) {
  if (!Array.isArray(actual)) {
    fail(`${label}: expected array`);
  }
  if (actual.length !== expected.length || actual.some((v, i) => v !== expected[i])) {
    fail(`${label}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

export function parseDemoOutput(rawStdout) {
  if (typeof rawStdout !== 'string') {
    fail('demo stdout must be a string');
  }
  const trimmed = rawStdout.trim();
  if (!trimmed) {
    fail('demo stdout is empty (expected JSON object)');
  }
  if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) {
    fail('demo stdout must contain only a single JSON object');
  }
  let parsed;
  try {
    parsed = JSON.parse(trimmed);
  } catch (err) {
    fail(`demo stdout is invalid JSON: ${err.message}`);
  }
  if (!isPlainObject(parsed)) {
    fail('demo stdout JSON must be an object');
  }
  return parsed;
}

export function validateDemoSummary(summary) {
  if (!isPlainObject(summary)) {
    fail('demo summary must be a plain object');
  }
  assertExact(summary.ok, true, 'summary.ok');
  assertExact(summary.stepsTotal, 13, 'summary.stepsTotal');
  assertExact(summary.stepsPassed, 13, 'summary.stepsPassed');
  assertExact(summary.isolatedHomeMode, '0700', 'summary.isolatedHomeMode');
  assertExact(summary.syntheticFixtures, true, 'summary.syntheticFixtures');
  assertExact(summary.syntheticSeededEvidence, true, 'summary.syntheticSeededEvidence');
  if (
    typeof summary.elapsedMs !== 'number' ||
    !Number.isFinite(summary.elapsedMs) ||
    summary.elapsedMs < 0
  ) {
    fail(`summary.elapsedMs: expected finite non-negative number, got ${JSON.stringify(summary.elapsedMs)}`);
  }
  if (typeof summary.binaryPath !== 'string' || summary.binaryPath.length === 0) {
    fail('summary.binaryPath: expected non-empty string');
  }
  if (typeof summary.nodeVersion !== 'string' || summary.nodeVersion.length === 0) {
    fail('summary.nodeVersion: expected non-empty string');
  }
  if (typeof summary.chromePathConfigured !== 'boolean') {
    fail('summary.chromePathConfigured: expected boolean');
  }

  if (!isPlainObject(summary.steps)) {
    fail('summary.steps must be a plain object');
  }
  assertExactKeys(summary.steps, REQUIRED_STAGES, 'summary.steps (13 stages)');

  const s = summary.steps;

  // 1. browserExtraction
  const be = s.browserExtraction;
  if (!isPlainObject(be)) fail('steps.browserExtraction must be an object');
  assertExact(be.sourcesExtracted, 4, 'browserExtraction.sourcesExtracted');
  assertExact(be.sandboxEnabled, true, 'browserExtraction.sandboxEnabled');
  assertExact(be.allUntrusted, true, 'browserExtraction.allUntrusted');
  assertExact(
    be.allLoopbackEvidenceRecordedFalse,
    true,
    'browserExtraction.allLoopbackEvidenceRecordedFalse',
  );
  assertExact(
    be.extractsFileCreatedByLoopback,
    false,
    'browserExtraction.extractsFileCreatedByLoopback',
  );
  assertExact(be.defaultMcpResearchTools, 0, 'browserExtraction.defaultMcpResearchTools');
  assertExact(be.defaultMcpStatusCode, 'UNSUPPORTED_OP', 'browserExtraction.defaultMcpStatusCode');

  // 2. syntheticEvidenceSeed
  const ses = s.syntheticEvidenceSeed;
  if (!isPlainObject(ses)) fail('steps.syntheticEvidenceSeed must be an object');
  assertExact(ses.label, 'SYNTHETIC_TEST_EVIDENCE', 'syntheticEvidenceSeed.label');
  assertExact(ses.initialSeededCount, 4, 'syntheticEvidenceSeed.initialSeededCount');
  assertStringArrayEqual(ses.sources, EXPECTED_SEEDED_INITIAL_SOURCES, 'syntheticEvidenceSeed.sources');

  // 3. readOnlySession
  const ro = s.readOnlySession;
  if (!isPlainObject(ro)) fail('steps.readOnlySession must be an object');
  assertExact(ro.readToolCount, 9, 'readOnlySession.readToolCount');
  assertStringArrayEqual(ro.researchReadTools, EXPECTED_READ_TOOLS, 'readOnlySession.researchReadTools');
  assertExactKeys(ro.writeRefusals, EXPECTED_WRITE_REFUSALS, 'readOnlySession.writeRefusals');
  for (const tool of EXPECTED_WRITE_REFUSALS) {
    assertExact(ro.writeRefusals[tool], 'RESEARCH_AGENT_REQUIRED', `readOnlySession.writeRefusals.${tool}`);
  }

  // 4. pinnedWritersAndClaims
  const pw = s.pinnedWritersAndClaims;
  if (!isPlainObject(pw)) fail('steps.pinnedWritersAndClaims must be an object');
  assertExact(pw.researchToolCount, 23, 'pinnedWritersAndClaims.researchToolCount');
  assertExact(pw.spoofedAgentRpcErrorCode, -32602, 'pinnedWritersAndClaims.spoofedAgentRpcErrorCode');
  assertExact(
    pw.convergenceOverrideRpcErrorCode,
    -32602,
    'pinnedWritersAndClaims.convergenceOverrideRpcErrorCode',
  );
  assertExact(
    pw.synthesisOverrideRpcErrorCode,
    -32602,
    'pinnedWritersAndClaims.synthesisOverrideRpcErrorCode',
  );
  assertExact(
    pw.iterationSpoofRpcErrorCode,
    -32602,
    'pinnedWritersAndClaims.iterationSpoofRpcErrorCode',
  );
  assertExact(pw.alphaClaimed, true, 'pinnedWritersAndClaims.alphaClaimed');
  assertExact(pw.canonicalCollisionClaimed, false, 'pinnedWritersAndClaims.canonicalCollisionClaimed');
  assertExact(pw.collisionHolder, 'worker-alpha', 'pinnedWritersAndClaims.collisionHolder');
  assertExact(pw.betaSeparateClaimed, true, 'pinnedWritersAndClaims.betaSeparateClaimed');

  // 5. evidenceAndCorroboration
  const ec = s.evidenceAndCorroboration;
  if (!isPlainObject(ec)) fail('steps.evidenceAndCorroboration must be an object');
  assertExact(ec.loopbackFactRefusal, 'LEDGER_FACT_UNVERIFIED', 'evidenceAndCorroboration.loopbackFactRefusal');
  assertExact(ec.unboundFactRefusal, 'LEDGER_EVIDENCE_UNBOUND', 'evidenceAndCorroboration.unboundFactRefusal');
  assertPositiveInt(ec.factSeq, 'evidenceAndCorroboration.factSeq');
  assertPositiveInt(ec.corrobSeq, 'evidenceAndCorroboration.corrobSeq');
  if (ec.corrobSeq <= ec.factSeq) {
    fail(`evidenceAndCorroboration.corrobSeq (${ec.corrobSeq}) must exceed factSeq (${ec.factSeq})`);
  }
  assertExact(
    ec.selfCorroborationRefusal,
    'RESEARCH_SELF_CORROBORATION',
    'evidenceAndCorroboration.selfCorroborationRefusal',
  );
  assertExact(
    ec.sameHostCorroborationRefusal,
    'RESEARCH_NOT_INDEPENDENT',
    'evidenceAndCorroboration.sameHostCorroborationRefusal',
  );
  assertExact(ec.activeClaimsBlockedReady, true, 'evidenceAndCorroboration.activeClaimsBlockedReady');
  assertExact(
    ec.readyAfterCorroborationAndRelease,
    true,
    'evidenceAndCorroboration.readyAfterCorroborationAndRelease',
  );
  assertExact(
    ec.legacyConvergenceWrapperOmitted,
    true,
    'evidenceAndCorroboration.legacyConvergenceWrapperOmitted',
  );

  // 6. disputeAndMidRestart
  const dm = s.disputeAndMidRestart;
  if (!isPlainObject(dm)) fail('steps.disputeAndMidRestart must be an object');
  assertPositiveInt(dm.disputeSeq, 'disputeAndMidRestart.disputeSeq');
  if (dm.disputeSeq <= ec.corrobSeq) {
    fail(`disputeAndMidRestart.disputeSeq (${dm.disputeSeq}) must exceed corrobSeq (${ec.corrobSeq})`);
  }
  assertExact(dm.readyAfterDispute, false, 'disputeAndMidRestart.readyAfterDispute');
  assertExact(dm.disputedCount, 1, 'disputeAndMidRestart.disputedCount');
  assertExact(dm.firstDigestStatus, 'DISPUTED', 'disputeAndMidRestart.firstDigestStatus');
  assertBoundedInt(dm.tightReadBytes, 512, 'disputeAndMidRestart.tightReadBytes');
  assertExact(dm.tightReadTruncated, true, 'disputeAndMidRestart.tightReadTruncated');
  assertPositiveInt(dm.midRestartNoteCount, 'disputeAndMidRestart.midRestartNoteCount');
  assertPositiveInt(dm.midRestartHeadSeq, 'disputeAndMidRestart.midRestartHeadSeq');
  assertExact(dm.midRestartDigestExactMatch, true, 'disputeAndMidRestart.midRestartDigestExactMatch');

  // 7. docRevisionCoverage
  const dc = s.docRevisionCoverage;
  if (!isPlainObject(dc)) fail('steps.docRevisionCoverage must be an object');
  if (typeof dc.optionalDocId !== 'string' || !/^doc_[0-9a-f]{16}$/.test(dc.optionalDocId)) {
    fail(`docRevisionCoverage.optionalDocId invalid: ${JSON.stringify(dc.optionalDocId)}`);
  }
  if (typeof dc.requiredDocId !== 'string' || !/^doc_[0-9a-f]{16}$/.test(dc.requiredDocId)) {
    fail(`docRevisionCoverage.requiredDocId invalid: ${JSON.stringify(dc.requiredDocId)}`);
  }
  if (dc.optionalDocId === dc.requiredDocId) {
    fail('docRevisionCoverage.optionalDocId and requiredDocId must differ');
  }
  assertExact(dc.unknownSectionRefusal, 'COVERAGE_UNKNOWN_SECTION', 'docRevisionCoverage.unknownSectionRefusal');
  assertExact(dc.staleCasRefusal, 'COVERAGE_REVISION_CONFLICT', 'docRevisionCoverage.staleCasRefusal');
  assertExact(dc.rawV1Persisted, false, 'docRevisionCoverage.rawV1Persisted');
  assertExact(dc.rawV2Persisted, false, 'docRevisionCoverage.rawV2Persisted');
  assertExact(
    dc.selfReportedReadRemainedUnverified,
    true,
    'docRevisionCoverage.selfReportedReadRemainedUnverified',
  );
  assertExact(dc.rev1VerifiedWithExtract, true, 'docRevisionCoverage.rev1VerifiedWithExtract');
  assertExact(
    dc.rev2InvalidatedReadAndEvidence,
    true,
    'docRevisionCoverage.rev2InvalidatedReadAndEvidence',
  );
  assertBoundedInt(dc.tightCoverageBytes, 512, 'docRevisionCoverage.tightCoverageBytes');

  // 8. protectedSignals
  const ps = s.protectedSignals;
  if (!isPlainObject(ps)) fail('steps.protectedSignals must be an object');
  assertExactKeys(ps.protectedExpiryRefusals, EXPECTED_PROTECTED_SIGNALS, 'protectedSignals.protectedExpiryRefusals');
  for (const label of EXPECTED_PROTECTED_SIGNALS) {
    assertExact(
      ps.protectedExpiryRefusals[label],
      'SIGNAL_TRANSITION_INVALID',
      `protectedSignals.protectedExpiryRefusals[${label}]`,
    );
  }
  assertExact(
    ps.acknowledgedProtectedStillBlocked,
    true,
    'protectedSignals.acknowledgedProtectedStillBlocked',
  );
  assertExact(ps.noSilentExpiryOnRead, true, 'protectedSignals.noSilentExpiryOnRead');
  assertExact(
    ps.nonProtectedStaleExpiredWithReason,
    true,
    'protectedSignals.nonProtectedStaleExpiredWithReason',
  );
  assertExact(
    ps.closingContradictionLeftDisputeActive,
    true,
    'protectedSignals.closingContradictionLeftDisputeActive',
  );

  // 9. iterationControlAndCarryForward
  const ic = s.iterationControlAndCarryForward;
  if (!isPlainObject(ic)) fail('steps.iterationControlAndCarryForward must be an object');
  assertExact(ic.iter1Id, 'iter-0001', 'iterationControlAndCarryForward.iter1Id');
  assertExact(ic.iter2Id, 'iter-0002', 'iterationControlAndCarryForward.iter2Id');
  assertExact(ic.assignedAgent, 'worker-alpha', 'iterationControlAndCarryForward.assignedAgent');
  assertExact(
    ic.duplicateSameAgentCode,
    'ITERATION_DUPLICATE_ASSIGNMENT',
    'iterationControlAndCarryForward.duplicateSameAgentCode',
  );
  assertExact(
    ic.duplicateOtherAgentCode,
    'ITERATION_DUPLICATE_ASSIGNMENT',
    'iterationControlAndCarryForward.duplicateOtherAgentCode',
  );
  assertExact(ic.interruptedDetected, true, 'iterationControlAndCarryForward.interruptedDetected');
  assertExact(ic.priorSnapshotMatched, true, 'iterationControlAndCarryForward.priorSnapshotMatched');
  assertExact(ic.questionCarriedForward, true, 'iterationControlAndCarryForward.questionCarriedForward');
  assertExact(
    ic.criticalSignalCarriedForward,
    true,
    'iterationControlAndCarryForward.criticalSignalCarriedForward',
  );
  assertExact(
    ic.blockedSynthesisStatus,
    'NOT_READY',
    'iterationControlAndCarryForward.blockedSynthesisStatus',
  );
  assertExact(
    ic.blockedSynthesisVerifiedFindings,
    0,
    'iterationControlAndCarryForward.blockedSynthesisVerifiedFindings',
  );

  // 10. convergenceAndSynthesisReady
  const cs = s.convergenceAndSynthesisReady;
  if (!isPlainObject(cs)) fail('steps.convergenceAndSynthesisReady must be an object');
  if (!Array.isArray(cs.simultaneousBlockers)) {
    fail('convergenceAndSynthesisReady.simultaneousBlockers must be an array');
  }
  for (const code of EXPECTED_SIMULTANEOUS_BLOCKERS) {
    if (!cs.simultaneousBlockers.includes(code)) {
      fail(`convergenceAndSynthesisReady.simultaneousBlockers missing required blocker ${code}`);
    }
  }
  assertExact(cs.firstBlockerSeverity, 'CRITICAL', 'convergenceAndSynthesisReady.firstBlockerSeverity');
  assertBoundedInt(cs.tightConvergenceBytes, 512, 'convergenceAndSynthesisReady.tightConvergenceBytes');
  assertExact(
    cs.authorResolveRefusal,
    'RESEARCH_NOT_INDEPENDENT',
    'convergenceAndSynthesisReady.authorResolveRefusal',
  );
  assertExact(
    cs.disputerResolveRefusal,
    'RESEARCH_NOT_INDEPENDENT',
    'convergenceAndSynthesisReady.disputerResolveRefusal',
  );
  assertExact(
    cs.questionClosedStopReason,
    'CONVERGED',
    'convergenceAndSynthesisReady.questionClosedStopReason',
  );
  assertExact(
    cs.stoppedReopenRefusal,
    'ITERATION_STOPPED',
    'convergenceAndSynthesisReady.stoppedReopenRefusal',
  );
  assertExact(
    cs.allFourSurfacesConverged,
    true,
    'convergenceAndSynthesisReady.allFourSurfacesConverged',
  );
  assertExact(cs.finalBlockerCount, 0, 'convergenceAndSynthesisReady.finalBlockerCount');
  assertExact(cs.resolvedDisputes, 1, 'convergenceAndSynthesisReady.resolvedDisputes');
  assertExact(cs.readySynthesisStatus, 'READY', 'convergenceAndSynthesisReady.readySynthesisStatus');
  assertExact(
    cs.readySynthesisVerifiedFindings,
    1,
    'convergenceAndSynthesisReady.readySynthesisVerifiedFindings',
  );
  assertPositiveInt(
    cs.readySynthesisVerifiedCitations,
    'convergenceAndSynthesisReady.readySynthesisVerifiedCitations',
  );
  if (cs.readySynthesisVerifiedCitations < 2) {
    fail(
      `convergenceAndSynthesisReady.readySynthesisVerifiedCitations must be >= 2, got ${cs.readySynthesisVerifiedCitations}`,
    );
  }
  assertNonNegInt(cs.budgetUsed, 'convergenceAndSynthesisReady.budgetUsed');
  assertNonNegInt(cs.budgetRemaining, 'convergenceAndSynthesisReady.budgetRemaining');

  // 11. finalRestartPersistence
  const fr = s.finalRestartPersistence;
  if (!isPlainObject(fr)) fail('steps.finalRestartPersistence must be an object');
  assertPositiveInt(fr.noteCount, 'finalRestartPersistence.noteCount');
  assertPositiveInt(fr.headSeq, 'finalRestartPersistence.headSeq');
  assertPositiveInt(fr.pagedSeqsCount, 'finalRestartPersistence.pagedSeqsCount');
  if (fr.noteCount < dm.midRestartNoteCount) {
    fail(
      `finalRestartPersistence.noteCount (${fr.noteCount}) regressed below midRestartNoteCount (${dm.midRestartNoteCount})`,
    );
  }
  if (fr.headSeq < dm.midRestartHeadSeq) {
    fail(
      `finalRestartPersistence.headSeq (${fr.headSeq}) regressed below midRestartHeadSeq (${dm.midRestartHeadSeq})`,
    );
  }
  if (fr.pagedSeqsCount !== fr.noteCount) {
    fail(
      `finalRestartPersistence.pagedSeqsCount (${fr.pagedSeqsCount}) does not match noteCount (${fr.noteCount})`,
    );
  }
  assertExact(fr.converged, true, 'finalRestartPersistence.converged');
  assertExact(fr.ready, true, 'finalRestartPersistence.ready');
  assertExact(fr.iterationRunState, 'STOPPED', 'finalRestartPersistence.iterationRunState');
  assertExact(fr.iterationStopReason, 'CONVERGED', 'finalRestartPersistence.iterationStopReason');
  assertExact(fr.synthesisStatus, 'READY', 'finalRestartPersistence.synthesisStatus');
  assertExact(fr.docRevision, 2, 'finalRestartPersistence.docRevision');
  assertExact(fr.docEvidenceVerified, true, 'finalRestartPersistence.docEvidenceVerified');
  assertExact(fr.signalsResolved, 3, 'finalRestartPersistence.signalsResolved');
  assertExact(fr.signalsExpired, 1, 'finalRestartPersistence.signalsExpired');
  assertExact(fr.disputeAuditResolved, 1, 'finalRestartPersistence.disputeAuditResolved');

  // 12. visualizeExports
  const ve = s.visualizeExports;
  if (!isPlainObject(ve)) fail('steps.visualizeExports must be an object');
  assertStringArrayEqual(ve.formats, EXPECTED_VIZ_FORMATS, 'visualizeExports.formats');
  assertExact(ve.runsPerFormat, 3, 'visualizeExports.runsPerFormat');
  assertExact(ve.allDeterministic, true, 'visualizeExports.allDeterministic');
  assertExact(ve.readOnlyDiskUnchanged, true, 'visualizeExports.readOnlyDiskUnchanged');
  assertExact(ve.budgetBytes, 32768, 'visualizeExports.budgetBytes');
  assertExact(ve.rawDocBodiesAbsent, true, 'visualizeExports.rawDocBodiesAbsent');
  assertExactKeys(ve.bytesByFormat, EXPECTED_VIZ_FORMATS, 'visualizeExports.bytesByFormat');
  for (const fmt of EXPECTED_VIZ_FORMATS) {
    assertBoundedInt(ve.bytesByFormat[fmt], 32768, `visualizeExports.bytesByFormat.${fmt}`);
  }

  // 13. memoryRestartIsolationForget
  const mem = s.memoryRestartIsolationForget;
  if (!isPlainObject(mem)) fail('steps.memoryRestartIsolationForget must be an object');
  assertExact(mem.tempHomeOnly, true, 'memoryRestartIsolationForget.tempHomeOnly');
  assertExact(mem.verification, 'unverified_memory', 'memoryRestartIsolationForget.verification');
  assertExact(mem.persistedAcrossRestart, true, 'memoryRestartIsolationForget.persistedAcrossRestart');
  assertExact(
    mem.projectMismatchCode,
    'MEMORY_PROJECT_MISMATCH',
    'memoryRestartIsolationForget.projectMismatchCode',
  );
  assertExact(mem.otherProjectItems, 0, 'memoryRestartIsolationForget.otherProjectItems');
  assertExact(mem.forgetState, 'forgotten', 'memoryRestartIsolationForget.forgetState');
  assertExact(mem.getAfterForgetCode, 'MEMORY_NOT_FOUND', 'memoryRestartIsolationForget.getAfterForgetCode');
  assertExact(mem.searchAfterForgetItems, 0, 'memoryRestartIsolationForget.searchAfterForgetItems');
  assertExact(mem.sentinelLeakedInHistory, false, 'memoryRestartIsolationForget.sentinelLeakedInHistory');
}

function canonicalize(value) {
  if (Array.isArray(value)) {
    return value.map(canonicalize);
  }
  if (isPlainObject(value)) {
    const out = {};
    for (const key of Object.keys(value).sort()) {
      out[key] = canonicalize(value[key]);
    }
    return out;
  }
  return value;
}

export function normalizeDemoSummary(summary) {
  const clone = structuredClone(summary);
  delete clone.elapsedMs;
  return canonicalize(clone);
}

function canonicalJson(value) {
  return JSON.stringify(canonicalize(value));
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function parseProcStat(statText) {
  const rparen = statText.lastIndexOf(')');
  if (rparen === -1) return null;
  const after = statText.slice(rparen + 2).trim().split(/\s+/);
  // after[0] = state, after[1] = ppid, after[2] = pgrp
  if (after.length < 3) return null;
  const state = after[0];
  const pgrp = Number(after[2]);
  if (!Number.isInteger(pgrp)) return null;
  return { state, pgrp };
}

function findLeakedProcesses(pgid, runTmpDir) {
  const leaked = [];
  if (!fs.existsSync('/proc')) return leaked;
  let entries;
  try {
    entries = fs.readdirSync('/proc');
  } catch {
    return leaked;
  }
  for (const entry of entries) {
    if (!/^\d+$/.test(entry)) continue;
    const pid = Number(entry);
    if (pid === process.pid) continue;
    let statText;
    try {
      statText = fs.readFileSync(`/proc/${entry}/stat`, 'utf8');
    } catch {
      continue;
    }
    const stat = parseProcStat(statText);
    if (!stat) continue;

    let matchReason = null;
    if (Number.isInteger(pgid) && pgid > 0 && stat.pgrp === pgid) {
      matchReason = `pgrp=${pgid},state=${stat.state}`;
    } else if (runTmpDir) {
      try {
        const envBuf = fs.readFileSync(`/proc/${entry}/environ`, 'utf8');
        if (envBuf.split('\0').some((kv) => kv.includes(runTmpDir))) {
          matchReason = `tmpRef,state=${stat.state}`;
        }
      } catch {
        // EACCES/ENOENT/ESRCH for unreadable or exited processes
      }
    }
    if (matchReason) {
      leaked.push({ pid, state: stat.state, pgrp: stat.pgrp, reason: matchReason });
    }
  }
  return leaked;
}

function signalProcessGroupAndPids(pgid, extraPids, sig) {
  if (Number.isInteger(pgid) && pgid > 0) {
    try {
      process.kill(-pgid, sig);
    } catch {
      // ESRCH: already gone
    }
  }
  for (const pid of extraPids) {
    try {
      process.kill(pid, sig);
    } catch {
      // ESRCH: already gone
    }
  }
}

async function forceCleanupProcesses(pgid, runTmpDir) {
  let leaked = findLeakedProcesses(pgid, runTmpDir);
  if (leaked.length === 0) return;
  signalProcessGroupAndPids(
    pgid,
    leaked.map((p) => p.pid),
    'SIGTERM',
  );
  const deadline = Date.now() + 800;
  while (Date.now() < deadline) {
    leaked = findLeakedProcesses(pgid, runTmpDir);
    if (leaked.every((p) => p.state === 'Z')) break;
    await sleep(50);
  }
  leaked = findLeakedProcesses(pgid, runTmpDir);
  if (leaked.some((p) => p.state !== 'Z')) {
    signalProcessGroupAndPids(
      pgid,
      leaked.map((p) => p.pid),
      'SIGKILL',
    );
    const killDeadline = Date.now() + 800;
    while (Date.now() < killDeadline) {
      leaked = findLeakedProcesses(pgid, runTmpDir);
      if (leaked.every((p) => p.state === 'Z')) break;
      await sleep(50);
    }
  }
}

async function waitForProcessCleanup(pgid, runTmpDir, settleMs) {
  const deadline = Date.now() + settleMs;
  let leaked = findLeakedProcesses(pgid, runTmpDir);
  while (leaked.length > 0 && Date.now() < deadline) {
    await sleep(50);
    leaked = findLeakedProcesses(pgid, runTmpDir);
  }
  return leaked;
}

function runSingleDemo({ demoScript, binaryPath, runIndex, timeoutMs }) {
  const runTmpDir = fs.mkdtempSync(path.join(os.tmpdir(), `nexus-irys-demo-ci-r${runIndex}-`));
  fs.chmodSync(runTmpDir, 0o700);

  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [demoScript, binaryPath, '--json'], {
      cwd: REPO_ROOT,
      env: {
        ...process.env,
        TMPDIR: runTmpDir,
      },
      detached: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const pgid = child.pid;
    let stdoutBytes = 0;
    let stderrBytes = 0;
    const stdoutChunks = [];
    const stderrChunks = [];
    let timedOut = false;
    let outputOverflow = false;
    let settled = false;

    const timer = setTimeout(async () => {
      if (settled) return;
      timedOut = true;
      await forceCleanupProcesses(pgid, runTmpDir);
    }, timeoutMs);

    child.stdout.on('data', (chunk) => {
      stdoutBytes += chunk.length;
      if (stdoutBytes > MAX_OUTPUT_BYTES) {
        outputOverflow = true;
        forceCleanupProcesses(pgid, runTmpDir).catch(() => {});
        return;
      }
      stdoutChunks.push(chunk);
    });
    child.stderr.on('data', (chunk) => {
      stderrBytes += chunk.length;
      if (stderrBytes > MAX_OUTPUT_BYTES) {
        outputOverflow = true;
        forceCleanupProcesses(pgid, runTmpDir).catch(() => {});
        return;
      }
      stderrChunks.push(chunk);
    });

    child.once('error', async (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      await forceCleanupProcesses(pgid, runTmpDir);
      fs.rmSync(runTmpDir, { recursive: true, force: true });
      reject(new Error(`run ${runIndex}: failed to spawn demo subprocess: ${err.message}`));
    });

    child.once('close', async (code, signal) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);

      const stdout = Buffer.concat(stdoutChunks).toString('utf8');
      const stderr = Buffer.concat(stderrChunks).toString('utf8').trim().slice(0, 1200);
      let leakedProcs = [];
      let leakedTemp = [];

      try {
        if (timedOut || outputOverflow || code !== 0 || signal !== null) {
          await forceCleanupProcesses(pgid, runTmpDir);
        } else {
          leakedProcs = await waitForProcessCleanup(pgid, runTmpDir, CLEANUP_SETTLE_MS);
          if (leakedProcs.length > 0) {
            await forceCleanupProcesses(pgid, runTmpDir);
          }
        }
        if (fs.existsSync(runTmpDir)) {
          leakedTemp = fs.readdirSync(runTmpDir).sort();
        }
      } finally {
        fs.rmSync(runTmpDir, { recursive: true, force: true });
      }

      if (timedOut) {
        reject(new Error(`run ${runIndex}: demo subprocess timeout after ${timeoutMs}ms`));
        return;
      }
      if (outputOverflow) {
        reject(new Error(`run ${runIndex}: demo subprocess output exceeded ${MAX_OUTPUT_BYTES} bytes`));
        return;
      }
      if (signal !== null) {
        reject(
          new Error(`run ${runIndex}: demo subprocess terminated by signal ${signal}${stderr ? `: ${stderr}` : ''}`),
        );
        return;
      }
      if (code !== 0) {
        reject(
          new Error(`run ${runIndex}: demo subprocess exited with code ${code}${stderr ? `: ${stderr}` : ''}`),
        );
        return;
      }
      if (leakedProcs.length > 0) {
        reject(
          new Error(
            `run ${runIndex}: cleanup failed; leaked subprocess(es): ${JSON.stringify(leakedProcs)}`,
          ),
        );
        return;
      }
      if (leakedTemp.length > 0) {
        reject(
          new Error(
            `run ${runIndex}: cleanup failed; leaked temp state in TMPDIR: ${JSON.stringify(leakedTemp)}`,
          ),
        );
        return;
      }
      resolve({ stdout, stderr });
    });
  });
}

function diffPaths(a, b, prefix = '') {
  if (a === b) return [];
  if (Array.isArray(a) && Array.isArray(b)) {
    const diffs = [];
    const maxLen = Math.max(a.length, b.length);
    if (a.length !== b.length) diffs.push(`${prefix}.length (${a.length} != ${b.length})`);
    for (let i = 0; i < maxLen; i += 1) {
      if (i >= a.length || i >= b.length) break;
      diffs.push(...diffPaths(a[i], b[i], `${prefix}[${i}]`));
      if (diffs.length >= 10) break;
    }
    return diffs;
  }
  if (isPlainObject(a) && isPlainObject(b)) {
    const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
    const diffs = [];
    for (const k of keys) {
      const next = prefix ? `${prefix}.${k}` : k;
      if (!Object.hasOwn(a, k) || !Object.hasOwn(b, k)) {
        diffs.push(`${next} (presence mismatch)`);
      } else {
        diffs.push(...diffPaths(a[k], b[k], next));
      }
      if (diffs.length >= 10) break;
    }
    return diffs;
  }
  return [`${prefix} (${JSON.stringify(a)} != ${JSON.stringify(b)})`];
}

export async function runDemoCi({
  demoScript = DEFAULT_DEMO_SCRIPT,
  binaryPath = DEFAULT_BIN,
  runs = REQUIRED_RUNS,
  timeoutMs = DEFAULT_TIMEOUT_MS,
} = {}) {
  if (!Number.isInteger(runs) || runs < 1) {
    fail(`runs must be a positive integer, got ${JSON.stringify(runs)}`);
  }
  if (!Number.isInteger(timeoutMs) || timeoutMs < 50) {
    fail(`timeoutMs must be an integer >= 50, got ${JSON.stringify(timeoutMs)}`);
  }
  const resolvedDemo = path.resolve(demoScript);
  const resolvedBin = path.resolve(binaryPath);

  if (!fs.existsSync(resolvedDemo)) {
    fail(`demo script not found (ENOENT): ${resolvedDemo}`);
  }
  if (!fs.existsSync(resolvedBin)) {
    fail(`nexus binary not found (ENOENT): ${resolvedBin}`);
  }
  fs.accessSync(resolvedBin, fs.constants.X_OK);

  const startMs = Date.now();
  const summaries = [];
  const normalized = [];
  const normalizedJson = [];

  for (let i = 1; i <= runs; i += 1) {
    const { stdout } = await runSingleDemo({
      demoScript: resolvedDemo,
      binaryPath: resolvedBin,
      runIndex: i,
      timeoutMs,
    });
    const parsed = parseDemoOutput(stdout);
    try {
      validateDemoSummary(parsed);
    } catch (err) {
      fail(`run ${i}: validation failed: ${err.message}`);
    }
    summaries.push(parsed);
    const norm = normalizeDemoSummary(parsed);
    normalized.push(norm);
    normalizedJson.push(canonicalJson(norm));
  }

  for (let i = 1; i < runs; i += 1) {
    if (normalizedJson[i] !== normalizedJson[0]) {
      const diffs = diffPaths(normalized[0], normalized[i]).slice(0, 10);
      fail(
        `nondeterministic demo output: run ${i + 1} mismatch vs run 1: ${diffs.join('; ')}`,
      );
    }
  }

  const normalizedDigestSha256 = crypto
    .createHash('sha256')
    .update(normalizedJson[0], 'utf8')
    .digest('hex');

  return {
    ok: true,
    runsCompleted: runs,
    requiredRuns: runs,
    reproducible: true,
    cleanupVerified: true,
    stepsTotal: summaries[0].stepsTotal,
    binaryPath: summaries[0].binaryPath,
    nodeVersion: summaries[0].nodeVersion,
    notes: summaries[0].steps.finalRestartPersistence.noteCount,
    headSeq: summaries[0].steps.finalRestartPersistence.headSeq,
    perRunElapsedMs: summaries.map((s) => s.elapsedMs),
    elapsedMsTotal: Date.now() - startMs,
    normalizedDigestSha256,
  };
}

function isMainModule() {
  if (!process.argv[1]) return false;
  try {
    return path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
  } catch {
    return false;
  }
}

if (isMainModule()) {
  const args = process.argv.slice(2);
  if (args.length > 1 || args.some((a) => a.startsWith('-'))) {
    process.stderr.write('FAIL: usage: node scripts/irys-demo-ci.mjs [path-to-nexus-binary]\n');
    process.exit(1);
  }
  const binaryPath = args[0] ? path.resolve(args[0]) : DEFAULT_BIN;
  runDemoCi({
    demoScript: DEFAULT_DEMO_SCRIPT,
    binaryPath,
    runs: REQUIRED_RUNS,
    timeoutMs: DEFAULT_TIMEOUT_MS,
  })
    .then((report) => {
      process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    })
    .catch((err) => {
      process.stderr.write(`FAIL: ${err?.message || err}\n`);
      process.exit(1);
    });
}
