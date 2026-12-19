# Website-to-API compiler (`nexus api-spec`)

Discover snapshot + recorded flow se typed API spec banta hai, jo existing
parameterized replay se chalta hai. Koi naya execution path nahi.

```bash
nexus api-spec input.json --emit-replay search.jsonl [--check-params '{"query":"x","age":42}']
nexus replay search.jsonl --compact --params '{"url":"...","query":"alpha-42","age":42}'
```

Input: `{name, url, discover:{elements:[...]}, flow:[steps], params?:{...}}`
Output spec: `{version, name, url, params:[{name,type,required,description}],
returns:[{target,mode,verified}], replay:[steps]}`

Rules (fail-closed):
- Param type fill target ke element type se infer hota hai
  (number/email/boolean/date/secret/string); declared type override kar sakta hai.
- `fill/click/press` target discover snapshot mein hona lazmi; refs (`e3`)
  stable `#id` mein rewrite hote hain (refs har epoch rotate hote hain).
- `extract/wait/assert` non-interactive node par ho sakte hain — returns mein
  `verified:false` mark hota hai.
- Disabled target par fill/click reject; unused declared param reject;
  flow op allowlist: navigate/discover/fill/click/press/extract/wait/assert.
- `--check-params` caller params ko spec types ke against validate karta hai.

Measured (local fixture, VM, 2026-12-18): raw discover 609 B, spec 968 B
(ek baar ka kharcha), compile 2.96 ms, replay median 2163 ms cold
(Chrome launch samet), 3 alag params par 3 sahi results.

## Multi-page flows (APISPEC-02, 2026-12-18)

Flow mein `discover` step ke saath `snapshot:{elements:[...]}` dene se page
transition mark hota hai. Uske baad ke targets sirf us page ke snapshot se
verify hote hain — pichle page ka ref/`#id` stale maana jaakar reject hota hai
(pehle page-2 ka ref chup-chaap page-1 ke element par misbind ho sakta tha).
Snapshot compile-time evidence hai, replay mein strip ho jata hai (plain
`discover` chalta hai). Spec mein `pages` count aur har return mein
`page` (0-based) + `verified` (target us page ke discover mein tha ya nahi)
aata hai. Snapshot sirf `discover` step par allowed hai; malformed snapshot
fail-closed reject.

Measured (2-page local fixture, VM, non-root, 2026-12-18): compile 2.7 ms,
spec 1140 B, replay median 2226 ms cold (Chrome launch samet), 3 alag
param sets par 3 sahi `FINAL:<query>:<code>` results, stale page-1 target
compile par reject (rc=2). Raw: reports/baseline-logs/apispec-02.json,
script reports/apispec2-proof.py.
