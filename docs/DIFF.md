# Stable diffs (`discover` with `"delta": true`)

After the first discover, the agent does not need the whole page again —
only what changed. Delta discover diffs by **element identity**, not
array position, so reordering or inserting elements does not mark the
page changed, and refs stay stable for unchanged elements.

## Identity (browser node token, DIFF-03)
- Discover assigns every DOM node a stable token from a WeakMap in
  the isolated world (page code cannot see it; tokens never reach
  the client). Same node, same token, across discovers in one
  document; a replacement node is a new WeakMap key and gets a new
  token. Navigation destroys the world, so tokens reset with the
  document — the same boundary as the snapshot reset.
- A token row matches only the same token: field edits arrive as
  `changed` on the same ref (including id-less label edits), a
  moved node keeps its ref, a replaced node is `added` with a new
  ref and the old ref is `removed`. Identical-field twins can no
  longer be rebound by field match.
- Rows without a token (token-less inputs) keep the heuristic base
  (id, else tag+type+role+label) with two-pass matching. A row
  whose token goes missing falls back to remove+add, never to a
  guessed match.
- Honest limit: identity is DOM-node identity. Mutating only
  unobserved app state on the same node (in-place repurposing with
  identical observed fields) is invisible to any DOM identity,
  token or `backendNodeId` alike; the ref follows the node, and
  the patch honestly reports 0/0/0.

## Patch shape (full / compact)
```json
{"epoch":3,"count":20,"truncated":false,
 "delta":{"document":7,"base":2,"revision":3,
   "added":[<full element rows with ref>],
   "changed":[[<ref>,{"disabled":true}]],
   "removed":[<ref>],
   "order":[<every ref in new order>],
   "page":{"url":"...","title":"...","focus":"e16"},
   "untrusted":true}}
```
- `base: null` = reset (first delta, scope change, navigation):
  `added` holds every element; replace your view.
- `order` (DIFF-03) holds every ref in new document order, present
  only when applying added/changed/removed alone would rebuild the
  wrong order (pure reorder, insert-in-middle). Rebuild: drop
  `removed`, merge `changed`, insert `added`, then order by
  `order` when present, else previous order minus removed plus
  added in patch order. Append-at-end omits `order` and pays no
  bytes. Minimal move ops are a later optimisation; exact rebuild
  comes first.
- `page` carries only changed keys (url/title/focus); omitted when
  nothing page-level changed. `focus: null` means nothing focused.
- `changed` merge is **assignment**, null included (DIFF-NULL-01,
  agent25/agent42): rows carry explicit nulls (`id`/`type`), so a
  patch `{"id": null}` sets the field to null — it does not delete
  the key. Delete-merge clients rebuild a view missing keys the
  full row still has. A field disappearing from the row schema
  entirely is also encoded as null today; a distinct deletion
  encoding is parked until a schema field actually disappears.
- Removed refs must be dropped. A ref is a handle, never authority:
  acting on it still checks epoch and DOM connectedness, and a detached
  element fails closed with `STALE_REF`. Since REF-REVALIDATE-01 the
  act-time check also re-reads the element's observed fields and
  fails closed with `REF_CHANGED` when they differ from the fields
  the ref was issued with (see below).

## Terse (`--terse`)
`{"c":count,"d":document,"b":base,"r":revision,"a":[added tuples],
"h":[[ref,{field:val}]],"x":[removed refs],"p":{"u":url,"t":title,"f":focus}}`
Empty `a`/`h`/`x`/`p` omitted; `b` absent means reset. Added tuples use
the discover tuple format from docs/TERSE.md. Page-derived text stays
untrusted by protocol definition.

## Measured (DIFF-01, local 20-element form, terse, VM)
- Full discover: 850B, median 2.13ms
- Delta unchanged: 56B (6.6% of full), median 2.57ms
- Delta small change (1 row added + title): 146B (17%)
- Delta pure reorder: 0 added/changed/removed
Raw: reports/baseline-logs/diff-01.json (in the working copy).

## DIFF-02 (2026-12-18): per-case bars, duplicate-id fix
- The 5% byte bar is per-case, never universal: append, reorder,
  one-row edit and full navigation are reported separately
  (50-item fixture, `reports/diff50-proof.py`).
- Duplicate ids (invalid HTML, common in the wild) used to make refs
  follow the slot: reordering two `id="dup"` nodes silently moved
  ref(Alpha) onto Beta with phantom `changed` entries. Matching is
  now two-pass -- exact-field match within the identity base first,
  then same-base field change -- so the ref follows the labelled
  node. Still a heuristic: true node identity needs
  `backendDOMNodeId`, and two fully identical twins remain
  indistinguishable by construction.
- Full navigation resets (`base: null`) and never reuses an old
  document's ref numbers; acting on an old ref fails `STALE_REF`.

## DIFF-03 (2026-12-18): node-token identity + explicit order
- RED first: identical twins (same observed fields, different
  nodes) swapped by DOM move kept refs by slot under field
  matching (`["e1","e2"]` instead of node-following `["e2","e1"]`),
  replacement silently reused refs, and a reorder patch rebuilt
  the wrong order. Raw: reports/baseline-logs/diff-03-red.log.
- Fix: WeakMap node tokens (above) + explicit `order`. Unit tests
  prove canonical-JSON byte-exact rebuild for reorder,
  insert-at-top, append, twin swap and twin replacement.
- Live Chrome (`reports/diff03-proof.py`, raw
  baseline-logs/diff-03.json): full 6136B; one-row edit 322B
  (5.25%, no order field); reverse-reorder 605B (order 362B,
  rebuild exact — correctness now pays bytes the old 288B patch
  saved by leaving client order stale); append-in-middle 717B
  (order emitted; the old 391B append left the new row after the
  controls in client order). Twins: swap then click old ref hits
  app row A; replace then click old ref fails `STALE_REF`.
- Cost: unchanged-delta median 3.98ms vs 4.17ms pre-fix (n=30,
  token overhead unmeasurable). Bulk-identity spike
  (`reports/diff03-snapshot-spike.mjs`): `DOMSnapshot` 2.3ms/
  9773B and AX tree 6.04ms/64700B at 50 items, correlation
  excluded — either alone exceeds a +15% latency budget over the
  ~4ms discover, before mapping snapshot nodes back to rows.
  Tokens need no extra CDP call and no experimental domain.
- Envelope trimming stays deferred until this correctness holds
  under independent rerun.

## REF-REVALIDATE-01 (2026-12-18): a ref is not an approved action
- Dot's boundary, sharpened: node identity (DIFF-03) proves *which*
  node a ref points at; it does not prove the node still is what the
  agent approved. Before this change, act-time checks were epoch +
  connectedness only, so a button whose label changed `Pay A` ->
  `Delete A` after discover still accepted the old ref with no
  re-observation in between (RED: click dispatched, exit 1 proof).
- Fix: every ref remembers the observed fields it was issued with
  (tag, type, role, id, label, disabled, plus internal href /
  formaction which never reach the client row). At act time the
  engine re-reads those fields from the live node in the same CDP
  call that used to check connectedness alone, and fails closed
  with `REF_CHANGED` (details: `changed` field names plus sanitised
  `previous`/`current` values) when any differ. Recovery is
  re-discover (which re-issues the ref with fresh fields), then act
  on what you now see. Browse-issued refs skip role/label (semantic
  capture extracts those differently) and mirror browse's
  sensitive-input blanking, so no false-positive loop.
- Live Chrome (`reports/refreval-proof.py`, exit 0): unchanged click
  hits; label mutation without delta -> `REF_CHANGED [label]`, no
  dispatch; re-observe -> click hits the new label; href swap ->
  `REF_CHANGED [href]` with resolved sanitised destinations, no
  navigation; disabled flip -> `REF_CHANGED`. Click latency median
  16.51ms -> 16.61ms (n=30, noise; same CDP call count).
- Honest residual: in-place repurposing with identical observed
  fields (only unobserved app state changes) is still invisible —
  delta 0/0/0 and the click hits the repurposed row, live-verified.
  Field revalidation verifies the *observed* element, not app
  intent. Consequential actions (spend is already a separate capped
  op; submit/send/delete clicks are not) must not be marked safe on
  ref stability alone: they need intent binding above this layer
  (approved action descriptor checked against a fresh observation,
  or a guarded confirm step), which is the next design step, not
  claimed here. LIS move ops stay parked until correctness holds
  under independent rerun.
