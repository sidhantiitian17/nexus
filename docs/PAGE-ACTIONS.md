# Page actions: select, dates, upload, drag, scroll

Real forms need more than `click`, `fill` and `press`. These ops check the control before they touch it and read
the page back afterwards. The answer is a confirmed effect, or a refusal that says why.

| Op | Example | Confirmed by |
|---|---|---|
| `select` | `{"op":"select","target":"e4","label":"Pune"}` or `"value":"pun"`; a list for a multiple choice | the options that are chosen after the page's own handlers ran |
| `fill` on `date`, `time`, `datetime-local`, `month`, `week`, `range`, `color` | `{"op":"fill","target":"#d","value":"2026-12-24"}` | the value that the field holds afterwards |
| `upload` | `{"op":"upload","target":"#cv","file":"cv"}`; a list for several files | file names and sizes that the page received |
| `drag` | `{"op":"drag","target":"e2","to":"#bin"}` or `"by":{"x":150,"y":0}` | a drop that the page took, and a change of order, place, value or target |
| `scroll` | `{"op":"scroll","target":"#terms"}`, `"to":"bottom"`, `"by":{"y":600}` | the position; `atEnd` is read after the page had a frame to load more |

They work on JSONL, in replay (checked before the first step), in api-spec flows, on MCP and in the terminal.
The remote bridge has all but `upload`. `discover` also lists menu entries, tabs, switches, `summary` and
draggable things, so a hand-made dropdown is a `click` on it and a `click` on its entry.

## Refusals

| Code | Meaning | Did anything happen? |
|---|---|---|
| `WRONG_CONTROL` | another op fits this control, see `details.useOp` | no |
| `TARGET_NOT_USABLE` | disabled, hidden, covered, out of view, or not scrollable | no |
| `OPTION_NOT_AVAILABLE` | not found, ambiguous, disabled, or one choice only; `details.options` lists up to 50 | no |
| `INVALID_FIELD_VALUE` | `details.reason` is `format`, `below_min`, `above_max` or `step`; `expected` and `allowed` say what fits | no |
| `UPLOAD_NOT_APPROVED` | no approved permission names this file for this page | no, nothing was read |
| `UPLOAD_FILE_CHANGED` | the file is gone, too large, or not the one that was signed | no |
| `EFFECT_NOT_CONFIRMED` | carried out, but the page does not show it; look before trying again | unknown |

`fill` on a dropdown, file field, checkbox or button used to end in `ASSERTION_FAILED`; it is now `WRONG_CONTROL`.

## Permission

`select`, `upload`, `drag` and `scroll` are words of their own in a chunk's `actions`. A permission for `click` and
`fill` does not include them. What the page sends because of them is stopped like after a click unless `sends`
names its path ([BUNDLE.md](BUNDLE.md)). In a replay all but `scroll` count as effects that must not repeat.

Uploads need the exact file in the permission:

```json
{"title":"Form","sites":["https://jobs.example.com"],"actions":["navigate","discover","upload","click"],
 "sends":["/apply"],
 "files":[{"name":"cv","path":"/home/me/cv.pdf","sha256":"<64 hex digits, from sha256sum>"}]}
```

- The person sees path and hash before signing. The agent can say only the name; a path is refused.
- `sites` must be exact origins, and the file is offered on that chunk's sites only.
- Nexus reads the file once, compares the hash and gives the page a private copy. A file that changes later changes
  nothing. Copies go when the session ends or is reset. Limit: 100 MB a file, 16 files a chunk.
- Without `--bundle` there is no upload, not even to this machine.

## Limits

- Choice and date events are made by script, as other browser tools do (`isTrusted` is false). A page that insists
  on trusted ones ignores them, and the answer is `EFFECT_NOT_CONFIRMED`.
- A drag is one straight move of the mouse. A click that Chrome adds at its end is kept from the page, so `drag` is
  no way around a missing `click`. A handler that the page put on `window` before the drag still sees it.
- What a drag changes inside a canvas cannot be seen; it is reported as not confirmed.
- Both ends of a drag must fit on the screen together.
- Once a page has a file, `sends` of the whole permission decides where it may go, not of the one chunk. A request
  by GET is not stopped.
- If Nexus is killed, the private copies stay in the temp folder (`nexus-upload-*`, readable by this user only).
- A field that is hidden behind a styled upload button can be used; other hidden controls cannot.

Timing, exploratory (23 Dec 2026, release build, one Chrome 159, small local page, 4 shared cores, n=60, p50/p95 ms):
date `fill` 3.9/8.5, `select` 3.2/5.6, `scroll` 33/35 (two frames are waited for), `drag` 167/168; text `fill` 1.6/5.4.

Tests: `native/src/engine/page_action_tests.rs`, real Chrome and a made-up local page.
