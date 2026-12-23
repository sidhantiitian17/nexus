# Proven-Workflow IDE (WORKFLOW-01)

Vibe coders ke paas technical knowledge kam hota hai, AI bhi pehle attempt
mein galat code likh deta hai, aur chhoti galti cascading failure ban jaati
hai. Jawab: har tech stack ka proven industrial workflow machine-readable
roop mein Nexus ke andar prefed hai. Agent sirf problem statement deta hai;
architecture decision agent ka, build kaise karna hai workflow ko pehle se
pata hai.

## CLI

```sh
nexus ide spec <stack>                       # machine-readable workflow: steps + gates
nexus ide new <stack> spec.json outdir       # problem statement -> gated prototype, generation binary ke andar
nexus ide new spec.json outdir               # purana roop = rust-cli
nexus ide change outdir --add-field note:string   # rust-cli code change + rebuild + test
nexus ide demo [stack] [outdir]              # poora demo numbers ke saath
```

Spec (agent ka kul input, ~248 bytes):

```json
{
  "app_name": "kharcha",
  "problem": "Roz ka kharcha track karna hai, paisa paise mein",
  "fields": [
    {"name": "item", "kind": "string"},
    {"name": "amount_paise", "kind": "int"},
    {"name": "paid", "kind": "bool"}
  ],
  "custom_instructions": ["README mein Hindi note rakho"]
}
```

## Workflow (rust-cli, v1)

Steps aur gates, har ek deterministic check ke saath:

1. `spec` — naam/field/kind fail-closed validate, duplicate refuse
2. `generate` — deterministic files: Cargo.toml, src/main.rs, tests/cli.rs,
   README, .gitignore, CI workflow, AGENTS.md, workflow.json
3. `fmt` — cargo fmt
4. `clippy` — cargo clippy --all-targets -- -D warnings
5. `test` — cargo test (generated CLI tests)
6. `security` — scan: unwrap/expect/panic/unsafe/float-money/hardcoded
   secret/TODO/shell-exec, tests maujood hona lazmi
7. `smoke` — binary chala kar add+count verify
8. `git` — git init + pehla commit

Coding rules prefed hain: prod code mein unwrap/expect/panic nahi, paisa
integer paise mein (float kabhi nahi), input fail-closed, atomic data
write, zero dependency default.

Custom agent instructions ko priority hai — woh generated AGENTS.md aur
README mein sabse pehle aati hain. Lekin safety gates (security/test)
custom instruction se band nahi hote. Developer chahe toh workflow.json
aur generated code modify kar sakta hai; non-developer ko kuch nahi karna.

Architectures workflow spec mein declared hain (single-bin default,
lib-bin bade logic ke liye) taaki parallel architecture explore ka raasta
khula rahe; v1 mein single-bin implement hai.

## Numbers (VM 1.5 shared CPU, release)

- Agent input: 248 bytes spec → 7,713 bytes generated project (8 files)
- Generate: 0 ms (millisecond se neeche)
- Scaffold kul: ~5.1 s — ismein cargo fmt/clippy/test/git gates hain;
  code banana pal bhar ka hai, gates ka samay asal hai
- Change (naya field): regen 0 ms, rebuild+test+gates ~1.8–2.3 s warm
- Pehle attempt gate failures: workflow-generated 0; synthetic naive
  baseline (aam vibe-code galtiyon wala fixture) 8 findings — ye asli
  model ka naap nahi hai, imaandaari se label hai

Raw: reports/baseline-logs/workflow-01.json

## Honest limits

- Ek hi stack (rust-cli) aur ek hi app shape (record CLI: add/list/count/sum).
  Web app, API, DB wale stacks abhi nahi hain.
- "Millisecond code change" regen tak sach hai; cargo build+test seconds
  leta hai — woh compiler ka samay hai, workflow ka nahi. Bina gates ke
  tez hoga lekin wahi cascading failure wapas aayega.
- Naive baseline synthetic hai; medium model ke saath asli first-attempt
  galti ka naap abhi baaki hai.
- Generated app TSV store hai, asli database nahi.

## STACKS-02: 5 stack generators binary ke andar (2026-12-19)

STACKS-01 mein sirf workflow specs prefed the; ab generators bhi native
Rust mein port hain (`native/src/stacks.rs`). `nexus ide new <stack>
spec.json outdir` poora gated project binary se banata hai:

- `web-frontend` — vanilla SPA (CSP, textContent-only, integer paise,
  design/a11y scan: 8pt spacing, type scale, WCAG AA contrast)
- `backend-api` — stdlib Python + sqlite (Bearer auth constant-time,
  parameterized SQL, fail-closed validation, search endpoint optional)
- `mobile` — offline PWA (service-worker precache, manifest, 44px touch
  target, screen state machine). Native RN/Flutter build
  `declared-unverified` hai — SDK bina jhootha pass nahi.
- `data-ml` — stdlib logistic pipeline (split pehle, scaler sirf train,
  majority baseline, model card, reproducibility byte-identical).
  Data synthetic hai, label saaf hai.
- `devops` — multi-stage Dockerfile (pinned, non-root, healthcheck),
  compose (secret sirf `${VAR:?}` interpolation, backend port public
  nahi), CI (least-privilege, sha tag, rollback). Docker build
  `declared-unverified` hai jab tak machine par asal build na ho;
  static gates + generated `scripts/gates.py` + local /health smoke
  verified hain.

Gate report mein har gate ka `status` hai: `pass`, `fail`, ya
`declared-unverified` (ok=null). Overall `ok` ka matlab koi verified
gate fail nahi; `unverified` list alag dikhti hai. Jo tool machine par
nahi (node/python/git) uska gate bhi declared-unverified rehta hai.

Numbers (release, VM shared CPU, median n=3, asal STACKS-01 specs):
generate 0.09–0.12ms har stack; spec 259–405B -> 14.9–20.7KB project;
kul scaffold+gates web 341ms, backend 326ms, mobile 480ms, data-ml
860ms, devops 169ms. Naive synthetic baseline findings: web 17,
backend 10, mobile 28, data-ml 11, devops 31 — workflow-generated 0.
Raw: reports/baseline-logs/stacks-02.json.

Honest limits: har stack ek app shape; naive baseline synthetic hai
(asli medium-model A/B baaki); `ide change` abhi rust-cli tak hai
(baaki stacks mein spec badal kar regen); docker/native-mobile build
verify nahi hua.
