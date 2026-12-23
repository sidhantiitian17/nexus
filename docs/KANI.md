# KANI-01 — bounded verification of the bundle envelope (2026-12-19)

Queue item after LATENCY-02 (Dot: "Kani next"). Toolchain:
kani-verifier 0.68.0 (`cargo install kani-verifier`, then
`TAR_OPTIONS=--no-same-owner cargo kani setup` — plain setup
fails extracting its tarball in this container). Harnesses live
in `native/src/bundle.rs` under `#[cfg(kani)] mod proofs`;
`native/Cargo.toml` declares `cfg(kani)` via check-cfg so
normal builds stay warning-free.

Run one harness at a time (CBMC memory):

```sh
cd native
cargo kani -Z stubbing --harness debit_core_caps_exactness_and_rejection
cargo kani -Z stubbing --harness spend_amount_boundary_full_width
cargo kani -Z stubbing --harness spend_duplicate_id_rejected
cargo kani -Z stubbing --harness authorize_gates_are_fail_closed
cargo kani -Z stubbing --harness check_budgets_rules_exact
```

## What is proven

- `debit_core_caps_exactness_and_rejection` — the accounting
  core (`debit()`, which `spend_as` delegates its amount
  decision to) at full symbolic u64 width: caps, prior debits
  and amounts all symbolic, overflow-scale included. Two
  composed debits never breach per-chunk or total cap;
  successful debits are exact; rejection only for zero amount
  or cap breach (checked-add overflow included). Prior debits
  assumed within caps — the invariant maintained.
- `spend_amount_boundary_full_width` — single spend at spend
  level, amount fully symbolic: 0 rejects, 1..=cap debits
  exactly, above cap rejects with state unchanged.
  Authorization stubbed to grant chunk 0.
- `spend_duplicate_id_rejected` — a recorded spend id never
  debits twice; duplicate attempt rejects, state unchanged.
  Bundle constructed in post-first-spend state (two live
  spend_as calls OOM-killed CBMC here).
- `authorize_gates_are_fail_closed` — Ok implies approved,
  unexpired and known action, for all symbolic timestamps and
  approval states. Chunk matching stubbed to match/no-match.
- `check_budgets_rules_exact` — manifest budget rules (the
  pure `check_budgets` core `Manifest::validate` delegates to)
  at full u64 width, three chunks, symbolic spend-grant flags
  and caps: accepts iff every spend grant is capped, every cap
  is non-zero and attached to a spend grant, and the cap sum
  fits u64; any-budget flag exact. A whole-validate harness
  was still in symbolic execution at a 240 s timeout here.

## What is not proven (honest bounds)

- Host-pattern matching is now proven at the byte core
  (KANI-02 below, bounded host length); other string-heavy paths
  (human-readable text, pattern validation) stay unit-tested.
  Kani's string support plus this VM's 6 GiB limit make
  unstubbed versions theatre or OOM: the first unstubbed
  authorize harness generated 36,680 VCCs and CBMC was
  OOM-killed; spend-level two-call composition OOM-killed
  repeatedly through spend_as String/Vec machinery. That is
  why the accounting core was extracted into pure `debit()`.
- Stubs are named in each harness; the property proven is
  exactly what remains after the stub. Composition argument:
  authorize gates (proven) + matching (unit-tested) +
  accounting core (proven) + spend boundary/duplicate
  (proven) + wrapper checks (unit-tested).
- Widening bounds (symbolic caps at spend level, two live
  spend calls, unstubbed matching) is a memory question for a
  bigger machine or the Docker gate, not a logic question.

## Kill conditions for future harnesses

- A harness whose stub assumes the property being proven.
- Bounds so narrow that boundary cases fall outside them.
- Proof time/memory that cannot run in the gate; a proof
  nobody reruns is documentation, not verification.

## KANI-02 — reachability does not grant action (2026-12-19)

Dot's spec: hold the parsed host, action and grants fixed, vary
only reachability (`host_declared` landing territory), and require
a mutant that grants on reachability to fail. Two direct attempts
through real `authorize`/`host_declared` — symbolic timestamps,
then concrete two-bundle — both OOM-killed CBMC on this 6 GiB VM
(~435 s each) through String/Vec machinery. So the decision cores
were extracted exactly like `debit`/`check_budgets`:

- `grant_chunk(facts)` — first chunk where action AND host both
  match; `matching_chunk` computes per-chunk facts and delegates.
- `any_declared(host_matched)` — any host match, action-blind;
  `host_declared` delegates.
- `host_matches_bytes(pattern, host)` — allocation-free byte core;
  `host_matches` delegates. (Also removes two `to_ascii_lowercase`
  allocations per match and a possible char-boundary panic on
  non-ASCII hosts.)

Harnesses (both `-Z stubbing`, though neither stubs):

```sh
cargo kani -Z stubbing --harness reachability_does_not_grant_action
cargo kani -Z stubbing --harness host_matches_bytes_exact_and_wildcard
```

- `reachability_does_not_grant_action` — all symbolic fact combos,
  three chunks: a grant needs a chunk granting the action on a
  matching host; declared territory with no action grant anywhere
  grants nothing; concrete declared-but-ungranted controls pin the
  case. Verification ~2–3 s here.
- `host_matches_bytes_exact_and_wildcard` — symbolic hosts
  (length ≤ 13): wildcard match implies non-empty extra label, dot
  guard, case-insensitive suffix; exact match implies
  case-insensitive equality. Concrete table pins `xa.example`
  (no match) and empty label (no match). Verification 22–55 s
  here depending on VM load — the slowest harness; bound the host
  length if gate time matters.

Composition, stated plainly: wrappers compute facts with action
string equality (unit-tested, incl. a Bundle-level
declared-but-ungranted pin) and `host_matches_bytes` (proven
above); approval/expiry/known-action gates are proven symbolically
by `authorize_gates_are_fail_closed`. What remains unit-tested:
fact computation in the wrappers and string-heavy paths
(human-readable text, pattern validation).

## Mutant positive controls (2026-12-19)

Every harness now has a mutant it must catch (exit 1, assertion
FAILURE), run against the post-KANI-02 `bundle.rs`
(sha256 `efc1af8f…`), file restored and hash-verified after each:

| Harness | Mutant | Caught |
|---|---|---|
| debit_core_caps_exactness_and_rejection | chunk cap +1 | yes |
| check_budgets_rules_exact | zero cap allowed | yes |
| spend_amount_boundary_full_width | both caps +1 (1001 slips) | yes |
| spend_duplicate_id_rejected | duplicate-id guard disabled | yes |
| authorize_gates_are_fail_closed | expiry gate disabled | yes |
| reachability_does_not_grant_action | grant ignores action | yes |
| reachability_does_not_grant_action | any_declared always true | yes |
| host_matches_bytes_exact_and_wildcard | wildcard dot guard removed | yes |

Clean rerun after the refactor: 7/7 harnesses exit 0 (total
verification ~53 s), native 454 passed + 2 ignored, supervisor
6/6, clippy clean, bundle unit tests 11/11. A normal hosted
Docker pass still does not verify Kani proofs — that needs an
explicit Kani job or stays local evidence with these controls.

## KANI-03: the maximum-loss floor (2026-12-22)

`native/src/tradecore/floor.rs`, kani-verifier 0.68.0, 4 CPUs, 15 GiB:

```sh
cd native && cargo kani --bin nexus --harness tradecore::floor::proofs
```

| Harness | Claim | Result |
|---|---|---|
| `allowed_buy_keeps_the_floor_64_bit` | if `buy_allowed` says yes, spending anything up to the promised amounts leaves at least the floor, for all amounts of 64 bits | proven, 53 s |
| `refuses_only_what_does_not_fit` | it says no only to what does not fit, for all amounts of 64 bits | proven, 1.4 s |
| `a_rule_without_exit_costs_breaks_the_floor` | control: with the exit costs left out, Kani must find a broken floor | found, 0.2 s |
| `allowed_buy_keeps_the_floor` | the first claim at full 128 bits | **not proven**: stopped after 13 minutes with cadical and with kissat, no answer either way |

Second control: with the line that subtracts the exit costs removed from
`buy_allowed` itself, `allowed_buy_keeps_the_floor_64_bit` failed in 1 s on its
assertion. The line was put back.

This covers `buy_allowed` and nothing else. It does not cover the code that works
out cash, charges and exit costs and passes them in, the order of events, or a
charge that the table does not know. Those have ordinary tests. The hosted gate
does not run Kani.
