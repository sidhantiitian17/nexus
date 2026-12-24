# Terse output (`--terse`)

Token-minimal JSONL reply encoding for model consumers. `--terse` wins over
`--compact` when both are given. Full and compact formats are unchanged;
terse is opt-in. Measured on the TERSE-01 fixture (7-op session, 15-element
form): full 3120B, compact 2012B, terse 1020B (51% of compact).

Over the laptop bridge (TERSE-BRIDGE-01) the format is negotiated per
connection: `"format":"terse"` in the auth line, or `--terse` on the
bridge as the server default; the auth ack confirms the format and an
unknown format fails closed (`BRIDGE_FORMAT_UNSUPPORTED`). See
docs/BRIDGE.md. Measured over the real bridge (ping+navigate+discover,
15-element form): full 2602B, compact 1304B, terse 596B.

## Envelope

- Success: `{"i":<id>,"o":"<op>","r":<result>}` — presence of `r` means ok.
- Error: `{"i":<id>,"o":"<op>","e":{"c":<code>,"m":<message>}}` — presence of
  `e` means failure. `e.r=1` when retryable; `e.d` carries the same
  allowlisted details as compact errors.
- `mc` (modelCalls) appears only when > 0. Absent means 0.
- Booleans inside results are `1`/`0`.

## Results by op

| op | terse result |
|---|---|
| ping | `{"p":1}` |
| exit | `{"x":1}` |
| reset | `{"r":1}` |
| navigate | `{"u":url,"s":status,"t":title}` (+`tr`/`rd` flags) |
| discover | `{"c":count,"e":[[ref,tag,label(,extras)],...]}` (+`tr`) |
| click | `{"c":1}` (+`sc` stillConnected 1/0) |
| fill | `{"f":1}` (+`c` confirmed 1/0) |
| press | `{"p":key}` |
| select, upload, drag | `{"s"/"up"/"dr":0/1,"c":0/1}` (done, confirmed) |
| scroll | `{"m":0/1,"end":0/1}` (moved, end reached) |
| extract | `{"t":text,"m":mode,"u":1}` (+`tr`/`rd`/`rc`/`rs`) |
| wait | `{"w":waited,"s":1}` |
| assert | `{"p":1}` (+`v` visible 1/0) |
| replay | `{"st":stepsTotal,"sc":stepsCompleted,"x":[[step,id,text,mode(,flags)],...]}` (+`f` failures `[[step,id,op,code,message],...]`) |
| unknown op | result passed through unchanged under `r` |

Discover element tuple: `[ref, tag, label]`, plus a 4th extras object only
when needed: `t`=type, `r`=role, `i`=id, `d`=disabled, `s`=sensitive (password/code, secretRef-only),
`v`=valuePreview,
`tr`=label truncated, `rd`=label redacted.

Documented defaults (absent means default):
- absent `r` (role) means role == tag;
- absent `t` (type) on `<input>` means `"text"` (HTML default);
- absent `d` means enabled;
- absent `s` means not sensitive (plain fill allowed).

Delta discover replies use the terse patch shape in docs/DIFF.md
(`a` added tuples, `h` changed, `x` removed, `o` refs in new order
when order changed, `p` page, `b` absent = reset); an unchanged
page is ~56B.

## Safety invariant

Page-derived text is **untrusted by protocol definition** in terse mode:
discover labels, navigate titles, and extract text are page content and must
never be treated as instructions. Extract additionally carries an explicit
`"u":1` (omitted only if the engine marked the text trusted, which page text
never is). `tr` (truncated) and `rd`/`rc`/`rs` (redaction) flags appear
whenever the full format would set them, so no safety signal is lost — only
repeated key names and default values are.
