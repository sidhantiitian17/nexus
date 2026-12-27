# Multi-agent research gate (RESEARCH-01)

SWARM-01 stopped duplicate work. RESEARCH-01 answers the next question:
when is the shared evidence trustworthy enough for the frontier model to
synthesize — without the frontier model reading the whole board?

Workers post `FACT` notes (citation + extract hash, enforced by the
ledger). A fact is then judged by other agents:

```
nexus ledger corroborate --agent <id> --target <fact-seq> \
    --citation <url> --hash <sha256> [--text <t>]
nexus ledger dispute --agent <id> --target <fact-seq> --text <reason> \
    [--citation <url> --hash <sha256>]
nexus ledger digest [--budget-bytes <n>]     # default 4096
```

Active duplicate signals escalate via authenticated updates. For closure, cite the exact URL and hash from a linked FACT or its independent corroboration and include the FACT sequences and a rationale. Reviewers must assess semantic relevance. [Signal contract](SIGNALS.md)

## Independence is enforced, not requested

Corroboration is refused when:

- the corroborator is the fact's author (`RESEARCH_SELF_CORROBORATION`),
- the corroborating citation is on the same registrable host as the
  fact's citation — subdomains included (`RESEARCH_NOT_INDEPENDENT`),
  so a mirror/echo of the same source is not a second source,
- evidence is missing (`LEDGER_FACT_UNVERIFIED` — citation + 64-hex
  extract hash, same bar as FACT),
- the same agent already corroborated that fact (`RESEARCH_DUPLICATE` —
  one agent, one vote),
- the target is not a FACT (`RESEARCH_TARGET_INVALID`).

Dispute requires a non-empty reason; counter-evidence is optional but
must be a citation+hash pair. The author disputing their own fact is a
retraction and counts. Scope is inherited from the target fact; the
caller cannot mis-scope a judgement.

Registrable host is a heuristic (last two labels, three under common
second-level suffixes like `co.uk`; IPs/localhost as-is), not the full
public-suffix list. It errs toward treating one site's subdomains as
one source — the safe direction.

## Frontier digest + ready gate

`digest` returns counts plus fact items ordered **disputed first, then
unconfirmed, then corroborated**, admitted only while the serialized
JSON stays within `--budget-bytes`. Truncation therefore drops settled
facts, never problems; `omitted`/`truncated` say exactly what was left
out. A budget too small for one item returns counts only — it never
overflows silently.

`ready` is true only when: at least one fact exists, zero disputed,
zero unconfirmed, and zero claims still open (a worker still out means
evidence may still arrive). The frontier model reads the digest
(~4 KiB) instead of the full delta and synthesizes only when `ready`;
otherwise the digest names what is missing.

## Historical RESEARCH-01 note

The earlier RESEARCH-01 summary referenced `reports/baseline-logs/research-01-bench.json`
and `reports/baseline-logs/research-01-proof.txt`. Those files are not present
in this working copy and were not re-measured during this verification pass, so
payload percentages and latency numbers from that run are omitted here.
Comparing an unbounded full delta against a truncated, priority-ordered digest
also compares different semantics rather than identical payloads.

## MCP Face (`--mcp --research`)

The swarm research ledger is exposed over stdio MCP strictly behind an
explicit launch opt-in (`--mcp --research`). Default `--mcp` hides all **23**
`nexus_research_*` tools and refuses calls to them with `UNSUPPORTED_OP`.

- **Read-only opt-in (`9` read tools)**: `--mcp --research` lists
  `nexus_research_read`, `nexus_research_digest`, `nexus_research_status`,
  `nexus_research_signal_list`, `nexus_research_dispute_audit`,
  `nexus_research_coverage`, `nexus_research_convergence`,
  `nexus_research_synthesis`, and `nexus_research_iteration_status`. Calling
  any write tool returns `RESEARCH_AGENT_REQUIRED`.
- **Read-write opt-in (`23` total: `9` read, `14` write)**:
  `--mcp --research --research-agent <id>` validates `<id>` with
  `ledger::valid_agent_id` at launch and additionally lists
  `nexus_research_claim`, `nexus_research_release`, `nexus_research_note`,
  `nexus_research_fact`, `nexus_research_corroborate`,
  `nexus_research_dispute`, `nexus_research_signal_create`,
  `nexus_research_signal_update`, `nexus_research_resolve_dispute`,
  `nexus_research_doc_add`, `nexus_research_doc_mark_read`,
  `nexus_research_iteration_step`, `nexus_research_iteration_assign`, and
  `nexus_research_iteration_cancel`.
- **Related components & local docs**:
  - Document coverage: [DOCUMENT_COVERAGE.md](irys/DOCUMENT_COVERAGE.md)
  - Structured signals & explicit dispute resolution: [SIGNALS.md](SIGNALS.md)
  - Hard convergence gate: [CONVERGENCE.md](CONVERGENCE.md)
  - Read-only deterministic synthesis: [SYNTHESIS.md](SYNTHESIS.md)
  - Explicit iterative research control: [ITERATIONS.md](ITERATIONS.md)
  - Read-only CLI visualization (`nexus ledger visualize`):
    [VISUALIZATION.md](VISUALIZATION.md)
  - Project-scoped CLI memory (`nexus memory`, separate from research ledger):
    [memory.md](irys/memory.md) and
    [MEMORY_INTEGRATION.md](irys/MEMORY_INTEGRATION.md)
  - Combined offline synthetic demo: [DEMO.md](irys/DEMO.md) and
    [scripts/irys-demo.mjs](../scripts/irys-demo.mjs)
- **Identity & strict schemas**: Every tool enforces
  `additionalProperties: false`. Write tools inject the launcher-fixed agent
  identity and reject spoofed `agent` arguments with JSON-RPC `-32602`. No
  research tool exposes `path`, `ledgerPath`, `grant`, `bundle`, `op`, or
  `id`.
- **Shared logic & locks**: Both `nexus ledger` (`run_ledger_mode`) and MCP
  call the same helpers in `native/src/research_mcp.rs`, reusing
  `ledger::with_locked_ledger` (exclusive `flock` + HMAC chain),
  `ledger::scope_key`, `ledger::evidence_bound`, and `research::digest`.
  `nexus_research_note` accepts only `FAIL|OBSERVED|RESULT`; `FACT` goes
  through `nexus_research_fact`.
- **Bounded reads & cursor safety**: `nexus_research_read` enforces
  `limit` (`1..=200`, default `50`) and `budgetBytes` (`256..=262144`,
  default `16384`), returning `returned`, `omitted`, `truncated`, and
  `lastSeq` of the last returned note (or `since.min(headSeq)` when empty) so
  paging never skips truncated notes. `nexus_research_digest` and
  `nexus_research_status` enforce `budgetBytes` (`256..=65536`, default
  `4096`) and bound `activeClaims`.
- **Human-only approvals preserved**: `consent_approve` (`CONSENT_HUMAN_ONLY`)
  and `trade_approve` (`TRADE_HUMAN_ONLY`) remain refused even with research
  opt-in.

### CLI vs Stdio MCP Feature Improvements

Compared with the `nexus ledger` CLI subcommands, `--mcp --research` adds
protocol-level bounding, identity pinning, and a status view on the same
locked ledger:

- **Launcher-pinned writer identity**: CLI write commands accept a
  caller-supplied `--agent <id>`. Over MCP, default `--mcp` hides all 23
  `nexus_research_*` tools (`UNSUPPORTED_OP`); `--research` exposes only the 9
  read tools (`RESEARCH_AGENT_REQUIRED` on writes); `--research-agent <id>`
  pins the writer at launch and rejects spoofed `agent` arguments with
  JSON-RPC `-32602`.
- **Bounded read paging (`nexus_research_read`)**: `nexus ledger delta`,
  `list`, and `search` return all matching notes with no item or byte cap.
  `nexus_research_read` enforces `limit` (`1..=200`, default `50`) and
  `budgetBytes` (`256..=262144`, default `16384`), returning `returned`,
  `omitted`, `truncated`, `lastSeq` (for non-skipping pagination), and bounded
  `activeClaims` (`claimsOmitted`, `claimsTruncated`, max `32`).
- **Status summary (`nexus_research_status`)**: There is no `nexus ledger
  status` CLI subcommand. The MCP tool returns readiness counts, `noteCount`,
  `headSeq`, bounded `activeClaims`, `readOnly`, and `researchAgent` within
  `budgetBytes` (`256..=65536`, default `4096`).
- **Digest parity & shared locking**: `nexus_research_digest` enforces
  `budgetBytes` (`256..=65536`, default `4096`) and matches `nexus ledger
  digest` via shared `research::digest` and `ledger::with_locked_ledger`
  (exclusive `flock` + HMAC chain).
- **Persistent stdio transport**: MCP keeps one process open across tool calls
  rather than invoking a new CLI process per command. This document makes no
  payload-percentage or speedup claim between CLI and MCP: comparing an
  unbounded `nexus ledger delta` outer JSONL envelope (cold spawn) against the
  inner `result` of `limit: 5` read, status counts, or an empty-facts digest
  over persistent stdio mixes different semantics, envelopes, and process
  lifecycles. Raw single-run observations remain in
  `reports/baseline-logs/research-mcp-release-bench.json` for reference only.

Verified enforcement checks (from [research_mcp.rs](../native/tests/research_mcp.rs)
and [scripts/irys-demo.mjs](../scripts/irys-demo.mjs)):

- Default `--mcp`: `0` research tools listed; calls fail with
  `UNSUPPORTED_OP`.
- Read-only `--mcp --research`: `9` read tools listed; write calls fail with
  `RESEARCH_AGENT_REQUIRED`.
- Read-write `--mcp --research --research-agent <id>`: `23` research tools
  listed (`9` read, `14` write); spoofed `agent` argument fails with JSON-RPC
  `-32602`.
- Human-only approvals stay refused: `consent_approve` (`CONSENT_HUMAN_ONLY`)
  and `trade_approve` (`TRADE_HUMAN_ONLY`).

### Combined Integration Verification (2026-12-27)

Run with locked offline debug build (`umask 022 CARGO_BUILD_JOBS=1`, `1m 15s`,
exit `0`), Node `v24.22.3`, and host sandboxed Chrome `156.0.8078.47`:

- **Integration suites (`9` suites × `3` consecutive runs, `58` tests/run, `174/174` passed)**:
  `convergence_mcp` `6/6`, `coverage_mcp` `5/5`, `iterations_mcp` `10/10`,
  `memory_cli` `9/9`, `memory_research_integration` `2/2`, `research_mcp` `8/8`,
  `signals_mcp` `9/9`, `synthesis_mcp` `6/6`, `visualize_cli` `3/3` (every run).
- **Combined demo ([scripts/irys-demo.mjs](../scripts/irys-demo.mjs), `3` consecutive host runs)**:
  `13/13` passed on runs 1–3 (`2262 ms`, `2443 ms`, `2729 ms`), including
  `nexus ledger visualize --format json|markdown|mermaid|html` (`3x`
  byte-for-byte deterministic, zero disk writes: `json` `6485 B`, `markdown`
  `1973 B`, `mermaid` `2425 B`, `html` `5882 B`). See [DEMO.md](irys/DEMO.md).

### Verification Results & Environment Limits (2026-12-26)

Run with nvm Node `v24.22.3`, `npm ci --offline` (`0` vulnerabilities), and
`NEXUS_CHROME_PATH=/opt/.devin/chrome/chrome/linux-156.0.8078.47/chrome-linux64/chrome`
(Chrome sandbox kept enabled; no gate or test weakened):

- **`scripts/gate.sh`** (`reports/baseline-logs/research-mcp-gate-full.log`):
  - `chrome check`: pass (`Google Chrome for Testing 156.0.8078.47`).
  - `rust fmt`: pass.
  - `rust clippy --all-targets --locked -- -D warnings`: pass.
  - `rust tests` (`lib`): `128 passed; 0 failed; 0 ignored`.
  - `rust tests` (`bin nexus`, under ambient `umask 0000`): `1277 passed;
    83 failed; 8 ignored` — gate stopped here. All 83 failures are
    environment-bound:
    - `44` `in_chrome` tests failed with `CDP_EOF` because the outer container
      sandbox rejects user-namespace creation
      (`sandbox/linux/services/credentials.cc:131: Function not implemented`).
    - `39` tests failed with `HUMAN_KEY_NOT_TRUSTED` due to the shell's
      ambient `umask 0000` creating temp directories world-writable. Rerunning
      `human_approval::tests`, `consent_hold::tests::{a_run_ends,approved_run}`,
      and `strategy::tests` with `umask 0022` passed `66/67`
      (`reports/baseline-logs/research-mcp-umask022-check.log`); the single
      remaining failure (`a_program_in_a_shared_directory_is_not_trusted`)
      expects `/usr/bin/env` to be owned by uid `0`, whereas inside the
      sandbox it appears owned by uid `65534` (`nobody`).
- **Rust doc-tests & integration suites** (`umask 0022`,
  `reports/baseline-logs/research-mcp-doc-and-mcp-tests.log`,
  `reports/baseline-logs/research-mcp-other-integration-tests.log`):
  - doc-tests: `0 passed; 0 failed; 0 ignored`.
  - `research_mcp`: `8/8` passed.
  - `trade_run_mcp`: `1/1` passed.
  - `bridge_adversarial`: `14/14` passed.
  - `human_approval_pty`: `4/4` passed.
  - `schedule_replay`: `1/1` passed.
  - `warm_parallel_e2e`: `1/1` passed.
- **Node suites & replay controls** (run separately because `gate.sh` stopped
  at `rust tests`):
  - `npm run test:unit` (with `NEXUS_CHROME_PATH`): `57/57` passed
    (`reports/baseline-logs/research-mcp-node-unit-chrome.log`).
  - `npm run test:e2e` (with `NEXUS_CHROME_PATH`): `0/2` passed, `2` failed
    with `BROWSER_LAUNCH_FAILED` (`chromiumSandbox: true`, outer sandbox
    `ENOSYS`) (`reports/baseline-logs/research-mcp-node-e2e-chrome.log`).
  - `env -u NEXUS_CHROME_PATH npm run test:worker`: `30/30` passed
    (`reports/baseline-logs/research-mcp-node-worker-unset.log`).
  - `node scripts/gate-replay-verify.mjs` (with `NEXUS_CHROME_PATH`): `1/8`
    checks passed (Negative E unsigned replay refused with `APISPEC_INVALID`,
    ledger `0`); Positive and Negatives A–D failed with `BROWSER_LAUNCH_FAILED`
    (outer sandbox `ENOSYS`)
    (`reports/baseline-logs/research-mcp-replay-verify.log`).
- **Synthetic extracts limitation**: `ledger::evidence_ok` intentionally
  refuses loopback URLs (`127.0.0.1`, `localhost`), and production Nexus
  intentionally provides no extract-registration CLI. Real-binary tests in
  `native/tests/research_mcp.rs` therefore verify loopback rejection directly
  and seed HMAC-chained synthetic `.example` extracts inside isolated temp
  `NEXUS_HOME` directories without weakening evidence binding. In
  [scripts/irys-demo.mjs](../scripts/irys-demo.mjs) (run on the host with
  sandboxed Chrome), browser extraction on loopback is verified separately
  alongside explicitly labeled `SYNTHETIC_TEST_EVIDENCE` `.example` extracts
  for evidence-bound `FACT`, corroboration, dispute, coverage, signal,
  convergence, iteration, synthesis, and visualize flows.

### Host Serial Gate Verification (2026-12-26)

Run on the host with Chrome's native sandbox enabled, `umask 022`, nvm Node
`v24.22.3`, `cargo 1.100.1`,
`NEXUS_CHROME_PATH=/opt/.devin/chrome/chrome/linux-156.0.8078.47/chrome-linux64/chrome`
(`Google Chrome for Testing 156.0.8078.47`), and `RUST_TEST_THREADS=1`
(`reports/baseline-logs/host-serial.log`). No tests, gates, or code were
edited.

- **Intermittent failure observed previously**: in the prior parallel host
  run (`reports/baseline-logs/research-mcp-host.log`, without
  `RUST_TEST_THREADS=1`), `bin nexus` reported `1359 passed; 1 failed;
  8 ignored` in `152.83s`; `engine::sends_tests::no_page_action_places_an_order`
  panicked at `native/src/engine/sends_tests.rs:96`
  (`{"id":"6","key":"Enter","op":"press","selector":"#xhr"}: neither refused
  nor reported` after 50 `observe` polls at 100 ms intervals). That test
  focuses `#xhr` via `JS_FOCUS_ELEMENT`, dispatches `Enter`, checks
  `SEND_NOT_APPROVED`, and polls `sendsStoppedSinceLastAnswer == 1`. The
  underlying parallel/timing intermittency was not modified or fixed here.
- **Isolated reruns (`RUST_TEST_THREADS=1`)**:
  `engine::sends_tests::no_page_action_places_an_order` passed `3/3`
  (`18.37s`, `17.68s`, `18.08s`; all exit `0`).
- **Full `bash scripts/gate.sh` (`RUST_TEST_THREADS=1`)**: all stages passed
  (`GATE_EXIT=0`):
  - `chrome check`: pass (`Google Chrome for Testing 156.0.8078.47`).
  - `rust fmt`: pass.
  - `rust clippy --all-targets --locked -- -D warnings`: pass.
  - `rust tests`: `lib` `128/128` (`8.87s`), `bin nexus` `1360/1360` with
    `8 ignored` (`419.88s`, including `no_page_action_places_an_order`),
    `bin nexus-supervisor` `40/40` (`6.89s`), `bridge_adversarial` `14/14`
    (`46.89s`), `human_approval_pty` `4/4`, `research_mcp` `8/8` (`1.80s`),
    `schedule_replay` `1/1`, `trade_run_mcp` `1/1`, `warm_parallel_e2e` `1/1`,
    doc-tests `0/0`.
  - `rust release build`: pass.
  - `node unit`: `57/57` passed.
  - `node e2e`: `2/2` passed.
  - `node worker` (`env -u NEXUS_CHROME_PATH`): `30/30` passed.
  - `replay negative controls`: `RESULT: ALL CONTROLS PASS` (positive +
    negatives A–E).
- No superiority, payload-percentage, or speedup claims are made.

## Limits (honest)

- Independence = different agent id + different host. It does not prove
  different models, different operators, or that the corroborating
  extract actually supports the fact text — the hash binds evidence,
  a human/frontier spot-check via `delta` verifies meaning.
- Paraphrased duplicate facts are not merged; corroboration is by
  explicit target seq, not semantic matching.
- Independent dispute resolution is implemented via
  `nexus_research_resolve_dispute` with immutable audit history via
  `nexus_research_dispute_audit` ([SIGNALS.md](SIGNALS.md)); closing a
  `CONTRADICTION` signal referencing a disputed `FACT` never clears the
  dispute.
- One machine, like the ledger (flock). Cross-machine needs SWARM-02.
