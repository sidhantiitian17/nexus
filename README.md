# Nexus

**[▶ Watch the agent network in action · 3:48 · English narration and subtitles](native/dumroo-network/dumroo2-demo.mp4)**

**Nexus is a Rust runtime for developers building AI agents that work together.** Agents can divide research, operate a browser and produce reports. Reviewers can trace a finding to its sources, see where agents disagree and control which actions need human approval.

## Nexus at the IRYS Prove & Build hackathon

**Build & Contribute · Stateful Swarms**  
**When should a research team stop and publish an answer?** Two agents can repeat the same claim because they read the same source. Nexus keeps that claim unconfirmed until a different agent supplies corroborating evidence from a different source domain.

For this challenge, we adapted ideas from the [IRYS Stateful Swarms Blackboard](https://github.com/dl1683/irys-stateful-swarms/tree/df4904836f9132288ecc110192798d59ab00f943/packages/blackboard-mcp) to Nexus’s existing Rust research ledger. The contribution adds research tools for Model Context Protocol (MCP) clients, document coverage, evidence-linked issue resolution and a shared decision about when research is ready.

| Review the submission | What to look for |
| --- | --- |
| [Hackathon submission](https://github.com/sidhantiitian17/nexus/blob/integration/irys-hackathon/docs/irys/HACKATHON_SUBMISSION.md) · [Integration branch](https://github.com/sidhantiitian17/nexus/tree/integration/irys-hackathon) | What we built for IRYS, what Nexus already supported and where the design has limits |
| [Run the research demo](https://github.com/sidhantiitian17/nexus/blob/integration/irys-hackathon/docs/irys/DEMO.md) · [Architecture](https://github.com/sidhantiitian17/nexus/blob/integration/irys-hackathon/docs/irys/ARCHITECTURE.md) | Follow a disputed finding through evidence collection, resolution, restart and final reporting |
| [Tested commit 31bdcfc](https://github.com/sidhantiitian17/nexus/tree/31bdcfc31602ab5bd2b488d519c776ff934b8031) · [Successful CI run](https://github.com/sidhantiitian17/nexus/actions/runs/52054860384) | At this revision, 1,659 Rust tests passed, 8 were ignored and the 13-step demo passed three consecutive runs |

**What the demo proves.** The research demo drives a real browser and Rust binary with scripted agents, local pages and synthetic evidence records. It checks whether Nexus enforces its rules consistently across restarts. A reviewer still decides whether the cited text supports the claim.

## How Nexus works

The video above follows a separate **agent network** example. Three agents reconcile expenses. A calculator changes two categories while keeping the grand total correct. Nexus catches the discrepancy, records who supplied the result and asks a reserve agent to finish.

| Start here | What you can do |
| --- | --- |
| [1. Agent network](#1-agent-network) | Find partners, check who returned each result and retry work with a different agent when a check fails. |
| [2. Shared research](#2-shared-research) | Claim questions, track document revisions, escalate conflicts and separate corroborated findings from open questions. Export a report or graph and keep project memory separate from verified evidence. |
| [3. Architecture](#3-architecture) | Choose a terminal, JSONL or MCP interface and follow how Nexus validates requests. |
| [4. Browser runtime](#4-browser-runtime) | Navigate pages, inspect elements, fill forms and extract text from sandboxed Chromium. |
| [5. Workflows and execution](#5-workflows-and-execution) | Replay a sequence with new inputs, coordinate parallel tasks and schedule observations. |
| [6. Permissions and recovery](#6-permissions-and-recovery) | Limit access, request human approval and check the outcome of an interrupted action before retrying. |
| [7. Developer and document tools](#7-developer-and-document-tools) | Review development and design workflows, process scanned forms and generate Word, Excel or PowerPoint files locally. |
| [8. Planning and simulation](#8-planning-and-simulation) | Exercise paper trading strategies and rehearse time-sensitive requests under controlled conditions. |
| [9. Build, test and operate](#9-build-test-and-operate) | Build the Rust binary, run focused checks and reproduce the demos. |

## 1. Agent network

### See the handoff

The [recorded ledger](native/dumroo-network/transcripts/teamwork/input.txt) has 18 rows and a budget of 25,000 cents. Two transaction IDs repeat. Silently deleting those rows would change the accounting, so the team reports them as anomalies and keeps them in the total.

```mermaid
flowchart TD
    A[Ledger and budget] --> B[Find eligible agents]
    B --> C[Validator flags repeated IDs]
    C --> D[Calculator totals each category]
    D --> E{Does the independent recount agree?}
    E -->|No| F[Reject work and record the fault]
    F -->|Reserve available| D
    F -->|No eligible reserve| G[End without a report]
    E -->|Yes| H{Release allowed?}
    H -->|Stopped| G
    H -->|Yes| I[Seal report and reward contributors]
```

| Hand-off | What happened in the recorded run | Inspect the actual reply |
| --- | --- | --- |
| Validator → calculator | Flagged `tx-104` and `tx-106` while preserving all 18 entries. | [Validation](native/dumroo-network/transcripts/teamwork/002.validate.ai-check.reply) |
| Calculator → auditor | Lodging 25,800, meals 8,134, software 7,899, supplies 4,599 and travel 26,768 cents. | [Calculation](native/dumroo-network/transcripts/teamwork/005.reconcile.ai-calc.reply) |
| Auditor → coordinator | The total is **73,200 cents**, which exceeds the budget by **48,200 cents**. The coordinator checks the work before release. | [Audit](native/dumroo-network/transcripts/teamwork/008.audit.ai-audit.reply) |

**Why check the categories?** Compare the [submitted figures](native/dumroo-network/transcripts/bad-work/004.reconcile.a-mallory.reply) with the [reserve calculator’s reply](native/dumroo-network/transcripts/bad-work/010.reconcile.ai-calc.reply). The two errors cancel each other out.

| Cents | Submitted | Recounted | Difference |
| --- | ---: | ---: | ---: |
| Software | 7,989 | 7,899 | +90 |
| Travel | 26,678 | 26,768 | −90 |
| **Entire ledger** | **73,200** | **73,200** | **0** |

### How partners are chosen

Each [profile](native/dumroo-network/src/lib.rs) lists an ID, owner, capabilities, permitted actions and reputation. The coordinator filters for the requested capability and `submit_artifact` permission, removes excluded agents, ranks the rest by reputation and breaks ties by agent ID. A high score cannot grant a missing permission. The auditor must be independent of the work it checks.

An [external agent](native/dumroo-network/src/ai.rs) receives a request with a task ID and a fresh random value. Its runtime signs the reply with Ed25519. The model can produce an answer without holding the signing key. The signature establishes which key answered this request. **A separate check decides whether the answer is correct.** Even a convincing model-generated audit cannot overrule the recount.

### What happens when an agent cheats?

These are outcomes from the [demo transcript](native/dumroo-network/DEMO.md). Each case starts from its own fixture.

| Attempt | Decision and recovery | Reputation |
| --- | --- | --- |
| Impersonation | An outsider's guessed key fails before work starts. When an admitted member uses a colleague's name, the signature identifies the actual signer. | Unknown key causes no change. Guilty member **50 → 20**. The victim keeps its score. |
| Fake reviews | Three accounts try to give five stars. Reviews require participation in the completed task and a different owner from the subject. Only one review per owner per task is accepted. | **52 → 52** for the target |
| Inflated result | The calculator adds 777 cents. An independent recount rejects its report and the reserve completes the task. | **50 → 30** for the calculator |
| Correct grand total, wrong categories | The [recorded attacker](native/dumroo-network/transcripts/bad-work) shifts digits between categories. A total-only check would miss this. The category check catches it. | **50 → 30** |
| Reused reply | A [previously signed answer](native/dumroo-network/transcripts/impersonation) does not match the new request. Nexus treats the attempt as failed delivery. | **50 → 45** |

A new demo agent starts at 50. Scores stay between 0 and 100. A contribution included in the released report earns **+2**. An eligible rating changes the score by at most one point. The same transaction set cannot earn another reward just by changing the vendor or budget.

### Run it and take control

From the repository root, use Rust, Cargo and a POSIX shell. The bundled demo uses synthetic data. After the first dependency fetch it needs no account, model, browser or API key.

```sh
cd native/dumroo-network
cargo fetch --locked
cargo test --locked --offline
sh demo.sh
```

To inspect one decision at a time, stay in that directory.

```sh
cargo run --locked --offline -- demo travel:12000 meals:2450 travel:8000
cargo run --locked --offline -- demo --step
cargo run --locked --offline -- attack impersonation
cargo run --locked --offline -- attack fake-reviews
cargo run --locked --offline -- attack bad-work
cargo run --locked --offline -- demo --replay transcripts/teamwork
```

The custom ledger should total **22,450 cents**. In step mode, approve validation and decline the next stage. Inspect the event log for the team, reason for each handoff, artifact hashes and score changes. No final report or completion reward should be released.

For a running worker, pass `--stop-file` with a fresh path and create the file from another terminal. The stop stays in effect even if the file disappears. The [demo script](native/dumroo-network/demo.sh) exercises this with a slow child process. There is a final stop check immediately before release.

### Bring another agent and inspect the limits

Use the [setup guide](native/dumroo-network/SETUP.md) to register a program with `--agents`, record a session with `--record`, or replay it offline. The [model command adapter](native/dumroo-network/agents/llm.sh) passes a request to a configured local command over standard input and signs the returned text. The file [mailbox adapter](native/dumroo-network/agents/mailbox.sh) lets an external worker exchange requests and answers. Protect each mailbox separately. Anyone who can write there can supply that worker's answers.

- **What was live.** One model played multiple roles in the recorded experiment and had seen the code. Replay uses those answers with fresh keys. It demonstrates the verifier, without measuring independent model performance.
- **What changed after review.** A stop could be undone by deleting a file, child processes could survive cancellation, and a small budget change could earn a second reward. The [network tests](native/dumroo-network/tests/network.rs) and [agent tests](native/dumroo-network/tests/ai_agents.rs) cover these failure cases. See the [AI development log](native/dumroo-network/AI_LOG.md) for rejected designs and corrections.
- **Where the assumptions end.** The coordinator keeps history in memory. Owner labels are supplied at admission. A person can use unrelated names or farm rewards with new transaction IDs. On Windows, stopping a worker only ends the first process. A new task domain needs its own verifier.

[Implementation](native/dumroo-network/src/lib.rs) · [CLI](native/dumroo-network/src/main.rs) · [Full network guide](native/dumroo-network/README.md)

## 2. Shared research

**A second agent should be able to resume a question without rereading the whole session.** Nexus stores claims, evidence, disputes and follow-up work in a persistent local ledger. The research ledger has a different lifetime and identity model from the expense network. Research agents use launcher-assigned labels. They do not inherit the demo's keys or reputation.

### Follow one question from assignment to handoff

Suppose a team needs to know whether a document retention policy changed. An old guide says 30 days and a newer guide says 90. A useful answer needs to show which version was checked, who confirmed it, and why the discrepancy is resolved.

```mermaid
flowchart TD
    Q[Claim a source and question] --> X[Extract the source]
    X --> F[Record a fact with citation and hash]
    F --> C[Check independent evidence]
    C --> D{Do the sources agree?}
    D -->|No| R[Record a dispute and assign follow-up]
    R --> E[Attach evidence and resolve the dispute]
    E --> G{Are all checks satisfied?}
    D -->|Yes| G
    G -->|Open work| H[Return blockers and next questions]
    H --> Q
    G -->|Ready| S[Produce a traceable synthesis]
```

1. **Reserve work.** A [claim](native/src/ledger.rs) pairs a normalized source URL with a question hash. A lease defaults to 15 minutes and can last up to a day. It prevents two workers from holding the same active scope. A collision returns the holder. Workers can release their scope and read only entries after their last sequence number.
2. **Capture the actual source.** Browser extraction records eligible text in the extract registry. A fact must cite a URL and identify a matching, non-truncated extract by SHA-256 and registrable host. A plausible URL and an invented digest are insufficient. Observations, failures and general notes can still be shared without being counted as facts.
3. **Check independence.** Another agent must corroborate the fact with a different extract and a different registrable host. The same page under a different path does not qualify. A different host is a useful check, but two sites may still copy the same original source.
4. **Track what was read.** [Coverage](native/src/coverage.rs) associates sections with a document revision. Registration fingerprints the text without persisting the raw document body in the coverage record. A reader marks sections as read. A changed revision invalidates the old marks, and a stale revision number prevents an outdated update. For required documents, evidence verification is a separate condition. Optional documents stay visible without blocking the handoff.
5. **Record disagreement.** A reviewer can dispute the 90-day figure, link the conflicting source and request clarification. The resolution refers back to evidence and independent corroboration. An audit view preserves the disagreement and its disposition.
6. **Assign the next pass.** [Signals](native/src/signals.rs) record missing citations, stale evidence, conflicts and unresolved questions. Acknowledging a blocking signal keeps it open. [Iterations](native/src/iterations.rs) let a caller assign questions, step the review, inspect progress or cancel. Progress is derived from ledger snapshots. Adding noise notes cannot manufacture progress.
7. **Hand off the result.** A [digest](native/src/research.rs) prioritizes work within a byte budget. [Synthesis](native/src/synthesis.rs) separates independently supported facts from unresolved material. If the 30-day guide still applies to some accounts, the reviewer can preserve that qualification instead of collapsing both sources into a single number.

### When is an answer ready?

The [convergence check](native/src/convergence.rs) is shared by the status, digest and synthesis paths. A high score cannot override an open blocker.

| Check | What keeps the answer open |
| --- | --- |
| Facts | No facts, an unbound extract, missing independent support, an unresolved dispute or a corrupt evidence registry |
| Ownership | A worker still holds an active claim |
| Documents | A required revision lacks full reading coverage or evidence verification |
| Follow-up | A blocking signal or pending iteration question remains open |

A ready result means the recorded checks passed. The [coordination guide](docs/SWARM.md) covers claim conflicts and incremental reads. A person still has to judge whether the cited text supports the conclusion. The ledger coordinates processes on one machine. Its file locks do not provide distributed consensus. Research iterations advance on explicit calls and do not launch a model or browse in the background.

### Connect an MCP client

Build the native binary as described in [Build, test and operate](#9-build-test-and-operate). Start each client from the repository root with the same private `NEXUS_HOME` when they should share research state. Choose one command per process.

```sh
# Default tools, research disabled
native/target/release/nexus --mcp

# Add nine read-only research tools
native/target/release/nexus --mcp --research

# Add fourteen write tools under a fixed identity
native/target/release/nexus --mcp --research --research-agent reviewer-1
```

The [tool registry](native/src/research_mcp.rs) uses the prefix `nexus_research_` to each name below. For example, use `nexus_research_status` to inspect current work. The client cannot set its own writer identity in a tool argument.

| Purpose | Read | Write |
| --- | --- | --- |
| Work queue and notes | `read`, `status` | `claim`, `release`, `note` |
| Evidence and disagreements | `dispute_audit` | `fact`, `corroborate`, `dispute`, `resolve_dispute` |
| Document revisions | `coverage` | `doc_add`, `doc_mark_read` |
| Warnings and gaps | `signal_list` | `signal_create`, `signal_update` |
| Review cycles | `iteration_status` | `iteration_step`, `iteration_assign`, `iteration_cancel` |
| Handoff | `digest`, `convergence`, `synthesis` | Read-only projections |

For a human review, [export the ledger](docs/VISUALIZATION.md) as JSON, Markdown, Mermaid or a self-contained HTML report. Export is read-only. The HTML output contains no scripts or external fetches.

```sh
native/target/release/nexus ledger visualize --format mermaid --direction LR
native/target/release/nexus ledger visualize --format html > research-report.html
```

### Project memory and context packs

Three kinds of context serve different purposes. A remembered decision can guide the next investigation, but it cannot satisfy the evidence check.

| Store | Use it for | How it changes |
| --- | --- | --- |
| [Project memory](native/src/memory.rs) | Decisions, failed attempts, working rules and notes across coding sessions | Explicit initialization under a project root. Add, search, list, inspect history, correct, invalidate or forget a record. SQLite reads do not silently migrate the store. |
| [Research ledger](native/src/ledger.rs) | Shared claims, cited facts, disputes and follow-up history | Append-only events under a file lock. Authentication chains protect the ledger and extract registry against undetected edits under the documented key assumptions. |
| [Context packs](native/src/context_pack.rs) | A bounded selection of local files for the next model or reviewer | Read-only selection from explicit files or a manifest. Whole spans retain line ranges, byte offsets and hashes. An omission record tells the reader how to reopen material. |

Memory is opt-in. Writes redact recognized secret patterns and known vault values. Records carry `unverified_memory`. Forgetting clears local content and revision previews, but cannot recall copies in backups or previous terminal output.

```sh
# Run from the repository root with the built binary
native/target/release/nexus memory init --root "$PWD" --project nexus-review
native/target/release/nexus context pack --root "$PWD" \
  --file "$PWD/docs/RESEARCH.md" --file "$PWD/docs/CONVERGENCE.md" \
  --query "evidence disputes readiness" --budget-bytes 8192 \
  --budget-tokens 6000 --max-spans 8 --format compact --intent explore
```

[Research walkthrough](docs/irys/DEMO.md) · [Design](docs/irys/ARCHITECTURE.md) · [Coverage](docs/irys/DOCUMENT_COVERAGE.md) · [Memory integration](docs/irys/MEMORY_INTEGRATION.md) · [Signals](docs/SIGNALS.md) · [Iterations](docs/ITERATIONS.md) · [Synthesis](docs/SYNTHESIS.md) · [Context commands](docs/CONTEXT.md)

## 3. Architecture

Nexus has **separate entry points**. The lightweight expense network can run on its own. The native runtime hosts browser operations, research tools and local utilities. The diagram traces the data each component receives and returns. You can run each branch independently.

```mermaid
flowchart TD
    U[Person or agent] --> A[Standalone agent CLI]
    A --> B[In-memory coordinator]
    B --> C[Role workers and independent audit]
    C --> D[Report and event history]
    U --> N[Native Nexus CLI]
    N --> M[JSONL or MCP]
    M --> P[Engine and permission checks]
    P --> W[Chromium via DevTools]
    W -->|Eligible extracts| X[Extract registry]
    M -->|Research enabled| L[Local research ledger]
    X -->|Verify citations| L
    L --> H[Digest, synthesis and report]
    N --> T[Local commands]
    T --> K[Project memory and context packs]
    T --> V[Generators, planners and simulations]
```

| Boundary | Responsibility |
| --- | --- |
| [Launcher](native/src/main.rs) and [MCP server](native/src/mcp.rs) | Parse arguments, select a mode, fix grants and expose typed operations over standard input and output. |
| [Engine](native/src/engine.rs) and [browser driver](native/src/cdp.rs) | Validate operations, manage the browser lifecycle, resolve page targets and collect results. |
| [Supervisor](native/src/bin/nexus-supervisor.rs), [worker](native/src/worker.rs) and [bridge](native/src/bridge.rs) | Separate host process management from work requests. The bridge restricts operations and checks tokens, listening addresses and peer settings. |
| [State authentication](native/src/stateauth.rs) and [integrity checks](native/src/state_integrity.rs) | Authenticate records and track freshness where configured. A process with access to both the state and its key is a stronger adversary. Restoring an old state and counter together needs an independent anchor to detect. |
| [JavaScript reference implementation](src) and [worker harness](worker) | Supply mock and browser drivers, replay, protocol and isolation checks for comparison with the native implementation. |

## 4. Browser runtime

**A typical session goes from observation to a checked action.** Start a browser, discover the current controls, act on a permitted target, wait for a meaningful change and verify the result. A fresh discovery is cheaper than acting on a stale reference and guessing whether it worked.

### Choose an interface

| Interface | When to use it |
| --- | --- |
| `--interactive` | Inspect a page and try individual commands from a terminal. |
| `--jsonl` | Keep a process alive and send one JSON request per line. Match each reply to the request ID. |
| `--mcp` | Let an agent client discover typed tools. Launch flags control additional capabilities. |
| [Host worker](HOST-BROWSER.md) | Run browser work under a separately managed host process. Deployment and granted operations depend on the host configuration. |

For a first read-only session, run `native/target/release/nexus --jsonl` and send these lines in order. Use a page you are authorized to inspect. The example assumes you already have a local test page running on port 8000.

```jsonl
{"id":"open","op":"navigate","url":"http://127.0.0.1:8000/"}
{"id":"controls","op":"discover","delta":true}
{"id":"state","op":"observe","path":"semantic"}
{"id":"changes","op":"discover","delta":true}
```

### MCP operation map

The [native tool definitions](native/src/mcp.rs) describe the following operations. A listed operation may still require a grant, an active session or a configured service. Research tools are listed separately in section 2.

| Task | Operations | Typical use |
| --- | --- | --- |
| Inspect a session | `ping`, `navigate`, `discover`, `observe`, `latency`, `reset` | Establish a baseline, inspect changes and measure timing. |
| Operate a control | `click`, `fill`, `press`, `select`, `upload`, `drag`, `scroll` | Act on a specific current target. |
| Check an outcome | `extract`, `wait`, `assert` | Wait for an observable change and test the result. |
| Reuse a sequence | `program`, `workflow`, `replay`, `compile`, `invoke` | Compile a validated recipe once and invoke it by digest. |
| Schedule a deadline | `deadline_compile`, `deadline_run`, `deadline_arm`, `deadline_status`, `deadline_cancel` | Prepare a plan, run or arm it, then inspect or cancel the pending job. |
| Review a request | `consent_preview`, `consent_send`, `consent_arm`, `consent_hold`, `consent_run`, `consent_held`, `consent_release`, `consent_deny` | Inspect proposed or intercepted traffic and decide the fate of a held request. |
| Check a budget or payment | `spend`, `pay_preview`, `pay`, `pay_status`, `pay_reconcile` | Account for spending, verify an offer and resolve uncertainty. |
| Check a fixture | `api` | Call the local health contract with the fixture grant. This cannot send an arbitrary HTTP request. |
| Inspect a paper session | `trade_goal`, `trade_market`, `trade_snapshot`, `trade_check`, `trade_propose`, `trade_status`, `trade_kill`, `trade_report` | Freeze inputs, check arithmetic, propose a simulated plan, then monitor or stop it. |

### What the runtime sees and does

| Feature | Behavior and boundary |
| --- | --- |
| [Discovery and diffs](native/src/ir.rs) | Discover names and action references. Incremental responses identify changes relative to a prior revision. If you miss a response, request a fresh full snapshot before acting. |
| [Semantic observation](native/src/observe.js) | Inspect visibility, focus, disabled, checked and related control state. Send `since` with a revision to skip unchanged rows. The top-document projection omits field values, labels, frame interiors and shadow trees. |
| [Interaction](native/src/engine/page_actions.rs) | Click, type, press keys, select options, fill dates and times, upload permitted files, drag and scroll. Each operation has a typed input contract. Uploads must match the permitted name, path and hash. A successful input event alone does not confirm a downstream transaction. |
| [Form adapter](native/src/browse.rs) | Opt into `"browse":true` for discovery and supported fills on visible, unambiguous top-level controls. The adapter excludes credential typing, subframe actions and shadow-root actions. |
| [Verification](native/src/engine.rs) | Wait on text or state, assert an expected value and extract the result. The research registry accepts only qualifying extracts. Local fixtures are useful for testing but do not establish public citations. |
| [Output and errors](native/src/errcontract.rs) | Compact or [terse](docs/TERSE.md) responses reduce repeated output. Structured errors distinguish invalid input, denied actions and cases requiring human intervention. |
| [Profiles](native/src/profile.rs) and [browser lifecycle](native/src/cdp.rs) | Choose a named profile deliberately, start early with `--prelaunch`, run headed where needed or use the sandbox probe before a session. Treat retained profile state as private. |

The [browser transport](native/src/proxy.rs) handles configured proxy routes, bypass rules and egress controls. [Network request filtering](docs/ADBLOCK.md) and [CPU controls](native/src/cpu_cost.rs) can reduce background work. These options can also change page behavior. Verify the target result again when changing them. See [page actions](docs/PAGE-ACTIONS.md), [settling](docs/SETTLED.md), [diffs](docs/DIFF.md) and [warm contexts](docs/WARM-CONTEXT.md).

## 5. Workflows and execution

### Choose the smallest execution model that fits

| Need | Mechanism | Example |
| --- | --- | --- |
| Several reads without a client round trip per step | [Program](native/src/program.rs) | Wait for a status label, extract its text and assert a value. The bounded instruction stream supports read operations and scheduled offsets. |
| A conditional interaction | [Workflow](native/src/workflow.rs) | Fill a permitted field, branch on the result, wait and check the final state. The interpreter bounds nesting and repetition. A checkpoint permits one read-only continuation within the original budget. |
| Reuse a known sequence | [Parameterized replay](native/src/replay_guard.rs) | Supply new parameter values, classify steps by effect and check whether replay is allowed. The [journal](native/src/replay_journal.rs) tracks claimed keys and completion. |
| Reuse a validated plan or watch an event | [Artifacts and subscriptions](native/src/artifact.rs) | Store a validated recipe, subscribe to a supported condition and emit matching events without trusting arbitrary serialized instructions. |
| Turn a recorded flow into a typed interface | [API specification compiler](native/src/apispec.rs) | Compile a supported discovery snapshot and flow. Review inputs, sign the specification and check validity, expiration and revocation before invoking it. The resulting steps still use the browser engine. |
| Package a reusable operation | [Module packets](native/src/module.rs) | Declare typed inputs, exact origins, permissions, limits and expiry. Validate and preview the packet before enabling it. A packet cannot introduce arbitrary executable code. |

For example, on a controlled page with a `#result-status` element, send this single line in the existing JSONL session.

```jsonl
{"id":"watch","op":"program","steps":[{"op":"wait","event":"text","target":"#result-status","text":"ready","timeoutMs":2000},{"op":"extract","target":"#result-status"}]}
```

Use a read program when every step is observational. Use a workflow if the task changes a page. When a challenge or unexpected destination requires a human, stop and inspect the page before continuing.

### Many tasks, recurring work and timing

- **Parallel browsing.** [The scheduler](native/src/parallel.rs) limits both global concurrency and work per origin. A busy origin does not prevent an eligible task for another origin from starting. Children get isolated working state and a restricted environment. Single-use workers are the default.
- **Warm reuse.** [Reset checks](native/src/engine/warm_reset.rs) require a fresh browser context and an empty cookie jar for the same origin. Secret-bearing workers, transport failures and exhausted worker lifetimes disqualify reuse.
- **Recurring jobs.** [Schedules](native/src/schedule.rs) track named jobs, interval slots, missed runs, attempt keys and result hashes. On-change handling can distinguish new output from a repeated observation. Inspect interrupted work before repeating an effect.
- **Timed work.** [The clock and event queue](native/src/time_engine.rs) support deterministic simulation. The [deadline compiler](native/src/deadline.rs) prepares a bounded loopback plan, estimates clock offset and checks live conditions near dispatch. [Arm, status and cancel](native/src/deadline_sched.rs) manage pending plans. Host and network delays still affect arrival.
- **Generation and review.** In the [worker loop](native/src/frontier.rs), a planner supplies small briefs and machine-checkable criteria. Workers generate artifacts. The verifier returns verdicts and failure codes so a correction round can focus on the failed check. Quality depends on what the checks cover.

[API specifications](docs/API-SPEC.md) · [Modules](docs/MODULES.md) · [Scheduling](docs/SCHEDULER.md) · [Timing](docs/TIME-ENGINE.md) · [Worker loop](docs/LOOP.md)

## 6. Permissions and recovery

**If a browser disconnects after a click, did the operation happen?** Nexus distinguishes permission to attempt an action from evidence of its outcome. That distinction matters most when a second attempt could duplicate a payment or submission.

```mermaid
flowchart TD
    A[Proposed action] --> B{Within the launch grants?}
    B -->|No| X[Refuse or request human review]
    B -->|Yes| C[Check target, terms and approval]
    C -->|Changed or expired| X
    C -->|Valid| D[Record the attempt and dispatch]
    D --> E{Outcome known?}
    E -->|Yes| F[Return result or receipt]
    E -->|No| G[Keep the attempt unresolved]
    G --> H[Reconcile before another attempt]
```

| Control | What it protects |
| --- | --- |
| [Launcher grants](native/src/protection.rs) | The launcher selects allowed pages, fields, actions and pacing. A page or tool argument cannot expand those grants. A single-use click can consume permission even when its postcondition fails. |
| [Permission bundles](native/src/bundle.rs) | A reviewer can approve scoped sites, actions, expiry and budgets. Spend IDs, currency checks and per-chunk and aggregate caps constrain repeated use. Accounting alone cannot establish whether a merchant fulfilled an order. |
| [Consent and holds](native/src/consent_hold.rs) | Covered requests can pause for a decision on the concrete request. [Approval records](native/src/human_approval) bind decisions to specific terms and allow an operator to inspect what is being authorized. |
| [Secrets](native/src/secret.rs) and [origin checks](docs/TRUST.md) | Use secret references for supported fills, scope them to the intended host and redact known values. An exact trusted origin and an unfamiliar HTTPS site receive different labels. HTTPS alone does not verify a brand. The local vault relies on file permissions. A page can read its own filled field, so check the destination. Keep real credentials out of prompts, command lines and fixtures. |
| [Payment preview](native/src/paybridge.rs) | Preview the amount and terms, check for changes before dispatch, inspect payment status and reconcile an unknown result. A browser click cannot guarantee an atomic transaction on a remote site. |
| [Owned integrations](native/src/mandate.rs) | A signed mandate binds an exact action, revision, audience and expiry. Where the receiver controls the transaction, consuming approval with the effect lets a retry recover the same receipt. |
| [Durable delivery](native/src/outbox.rs) | Track queued attempts, pending effects and uncertain outcomes. The receiver and its deduplication contract determine what recovery can guarantee. |
| [Human review metrics](native/src/preview_metrics.rs) | Labelled trials measure wrong confirmations and unnecessary stops together. The figures describe those trials, rather than guaranteeing safety on an unfamiliar site. |

Read the [approval model](docs/HUMAN-APPROVAL.md), [bundle rules](docs/BUNDLE.md), [credential handling](docs/SECRET.md), [sign-in flow](docs/SIGN-IN-CEREMONY.md), [payment behavior](docs/PAYMENT.md) and [error contract](docs/ERROR-CONTRACT.md) before using a workflow with external effects.

## 7. Developer and document tools

### From a specification to a checked prototype

The [workflow IDE](native/src/ide.rs) accepts a small project specification and generates a scaffold. Inspect the workflow before generation to see which checks the stack expects. For example, with the native binary on your path and a matching local `spec.json`:

```sh
nexus ide spec rust-cli
nexus ide new rust-cli spec.json outdir
```

The [stack definitions](native/workflows) also cover web frontends, backend APIs, mobile, data and machine learning, and deployment automation. [Stack checks](native/src/stacks.rs) distinguish a check that ran from one that is only declared. A missing mobile SDK, for example, can leave a gate unverified. Read that list even when the overall result is successful. [Workflow guide](docs/WORKFLOW-IDE.md)

### From source material to a deliverable

| Tool | Input → output | What to check |
| --- | --- | --- |
| [Design](docs/DESIGN.md) | Inspect design rules, apply supported changes and render HTML. | Review contrast and layout in the target viewport. |
| [Document generation](docs/DOCGEN.md) | Convert structured JSON to DOCX, XLSX or PPTX locally. A demo generates a sample report, sheet and deck. | Open the file in its target application. Rendering checks depend on the available tools. |
| [Presentation templates](docs/TEMPLATE.md) | Parse a PPTX, inspect its layouts, render new content and compare fidelity. | Check that text still fits and the intended template features survived. |
| [OCR](native/src/ocr.rs) and [forms](docs/TENDER.md) | Convert text or a scanned image into a field skeleton. Review the mapping before filling it. Image input needs an OCR engine and the selected languages. | Keep sensitive values in purpose-bound secret references. The filled file contains private data even when the receipt omits it. |
| [Terminal display](docs/TERMINAL-UX.md) and [avatar](docs/AVATAR.md) | Render human-facing status, permission prompts and an optional animated terminal character. The character uses timed mouth shapes or audio cues. | Keep machine consumers on the structured output path. |

```sh
nexus design rules
nexus docgen demo ./sample-documents
nexus template parse ./sample-documents/pitch.pptx
nexus tender scan-text form.txt skeleton.json
```

### Learn from local decisions

[Decision recording](native/src/decision.rs) is disabled by default. When enabled, it records limited operation and decision data for local examples, checks the history chain and supports a local prediction table and candidate promotion checks. Recording, disabling and purging are separate actions. This training history has a different purpose from research evidence.

[Device sync](docs/DECISION-SYNC.md) uses a primary identity to approve a second device's key. Each device can export a signed bundle. The recipient verifies certificates and signatures before merging. The primary private key stays on the primary device.

[Platform planning](docs/PLATFORM.md) models quotas, work allocation and failover across compute providers. Its adapters are local mocks. Reported latency is simulated and the demo does not provision remote hardware.

## 8. Planning and simulation

### Reproduce a market decision

The repository contains two distinct analysis paths. One tests a fixed strategy against historical daily bars. The other steps through a paper session, where the order of quotes, decisions and fills affects the outcome.

| Stage | Implementation |
| --- | --- |
| Historical backtest | [The standalone backtester](native/dumroo-trading/src/lib.rs) combines five-session momentum, a 20/50-session trend, a volatility guard, volume confirmation and a close near the daily high. A decision at the close fills at the next session's open. [Setup and data](native/dumroo-trading/docs/SETUP.md) |
| Prepare prices | [Feed adapters](native/src/feed.rs) normalize recorded symbols, price units, timestamps and volume. The separate [live quote adapter](native/src/upstox_live.rs) is read-only. It looks up instruments and listens for quotes. [Connection limits](docs/UPSTOX-LIVE.md) |
| Build a plan | [Setup](native/src/trade_setup.rs) and [strategy](native/src/strategy.rs) turn parameters into an inspectable plan. Approval binds to its digest. A model can request a supported workflow while the engine derives order fields. |
| Review the numbers | [Allocation](native/src/tradecore/alloc.rs) filters and sizes candidates. [Calculation checks](native/src/tradecore/calc.rs) compare claims with a specific snapshot. [Risk limits](native/src/tradecore/floor.rs) account for charges, remaining capital and loss limits. |
| Simulate execution | [Execution](native/src/tradecore/exec.rs) processes market events, session boundaries and timers. [The paper runner](native/src/trade_run.rs) uses an in-process venue. It can consume synthetic or recorded inputs. Live price input does not give the runner a live order route. |
| Inspect and recover | [Replay](native/src/tradecore/replay.rs) merges timed events. [Journal records](native/src/trade_run/journal.rs) let a reviewer trace what was attempted. The [run API](native/src/trade_run/api.rs) exposes status, plans and reports. |
| Evaluate behavior | [The training gym](docs/TRADING-GYM.md) scores staged scenarios. Stale data, invalid decisions, excessive churn and drawdown can outweigh paper profit. A passing simulation is evidence about that scenario only. |

For a guided run, review [strategy setup](docs/TRADING-SETUP.md), start with [paper setup](docs/PAPER-RUN-SETUP.md), then inspect [the session lifecycle](docs/TRADE-RUN.md), [strategy controls](docs/TRADE.md) and [the one-command setup](docs/TRADE-SETUP-ONE-COMMAND.md).

### Test a time-sensitive request

The [timed request simulator](native/src/tatkal.rs) accepts one approved plan, a wallet cap and ranked alternatives. It allows one outstanding submission, uses bounded backoff on a known busy response and stops on an unknown outcome. Verification challenges remain human steps. This is a local simulation and cannot reserve inventory. [Scenario guide](docs/TATKAL.md)

## 9. Build, test and operate

### Build the native runtime

Use the repository's [Rust toolchain](rust-toolchain.toml) and a compatible Linux environment for the native host features. Run the following from the **repository root**. The standalone agent demo in section 1 has its own Cargo manifest.

```sh
cargo build --release --locked --manifest-path native/Cargo.toml --bin nexus
native/target/release/nexus --version
native/target/release/nexus --sandbox-probe
```

Browser work requires a supported Chrome or Chromium installation and a non-root environment that can run the browser sandbox. Set `NEXUS_CHROME_PATH` if auto-discovery cannot find the executable. If the probe fails, inspect the host configuration before starting browser tasks. The [installation guide](docs/INSTALL.md) covers packaged installs, smoke checks and rollback.

### Verify one layer at a time

| Question | Where to look |
| --- | --- |
| Can agents cheat the score or ignore a stop? | [Network invariants](native/dumroo-network/tests/network.rs) and [external worker tests](native/dumroo-network/tests/ai_agents.rs) |
| Can a client claim someone else's research identity or bypass a dispute? | [MCP boundaries](native/tests/research_mcp.rs), [readiness](native/tests/convergence_mcp.rs) and [signals](native/tests/signals_mcp.rs) |
| Can reading a document or remembering a decision replace evidence? | [Revision coverage](native/tests/coverage_mcp.rs) and [memory separation](native/tests/memory_research_integration.rs) |
| Can a reviewer reproduce the handoff? | [Iteration tests](native/tests/iterations_mcp.rs), [synthesis](native/tests/synthesis_mcp.rs) and [visual exports](native/tests/visualize_cli.rs) |
| Can a worker safely serve another task? | [Warm reset](native/tests/warm_parallel_e2e.rs), [bridge tests](native/tests/bridge_adversarial.rs) and [schedule replay](native/tests/schedule_replay.rs) |

```sh
# Focused Rust integration tests
cargo test --locked --manifest-path native/Cargo.toml --test research_mcp
cargo test --locked --manifest-path native/Cargo.toml --test convergence_mcp
cargo test --locked --manifest-path native/Cargo.toml --test memory_research_integration

# Research walkthrough with Node 24 and the sandboxed browser
npm ci
node --test test/irys-demo-ci.test.js
node scripts/irys-demo-ci.mjs native/target/release/nexus
```

The [walkthrough code](scripts/irys-demo.mjs) deliberately checks that loopback pages cannot become public citations. It then seeds labelled synthetic evidence to exercise research handoffs. A passing run verifies the mechanics of the example. It does not verify real-world claims. [Expected checks](docs/irys/DEMO_CI.md)

### Operations and further reading

- **Host health.** The [read-only audit](native/src/defence.rs) checks indicators such as disk pressure, load, listening services and failed units. It reports findings without applying repairs. The [host guide](HOST-BROWSER.md) and [bridge guide](docs/BRIDGE.md) cover deployment boundaries.
- **Performance.** Compare [cold start](docs/COLD-04.md), [earlier startup measurements](docs/COLD-03.md), [idle timing](docs/IDLE-P99.md), [prelaunch](docs/PRELAUNCH.md), [latency](docs/LATENCY.md), [CPU cost](docs/CPU-COST.md) and [delta measurements](docs/DELTA-BENCH.md) against the same workload. The [multi-page form exercise](docs/BLIND-FORMS.md) used local fixtures. The [benchmark record](BENCHMARKS.md) and [example programs](native/examples) describe what was measured.
- **Maintenance.** Consult [architecture notes](ARCHITECTURE.md), [engineering decisions](DECISIONS.md), [implementation notes](IMPLEMENTATION.md) and [formal checks](docs/KANI.md) before changing a boundary. [Source provenance](UPSTREAM.md), [acknowledgments](ACKNOWLEDGMENTS.md) and [third-party notices](THIRD_PARTY_NOTICES.md) document reused code and redistribution obligations.
