# ADBLOCK-01 — built-in ad/tracker network blocking

Brave-inspired, Nexus-sized. Credit: Brave's adblock-rust engine and
the EasyList model showed the shape; no Brave/EasyList code or lists
are used (see rejection measurements below).

## What it does

- Network-only blocking in the existing Fetch interception path
  (`cdp::answer_paused`), bundle and non-bundle mode alike.
  Every request is already paused there for the rule on what a page
  may send ([BUNDLE.md](BUNDLE.md)); the matcher runs on that pause.
- Curated rules in `native/src/adblock.rs`: ~85 ad/tracker host
  suffixes + 13 path patterns. User rules via `NEXUS_ADBLOCK_RULES`
  (one per line, `||host^` or `/path/`).
- **No cosmetic filtering, by design.** A rule can stop a request;
  it can never hide a DOM element, so discover can never be lied to
  about a real control.
- Main-frame documents are never blocked (the agent/user chose to
  navigate there). Subframe documents and all subresource types can
  be. `data:`/`blob:`/`about:` never blocked.
- Default ON. Opt-out: `NEXUS_ADBLOCK=off`.
- Blocked count surfaces as `fetchBlocked.adblock` in bundle status;
  a blocked ad never fails the running op (counted apart from
  territory egress).

## Why not Brave's adblock-rust crate (measured 2026-12-22)

- 79 crates in its dependency tree; Nexus ships ~9 direct deps.
- Stripped probe binary 3.4 MB (+~30% on the 10.3 MB Nexus binary).
- Does not compile out of the box today: rmp 0.8.15 breaks
  rmp-serde 0.15.5; needs a pin.
- Decisive: the engine ships **no filter lists**. Brave/EasyList
  lists are a separate licensing + update-mechanism problem.
- Its matcher is fast (0.33–0.37 µs/check at 5,003 rules) — the
  idea is right, the packaging is wrong for a negligible-cost
  single binary. Revisit if list licensing/update is ever solved.

## Benchmark (loopback fixture, real Chrome 159, nobody, VM 1.5 CPU)

Fixture: 5 real controls, 10 legit subresources, 20 ad subresources
(40 ms server delay, 50 KB body each). Proof
`reports/adblock-proof.py`, raw `reports/baseline-logs/adblock-01.log`.

- RED (old binary 63468c02…): ad hits 20/20, RESULT 11/12.
- GREEN (d0d812f9…): ad hits 0/20, legit 10/10, all 5 controls in
  discover, opt-out restores ad hits 20/20. RESULT 12/12, two runs.
- Warm navigate, ads page: 192 ms → 56 ms median (−136 ms, −71%).
- Warm navigate, clean page (11 requests): 31 ms → 50 ms median
  (+19 ms interception tax; every request pauses at Fetch).
- Cold navigate+exit median saved 33–139 ms across runs (noisy VM).
- Bytes avoided on fixture: 20 × 50 KB = 1 MB per page load.
- Token effect: discover/extract output unchanged (no cosmetic
  filtering) — savings are time/bytes/CPU, not tokens. Honest.

## Honest limits

- Curated list is small vs EasyList's tens of thousands of rules;
  first-party ads and unlisted trackers pass.
- Path rules can false-positive on a site that legitimately serves
  content under `/ads/`; opt-out and user rules are the escape.
- Clean pages pay the interception tax (~1.7 ms/request measured
  cold, +19 ms warm on the 11-request fixture). That
  price belongs to the send rule and is paid with adblock off too.
- Release gate remains FAIL/NO-GO; /180 score not re-measured.

## ADBLOCK-02 — Brave-style patterns, (2026-12-22)

Direction from the owner: adopt Brave's blocking *pattern*, modified our
way, without affecting speed. Credit to Brave/EasyList for the
filter syntax model; parser, matcher and list are Nexus's own —
no Brave/EasyList code or lists copied.

- Rules now parse Brave-style syntax: `||host^`, `||host/path`,
  `/path` with `*`/`^`, `|anchored`, `@@` exceptions (win over
  blocks), `$third-party`/`$~third-party`, resource types
  (`$script,image`, `$~image`), `$domain=a|~b`. Unknown options
  drop the rule; cosmetic `##` rules are ignored by design.
- Coverage: 148 built-in rules (117 host, 27 path, 4 exceptions),
  up from ~98. Generic tracker paths (`/track/`, `/pixel/`, ...)
  are `$third-party`-scoped so a site's own paths keep working.
  Page host comes from the Referer header (host only, never
  stored/logged); unknown party never satisfies a positive option.
- Speed, matcher: pure host rules in a hash set probed by host
  suffix, hand-split URL, no per-rule allocation. Measured
  597 ns/check (release, 200k mixed checks, VM 1.5 CPU).
- Interception: every request is paused in every mode, because a
  page may not send anything without a permission
  ([BUNDLE.md](BUNDLE.md)) and that rule has to see each request.
  The matcher runs on the same pause. An earlier version paused
  only likely ads through a list of Fetch patterns; it cannot be
  used beside the send rule and was removed on 2026-12-24.
- Proof `reports/adblock-pattern-proof.py`: RED on ADBLOCK-01
  binary 15/19 (exception/third-party/type/expanded paths fail,
  clean tax +11..+38 ms median across runs), GREEN 19/19 twice —
  ad hits 0, legit 10/10, third-party tracker blocked,
  first-party `/track/` passes, `@@` exception passes, `$script`
  blocks script and spares image, 5/5 controls in discover,
  main document never blocked, opt-out restores ads.
- Benchmark (warm navigate median, loopback, Chrome 159, nobody):
  ad page on 78–80 ms vs off 162–171 ms (saved ~82–93 ms). The
  clean-page numbers of that day used the removed pattern list and
  no longer apply; the cost of pausing every request is in
  BUNDLE.md.
- Honest limits: list still far smaller than EasyList;
  first-party/unlisted ads pass; Referer absent => `$third-party`
  rules do not apply; release gate FAIL/NO-GO,
  /180 not re-measured.
