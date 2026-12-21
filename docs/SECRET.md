# Secret-blind credential provisioning (SECRET-01)

The agent should be able to log in without ever seeing the
password. A human provisions each secret once, bound to an exact
host; the agent names it by id and the engine resolves the value
internally at fill time.

## Provisioning (human, terminal)

```sh
nexus secret put --id bank-login --host bank.example.com   # value read from stdin
nexus secret list                                          # metadata only
nexus secret remove --id bank-login
```

The value is read from stdin only — never argv, which is visible
in process listings. No command prints a value back; `list` shows
id/host/field/created only.

## Agent use

```json
{"op":"fill","selector":"#pw","secretRef":"bank-login"}
```

`fill` takes either `value` (agent-known text) or `secretRef`,
never both. The reply is `{"filled":true,"confirmed":true,
"secretRef":"bank-login","length":N}` — length only, never the
value.

## Fail-closed rules

- **Exact host binding.** The secret fills only when the live
  main-frame host equals the bound host. Subdomains do not match.
  The binding is checked against the tracked host before Chrome
  launches and again against the live-refreshed host at the
  dispatch boundary (a JS navigation between the two checks
  re-verifies, and a document change fails as STALE_REF).
- **Plain fill never touches sensitive fields.** A plain
  `value` fill into a password/one-time-code field refuses with
  `PLAIN_FILL_SENSITIVE_FIELD` before any text is inserted —
  credential fields are `secretRef`-only, so an agent-known
  value can never be typed into them.
- **Sensitive targets only.** The target must be a password or
  one-time-code field, checked in-page before any text is
  inserted. Filling a secret into a visible field would let a
  later `extract` read it back, so that refuses with
  SECRET_TARGET_NOT_SENSITIVE.
- **No value in any channel.** The value is inserted with
  `Input.insertText` and confirmed by length only; it is never
  passed as a JS argument, never appears in replies, errors
  (redacted), list output, or the audit log. Extract and value
  assertions on sensitive fields were already blocked.
- **Audit.** Every resolution attempt appends
  `{ts,id,host,outcome}` to `secrets/audit.jsonl` (0600).
  Outcomes: `filled`, `failed`, `rejected:<code>`.

## Storage

`$NEXUS_HOME/secrets/<id>.json`, file mode 0600 in a 0700
directory, symlink refused, corrupt entries fail closed. Ids are
`[a-z0-9-]{1,64}`; hosts are exact hostnames (no wildcards, no
ports, no paths).

## Honest boundaries

- At rest the value is plaintext in a 0600 file — the same
  protection class as the browser profile's own cookies.
  Encryption with a co-located key would be theatre; a real
  upgrade path is an OS keychain or a hardware-backed store.
- Once filled, the page can read its own field (that is how
  login forms work). The guarantee is that the agent and every
  Nexus output channel stay blind, and that the secret can only
  ever be delivered to its bound host's sensitive field.
- A same-label field repurposed in place is invisible to the
  sensitivity check if it remains a password field on the bound
  host (same boundary as DIFF-03).
- Secret fill composes with permission bundles: under `--bundle`
  the `fill` action must be granted for the host as usual, and
  Fetch interception (FETCH-01) keeps foreign documents from
  loading at all.

## Parallel mode (`nexus parallel`)

A parallel `fill` step may carry `secretRef` with the same
semantics and gates as single JSONL mode:

- **Pre-spawn validation.** Before creating a journal or spawning
  any worker, the parent validates every declared `secretRef`
  against the parent vault: valid id, exists (`SECRET_NOT_FOUND`),
  exact origin host binding (`SECRET_HOST_MISMATCH`), length >= 4
  (`SECRET_VALUE_TOO_SHORT`), no `value` + `secretRef` together,
  and bundle authorization for `fill` at the task origin.
  Refusals emit `details.nextStep` and leave no journal.
- **Scoped provisioning and teardown.** Only the secrets declared
  by a task are written into that task's isolated worker home
  (`secrets/`, 0700 dir, 0600 file, symlink-refusing atomic
  write) — never via argv, env, stdout, journal, or logs. Warm
  pre-spawned workers carry no secrets. Each worker is single-use
  and its `secrets/` directory and worker tree are removed on
  teardown, including after failure or kill.
- **Parent-side redaction.** On `run` and `resume` (gated and
  ungated, whether or not any task uses `secretRef`), the parent
  loads all parent-vault values via `values_for_redaction` (fail
  closed with `SECRET_STORE_CORRUPT` before spawning) into the
  engine's all-encodings `SecretRegistry` and redacts every
  worker-derived string (`stepResults`, errors, details,
  `nextStep`) before hashing, truncation/bounding, or emitting.
  The `secretRef` identifier itself is allowed in `stepResults`;
  the secret value never is.
