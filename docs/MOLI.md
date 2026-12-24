# Moli as the light engine

Status: experiment, off by default, Linux x86-64 only, tried on local made-up pages only (24 Dec 2026).

    scripts/get-moli.sh ~/.nexus/engine
    NEXUS_ENGINE=moli NEXUS_MOLI_PATH=~/.nexus/engine/moli nexus ...

Three ways to run a page: a learned task without any browser (docs/LANE.md), Moli for pages that need JavaScript, Chrome
for the rest. Moli is a separate program by others (github.com/lexmount/moli) that speaks Chrome's protocol.

## What Nexus adds

1. **What cannot be seen is not clicked.** Moli's hit test ignores `clip-path` and 3D turns. On Moli, Nexus refuses a click
   when the target or anything around it is clipped or turned that way, even where it would have been fine.
2. **An order is "sent" only when the engine says so.** Nexus drops a held request when the engine reports it cancelled, and
   reads the answer to every release. If the page had dropped it by then: `CONSENT_REQUEST_CANCELLED`, nothing was sent,
   and that approval is used up. This now holds for Chrome too.
3. **A sandbox** (`native/src/jail.rs`). Moli runs pages, network and disk in one process and has none. Landlock and seccomp
   let it read system libraries, fonts and certificates, write its own folder, and start nothing. Under a permission it can
   connect only to Nexus's network gate, and has no UDP.
4. **It says what it is.** By default Moli claims to be Chrome on Windows without automation. Nexus states name, system and
   automation as they are. Only the exact pinned file starts (SHA-256 checked on the file that is then run).

A machine without Landlock version 3 (Linux 6.2) or with another file gets Chrome, and `ping` says why
(`lightEngineRefused`). A first page over `NEXUS_MOLI_LIMIT_MB` (300) is opened again in Chrome; later pages stay and
report `lightEngineMb`. The limit is not 100, because Chrome needs over 300 MB for any page: at 100, a page that costs
110 MB here would cost 335 MB there.

## Numbers (one machine, release build, memory is PSS of all processes with Nexus)

| | Moli before | Moli now | Chrome 159 |
|---|---|---|---|
| Simple page | 81 MB | 80 MB | 324 MB |
| One more worker | +9 MB | +11 MB | +140 MB |
| 250 / 500 / 1000 / 4000 cards | 97 / 112 / 140 / 311 | 96 / 110 / 139 / 309 | 328 / 335 / 345 / 395 (earlier run) |
| Heaviest page | 376 MB | 375 MB | 453 MB (earlier run) |
| Start to first page | 71 ms | 255 ms | 269 ms |
| Open a page, p50 | 36 ms | 37 ms | 28 ms |
| Form task, p50 (30 of 30 right) | 129 to 143 ms | 146 ms | 117 ms, 150 ms on the later run |

The start is slower because the 120 MB file is checked each time.

## Tests

The whole Rust suite runs on both engines: 1553 pass on each before the fallback test was added, and the same 3 fail on the build machine (its git signing).
Where Moli differs, the test says so: its sliders do not follow a drag (refused, not claimed), it keeps no HTTP cache, a
clear field with a visible placeholder is left out of the default list, and a plain button is a darker grey, so white text
on it can be read out. `.localhost` names need a line in `/etc/hosts`. Of 19 ways for a script to send, none got past the
guard. A page that opens a popup by itself makes `navigate` time out.

The jail is tried from the inside with a control outside it: reading, listing and overwriting a person's file, `/etc/passwd`,
the parent's environment, other programs, local sockets, signals, other ports, UDP and listening all work outside and fail
inside. Eleven guards were switched off one at a time; nine were caught by a test. The other two (tracing and signals) are
each stopped by both kernel layers, so one alone changes nothing.

## Open

- No real site, no HTTPS and no login has been tried. The hosted gate does not run Moli, and its
  container forbids Landlock, so the jail's own test runs only outside it. It does check that Nexus then uses Chrome.
- The jail does not hide the network from Moli when no permission is active, nor protect one page's data from another's
  inside the engine.
- Other machines: the makers ship ARM, Mac and Windows files. The jail exists for Linux only.
- Licences: docs/MOLI-LICENSES.md.
