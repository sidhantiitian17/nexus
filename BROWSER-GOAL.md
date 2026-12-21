# Nexus — The Complete Browser Goal

> **Status of this document:** This is the complete, end-to-end definition of the Nexus browser goal, written at the direction of the project owner on 2026-12-21. It is deliberately written at the most ambitious level: every target below is meant to be hard, measurable, and falsifiable. Nothing in this document is a claim that the target is already achieved. Where the current measured state is known, it is stated honestly, including failures. Implementation against this goal is assigned to Claude Opus, with Dot as GitHub gatekeeper (branch-only pushes, hosted gate, `main` untouched until the owner says otherwise).
>
> **One-line goal:** *There should be negligible resistance when a person wants an AI agent to perform any browser task in milliseconds — a browser in the terminal that feels like an API.*

---

## 1. The Vision, In Full

Nexus is a **terminal-only, AI-native browser runtime**. One command appears; closing the terminal makes it disappear. There is no graphical browser window to watch, no screenshot stream, no video feed, no mouse cursor wandering across a screen while a human supervises. The human gives an order in natural language and gets the result — lightning fast, deterministic, and safe — without watching screens.

The browser is not driven the way a human drives it. Nexus analyses a website **once**, structurally, and turns it into something an agent can operate like an API:

- Every page becomes a typed, addressable state: elements with stable identities, roles, labels, values, and relationships — not pixels.
- Every change becomes a **state diff**, not a new screenshot. The model reads what changed, in a terse encoding, and spends tokens only on the delta.
- Every action is a deterministic operation with a verified effect: the system proves the click landed, the form submitted, the value changed — or it says honestly that it did not.
- Any website can be compiled into a **reusable API**: discover once, verify the extraction, freeze the contract, then call it like a function forever after, at near-zero marginal cost.

The frontier model is the brain; Nexus is the body and the nervous system. The brain thinks once, at the highest level. Everything below that — navigation, waiting, retrying, verifying, guarding, deduplicating, scheduling — is deterministic infrastructure that never hallucinates, never improvises, and never spends frontier tokens on work a state machine can do.

The end state is a browser layer so fast, so cheap, and so trustworthy that the resistance between *wanting* a web task done and *having it done* approaches zero: the hardest web tasks, executed in parallel, superfast, at negligible cost compared to today's costly agent setups, fully deterministic, and safe by construction rather than by the model's good behaviour.

## 2. Non-Negotiable Principles

These are not preferences. A design that violates one of these is wrong even if it is faster.

1. **No screenshots as the control loop.** State-diff context instead of screenshots/video/audio. Even a non-vision model must be able to drive the browser completely. Vision, if ever used, is a last-resort fallback for genuinely visual content, never the primary channel.
2. **Deterministic wherever determinism is possible.** Whatever can be a state machine, a guard, a proof, or a replayable workflow must be one. The model analyses and decides; it never free-hands its way into arbitrary actions.
3. **Safety is infrastructure, not prompting.** Permissions, budgets, secrets, and payment limits are enforced by the runtime below the model. A compromised, confused, or manipulated model must still be unable to overspend, leak a secret, visit a forbidden origin, or repeat a payment.
4. **Fail closed, always.** Ambiguity, corruption, missing state, unknown outcome: refuse, report `UNKNOWN`, and never blind-retry a mutating action. A refused task is a success of the safety system; a silently wrong effect is the worst failure there is.
5. **Never fake a result.** No `ok:true` on partial failure. No inflated scores. No benchmark without a frozen unit, a pre-declared method, and raw evidence. An auditor REJECT that catches a real defect is a win and is reported proudly.
6. **Authorized use only.** Nexus is built for the user's own accounts, tasks, and permissions. Anti-bot evasion and "undetectable" operation are explicitly **not** design goals. CAPTCHAs are never solved by the machine; a human bridge handles what only a human may do.
7. **Secrets are never seen by the AI.** Credentials live in a secret-blind vault, are filled by reference, and never appear in model context, logs, extracts, errors, receipts, or training data. Plain password/OTP fill by value is refused by design.
8. **Permission is declared upfront, approved once.** The AI declares the exact permissions a task needs, in chunks, with a "read before approving" warning. The user approves once. There are no mid-task permission prompts — that friction is exactly what Nexus exists to remove.
9. **The user can always stop everything.** A physical, immediate stop — kill switch, takeover, halt — that works even when the model, the page, or the network is misbehaving.
10. **Proof over process.** Every claim ships with numbers, hashes, logs, and an independent rerun. Strict TDD: failing test first, then the fix, then the full suite. Benchmarks decide contested design choices, not opinions.

## 3. The Ideal End State, Area by Area

The goal is scored against this section. The target is **at least 9/10 in every area** (162/180 on the current 18-area scale). The honest current score is **126–139/180** (the range is unresolved because the last full audit could not trace ~13 points) and the **release gate is FAIL / NO-GO**. No area was confirmed at 9/10 in the last audit. Closing that gap with evidence — not with claims — is the mission.

### 3.1 Terminal experience: a browser that feels like an API

- One command installs Nexus; one command uninstalls it cleanly, leaving zero residue. No separate app, no daemon the user must babysit, no configuration archaeology.
- One command starts it; closing the terminal ends it. Startup feels instantaneous because the runtime is warm before the user finishes typing.
- Every operation is a structured request/response (JSONL streaming): `navigate`, `discover`, `click`, `fill`, `extract`, `observe`, `wait`, `assert`, `replay`, `parallel`, `schedule`, `api`, `decision` — each with a typed contract, stable error codes, and an actionable `nextStep` on every failure.
- Replies are terse by default: an unchanged page answers in tens of bytes, a changed page answers with the diff only. Token cost per task is measured, budgeted, and driven toward negligible.
- A human can watch a readable log if they ask for proof, and the full proof can be reconstructed afterwards from deterministic state — but watching is never required.

### 3.2 Speed: millisecond precision, HFT-like discipline

- Warm operations are measured in single-digit milliseconds or less: discover, fill, click, and extract each complete with verified effect at p50 in the low milliseconds on ordinary hardware. (Measured so far on fixtures: warm click ≈0.9 ms, fill ≈0.65 ms, discover ≈0.7 ms, extract ≈0.21 ms p50 — these must hold on real pages under load, not only fixtures.)
- Cold start is attacked relentlessly and honestly: font-cache seeding already cut cold navigate p50 from ~1415 ms to ~502 ms; the remaining Chrome spawn/attach cost (~290 ms) must fall further through warm pools and launch hygiene, with phase-level attribution (named phases, residual accounting, pre-registered materiality thresholds) so every millisecond is accounted for, never hand-waved.
- An always-warm pool serves tasks with checkout in tens of milliseconds — but only when worker reuse is provably isolated (cookies, storage, and state fully reset between tasks). A warm pool that leaks state between tasks is worse than a cold start and stays parked until isolation is proven.
- Latency is instrumented per phase, per operation, per task, with p50/p95/p99 reported from frozen benchmark units. Speed claims require pre-registered confirmation runs; exploratory numbers are labelled exploratory.

### 3.3 Perception: whole-website understanding without screenshots

- `discover` returns the complete interactive surface of a page: light DOM, nested **open shadow DOM**, and **same-origin iframes**, with bounded traversal (depth and node caps) and an honest `truncated` flag when caps bite — a partial answer never pretends to be complete.
- Closed shadow DOM and cross-origin frames never appear and are never pierced; the boundary is fail-closed by design.
- **Canvas** surfaces are discoverable with accurate labels (aria-label, associated label, fallback text, title); decorative and tracking-sized canvases are excluded. The long-term goal is a semantic scene description of canvas content, not just element presence.
- Every element carries a stable identity that survives re-render: refs are revalidated at act time, and a changed target refuses with a precise error instead of clicking the wrong thing.
- Discover reports covered/hidden/disabled state truthfully, so the model never wastes a turn acting on an element a human could not use.
- `observe` is the least-privilege read: numeric state rows only — no text, names, values, or URLs — grantable inside a permission bundle as a narrow typed grant bound to tab/document generation, origin, typed fields, and a cumulative budget.
- Extract returns **visible content only**: inline scripts, styles, templates, comments, hidden inputs, and hidden tokens are stripped before redaction, and direct extraction of such elements is refused like a password field. Structured rows and attributes needed for legitimate answers are preserved through a sanctioned, typed channel — the answer a human can see is extractable; the decoy a human cannot see never is.

### 3.4 Action: deterministic, verified, exactly-once effects

- Click, fill, press, select, date/time, upload, drag, scroll, and keyboard flows work on the hardest real pages: multi-step wizards, modals, carts, dynamic forms, churn-heavy SPAs, shadow/iframe composition — with the effect verified server-side or by state diff, never assumed.
- Navigation is loader-fenced and settled: the runtime knows when a page has actually arrived, reconciles landing host and epoch after every action, and refuses foreign landings before content loads — redirect chains are authorized hop by hop, and the gate-to-dispatch TOCTOU window is closed by fetch-domain interception.
- Mutating actions are **exactly-once**: idempotency keys are required for mutating parallel tasks, replay claims are durable across restarts, a kill-9 mid-task resumes as `UNKNOWN` and never blind-retries, and duplicate effects are measured at zero — in tests with real SIGKILL trials, not just reasoning.
- Replay is honest and preflighted: the whole spec is structurally validated before any step executes (invalid spec = zero steps executed), partial failure reports `ok:false` with the failed steps named, and a repeated replay with the same idempotency key is refused with the prior outcome.
- Date/time and other awkward inputs either fill correctly or refuse cleanly with a precise error — never a misleading assertion failure.

### 3.5 Parallelism: hundreds of agents, zero duplicate work

- `nexus parallel` runs many browser tasks at once on a warm worker pool with per-origin caps, a hash-chained journal, and bundle-gated safety: without an approved permission bundle, parallel browser tasks refuse and nothing spawns.
- Scaling is measured, not asserted: throughput and speedup at 1/2/4/8+ workers on frozen workloads, with the bottleneck named honestly (today: Chrome launch CPU and ~1.25 GB RAM per worker). The goal is the hardest web tasks executed in parallel at a cost per task that rounds to negligible — measured in CPU-seconds and tokens per task against pre-declared limits, with KILL verdicts honoured when a limit is missed.
- A swarm layer coordinates many agents over unified memory: claim/lease deduplication so no two agents do the same work, facts that require citation plus content hash, corroboration that must be independent, and a digest that compresses shared knowledge by an order of magnitude. Duplicate work is measured at 0%.
- Worker isolation is absolute: cookies, storage, cache, and identity never bleed between tasks or origins. Reset means reset — proven by canary, not by code reading.

### 3.6 Permission, budget, and payment: intent-aware, overspend-proof

- A task begins by declaring its intent: exact origins, exact actions, exact fields, exact budget. The user reads and approves once. The runtime then enforces that bundle at act time on every operation — origin pinning is exact scheme+host+port, landing hosts are checked, foreign popups and workers and WebSocket egress are closed (foreign hits measured at 0, with ungated controls proving the harness can detect leaks).
- Money moves only inside a pre-authorized budget wallet that **cannot overspend**: atomic budget accounting, adversarial tests in the hundreds with zero breaches, and payment identity bound so a mandate cannot be replayed, self-approved, or double-dispatched. Approval requires a human act (typed hash in a human terminal, or stronger custody under a separate-UID supervisor); a PTY-capable agent must not be able to approve its own payment.
- Payment outcomes are reconciled, never guessed: `UNKNOWN` stays unknown until evidence settles it, and the journal must drain before upgrade so old mandates cannot be stranded.
- Signing custody is real cryptography (Ed25519), with mutant-killed tests, forged-outbox refusal, and key custody separated from the agent's UID wherever the deployment allows.

### 3.7 Secrets: handled without ever being seen

- Credentials are provisioned into a secret-blind vault by the human, referenced by name (`secretRef`), filled by the runtime, and redacted everywhere else: extract, discover labels, attributes, embedded JSON, hidden DOM, CDP logs, errors, receipts, and training logs. Canary-based proof covers every path; the target is zero leaks across the full matrix, re-proven on the exact release binary.
- Secret fill works everywhere legitimate work needs it — including inside parallel tasks — while plain password/OTP values are refused in every mode.
- A corrupt vault fails closed. A signed-in profile vault is never shared, never committed, and never leaves the user's machine. Sign-in that only a human may perform happens through a human bridge on the user's own device.

### 3.8 Website-to-API: compile the web into functions

- Any website can be compiled into a typed API contract: multi-page flows, parameterized inputs, verified-extract evidence gates, and a fail-closed compiler that refuses ambiguous or unsafe specs instead of guessing (including scheme-smuggling bypasses such as parameterized `javascript:` URLs).
- Compiled APIs are versioned, diffable, and re-verifiable: when a site changes, the contract breaks loudly with a precise diagnosis, and recompilation is a reviewed act, not a silent drift.
- Compilation is fast (milliseconds) and the resulting calls run at the same millisecond discipline as native operations.

### 3.9 Scheduler and watch: the browser that works while you sleep

- Tasks can be scheduled and watched with exactly-once firing (flock-guarded), crash-safe semantics (no refire after crash, honest interrupted/missed-slot reporting), and an authenticated schedule store: a hand-edited schedule file fails closed instead of executing.
- Watch conditions trigger on real state changes — price, availability, status — evaluated deterministically, with the evidence attached to every firing.

### 3.10 Research: scholar-level, citation-bound, token-efficient

- Multi-agent research splits domains across agents with no duplicate work, verifies every fact with citation plus hash, enforces independence of corroborating sources, handles contradictory evidence explicitly, and produces digests at a fraction of the raw byte cost.
- The standard is deep research better than existing tools: verified facts, honest uncertainty, and token efficiency measured against baselines — with the protocol claim withdrawn if delta-vs-full token reduction falls below 50% on real tasks (the pre-declared kill criterion).

### 3.11 The decision layer: a small model that learns the user's work

- A small, fast, local **decision model** (the Valen-Decision class: one pass, chooses an option, "not now", or "handoff") drives deterministic workflow selection at negligible latency, so agents never stall on routine choices. Low confidence means handoff to the frontier model — never a blind decision.
- Nexus tracks the frontier model's pathways in the background and records **steps only** in its logs: operation, outcome, error code, time bucket, hashed host, decision label. The log schema has no free-text field, so credentials and page content cannot enter it by construction. Logs are hash-chained, permission-locked, and tamper-evident.
- Only fine-tuning-relevant logs are kept: noise is dropped, duplicates collapse, decision/failure/recovery paths always survive.
- A Nexus **login key** (account keypair on the primary device, per-device certificates approved by the primary, no shared secret ever transmitted) lets one user run the same Nexus on many devices; relevant logs from all devices merge — verified, deduplicated, deterministically ordered — into one training dataset, uploaded automatically to the user's own connected Kaggle (private dataset, free GPU, deleted after training) or Drive (app-only folder) once the user connects an account. Upload is never faked: unconnected means an honest refusal.
- Training is batch, gated, and reversible: a candidate model is promoted only if unsafe decisions do not increase, accuracy does not fall, and a real improvement is measured; rollback is one command; old models are retained. The privacy switch defaults **off**, recording is opt-in, and purge deletes logs, models, and identity completely. The user's data improves the user's model — and only the user's.

### 3.12 Frontier/worker loop: expensive brain, cheap hands

- The frontier model observes and corrects; worker models generate and execute. Frontier cost per task is fixed and tiny (hundreds of bytes of oversight), while volume work runs on cheap or local models.
- Lightweight on-device models are the default inside Nexus — a powerful feel on low CPU/GPU — and complex work escalates to a frontier model that triggers the complex orchestration. Escalation is a measured decision, not a habit.

### 3.13 Robustness: adversarially hardened, formally checked where it counts

- The runtime survives hostile pages: prompt injection in page text, decoy answers in hidden DOM, forged facts, ledger tampering, budget tampering, reckless strategies, false clicks, and silent-accept CLI typos are all refused or detected, with adversarial suites in the hundreds-to-thousands and zero breaches as the bar.
- Core invariants carry machine-checked proof where feasible (Kani harnesses with mutant controls that must kill the proof when the invariant is broken — a proof that cannot fail proves nothing).
- State stores are authenticated (HMAC-chained ledgers and registries, anchor pinning against recompute), with the honest boundary stated: same-UID file access is the residual threat, and supervisor-UID key custody is the stronger deployment step.
- Egress is closed by infrastructure: WebSocket, workers, popups, and foreign documents cannot leak requests outside the approved bundle; ads and malware are stopped by the runtime so model energy is never wasted on them.

### 3.14 Install, update, and the clean-machine gate

- One-command install and uninstall on a clean machine, verified in a clean prefix with zero leftovers, across repeated runs, bound to the exact release binary and manifest being shipped.
- A hosted gate (Docker/GitHub Actions) runs the full suite on every candidate branch; the branch is pulled back and verified byte-for-byte against the bundle hash and manifest before anything is claimed. `main` is untouched until the owner explicitly promotes.
- Every number in every report is bound to the exact tree, binary, manifest, or bundle tested. Lane numbers are never presented as whole-binary claims.

## 4. The Hardest Tasks Must Work — Blind

The goal is not demos. The goal is a **blind** agent — given only Nexus's own outputs, no oracle, no fixture knowledge — completing the hardest realistic web tasks:

- Search-and-answer over tables and structured results, where the answer channel preserves exactly what a human can see.
- Forms, carts, modals, uploads, and multi-step wizards (already 50/50 on non-auth effect families in the gated blind run; the full blind set must reach the same standard, including login via `secretRef` and wizard completion, today 0/5 and 0/5 in the sealed set).
- Shadow-DOM, iframe, and canvas composition; churn-heavy pages that re-render under the agent; auth flows that never expose a credential.
- Parallel execution of all of the above under bundle gating, with foreign hits 0, duplicate effects 0, and cost per task measured against the negligible-cost limit.

Current honest blind state: gated Dream-100 **50 PASS / 20 FAIL / 30 PENDING** on the older tree; sealed blind-50 **40/50 with 0 wrong answers** on the newer fixture (not directly comparable). The target is a sealed, pre-registered blind suite at **≥90% completion with 0 wrong effects**, rerun after every material change, never reused across trees as if it described the new code.

## 5. Measured Targets (Pre-Declared, Falsifiable)

| Area | Target | Honest current state |
|---|---|---|
| Dream score | ≥162/180, every area ≥9/10 | 126–139/180, release gate FAIL |
| Warm click/fill/discover/extract p50 | low single-digit ms, verified effect, real pages | ≈0.9/0.65/0.7/0.21 ms on fixtures |
| Cold navigate p50 | ≤250 ms, phase-attributed | ≈502 ms after font seeding |
| Warm-pool checkout | tens of ms, provably isolated reset | reset = fresh BrowserContext, leak canary 0/11 after reset (11/11 controls); pooled checkout→ready p50 40 ms debug build, load ~2 (WARM-CONTEXT.md WARM-RESET-01); `parallel --warm-reuse` opt-in |
| Parallel speedup | near-linear to 8 workers, bottleneck named | 3.47× at 8 (ungated speed run); gated 40-task ≈48 s |
| Cost per task | ≤1.0 CPU-second and negligible tokens, measured | 1.37 CPU-s/task — KILL, claim not made |
| Token reduction (delta vs full) | ≥50% on real tasks or protocol claim withdrawn | 70.85% bytes / 68–88.8% tokens on test sets |
| Blind completion | ≥90% sealed suite, 0 wrong effects | 40/50 sealed, 0 wrong; login/wizard 0/5+0/5 |
| Foreign hits / duplicate effects | 0 / 0, gated, with leaking controls | 0 / 0 gated; ungated controls leak as expected |
| Secret leaks | 0 across full canary matrix on release binary | extract-script path closed 12/12; full matrix pending |
| Decision model | gated promotion, handoff on low confidence | baseline eval 0.917 on proof fixture; real model untrained |
| Install/uninstall | one command, zero leftovers, clean machine | clean-prefix passes in lanes; bound rerun pending |

## 6. Known Blockers To Close (In Priority Order)

1. Worker reset must clear cookies/localStorage/state provably, or warm reuse stays unsafe and parked.
2. CPU-seconds per task must fall under the pre-declared limit on a release binary and a quiet machine; negligible cost must be measured, not proxied.
3. Blind login and wizard completion (0/5, 0/5) and the full sealed blind rerun after extract/discover/answer-channel fixes.
4. Full secret-redaction canary matrix (inline script, attributes, embedded JSON, hidden DOM, CDP log, error, receipt) on the exact release binary.
5. `secretRef` in parallel proven end-to-end under bundle gating on the release candidate (lane proof 10/10 exists; bind it).
6. Node candidate suites run and reported (previously unmeasured — explicit owner confirmation was required; this document's assignment is that confirmation for the candidate suites).
7. Cold-start confirmation: pre-registered ABBA/confirmation runs for launch-hygiene changes; always-warm only with proven isolation and zero leak events.
8. Error-contract completeness: `nextStep` on parallel and CLI errors, bundle-manifest schema discoverable from help, discover covered/hidden flags, date/time clean behaviour.
9. APISPEC depth: multi-page flows, verified extract, full gates and live proof bound to the candidate.
10. Journal drain before upgrade; ledger identity holes; payment same-UID residual until supervisor custody is the default.
11. Decision-model real training once usage data accumulates, through the gated Kaggle batch route; replay/bridge inner steps recorded.
12. One-command non-root gate that runs the entire verification suite exactly as CI will.

## 7. How Implementation Must Proceed

- **Owner of implementation:** Claude Opus. **Gatekeeper:** Dot — branch-only pushes to GitHub, hosted Docker/GitHub Actions gate, `main` untouched, branch link handed back for verification. Teddy continues independent TDD cycles and critical review; Claude/Dot direction is challenged with evidence, never followed blindly.
- Strict TDD, always: reproduce the failure first (RED), fix, rerun the full relevant suite, mutation-test the guard you just built. A fix without a failing test before it is a guess.
- Every claim bound to exact tree/binary/manifest; every benchmark pre-registered with frozen unit and method; exploratory and confirmatory numbers never mixed.
- Auditor REJECTs are reported as wins. Gates are never bypassed quietly; if only the owner can waive a gate, the failure is surfaced and the owner chooses explicitly.
- Scope discipline: **browser first.** The hardest web tasks in parallel, superfast, negligible cost, safe, deterministic. Expansion beyond the browser waits until this goal is met at 9/10 in every area.
- Report progress with numbers, hashes, and logs — not process. Bottlenecks are reported as they are found, with the alternative route and what it would take.

## 8. What "Done" Looks Like

Nexus is done when a person can say what they want done on the web — once, in plain language — and it simply happens: in milliseconds where the work is routine, in parallel where the work is wide, at negligible cost, inside permissions they approved once, with secrets the AI never saw, money that cannot overspend, effects that happen exactly once, and proof they can inspect afterwards but never needed to watch. A browser in the terminal that feels like an API. Negligible resistance between intent and result.

That is the revolution. Build exactly that — and prove every step of it.
