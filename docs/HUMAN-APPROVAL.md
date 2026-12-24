# Human approval

Only a person can approve. The agent works as the person's own user, so it can open a terminal, read
that user's files and type any code. The one thing it does not have is the person's password. So the
signing key belongs to root, and every approval is made with `sudo -k nexus ...`. The engine holds the
public key and can only check.

## Set up, once per machine

    sudo install -o root -g root -m 0755 nexus /usr/local/bin/nexus
    sudo -k nexus approve init

`init` makes `/etc/nexus/approver.key` (root, 0600) and `approver.pub` (root, 0644), an Ed25519 pair.
It never overwrites a key and never prints the private one.

## Approve

| Command | What it approves |
| --- | --- |
| `sudo -k nexus approve run <plan.json>` | a whole bounded run, before it starts |
| `sudo -k nexus trade approve <code>` | a trading run that waits under that code |
| `sudo -k nexus approve consent <code>` | one held request, once, for five minutes |
| `sudo -k nexus approve strategy <code>` | one strategy journal and its plan |
| `sudo -k nexus approve bundle <code>` | one browser permission ([BUNDLE.md](BUNDLE.md)), before the task starts |
| `sudo -k nexus approve payment <code>` | one payment ([PAYMENT.md](PAYMENT.md)), or that an unclear payment was not made |
| `sudo -k nexus approve yes <code>` | something that stays allowed: a trusted site or an exception for one ([TRUST.md](TRUST.md)), a ticket plan ([TATKAL.md](TATKAL.md)), sharing free workflows ([MODULES.md](MODULES.md)) |

The command shows the limits first, then the unchecked words of the program that asks. It signs only
if you type the code. Read what this command prints, not what an agent told you about it.

It refuses when:

- it was not started directly by `sudo -k`, because sudo may have used a remembered password
- sudo works without a password for this user (`HUMAN_SUDO_NOT_PROTECTED`), or that cannot be found out
  (`HUMAN_SUDO_CHECK_FAILED`)
- another user could change the program or a directory above it (`HUMAN_BINARY_NOT_TRUSTED`)
- input or output is not a terminal
- the text is longer than 300 lines, which no one reads with care

Other programs with `NOPASSWD`, and groups such as `docker` that often lead to root, are shown as
warnings. They do not stop the approval.

## Files

All in `~/.nexus/approvals`, where the home directory comes from the password database and not from
`HOME` or `NEXUS_HOME`:

- `pending/<kind>-<code>.json`: what is asked. `kind` is `run`, `consent`,
  `strategy`, `bundle`, `payment` or `yes`; `code` is the
  first 8 hex characters of the digest.
- `signed/<kind>-<code>.json`: the answer. For a run: `{"planDigest","runId","keyId","signature"}`.
- `human-yes.json` in the Nexus home: the signed answers of kind `yes`. Each is checked again whenever it
  is used, for exactly that thing and that Nexus home; an entry written by hand counts for nothing.
- `runs/used-runs`, `runs/<run id>.grant`: run ids that were opened, and what each run released.

Root reads and writes these with the user's own rights: a helper thread gives up root, its groups and
its capabilities before it opens anything. A link planted there can therefore lead only to files that
the user could reach anyway. New files are made with `O_EXCL` and `O_NOFOLLOW`.

## In the engine

`consent_approve` answers `CONSENT_HUMAN_ONLY` on every face. `consent_preview` and `consent_held`
write the request to `pending` and return `approval.humanCommand`. After the person has signed, the
same call returns `approval.token` for `consent_send` or `consent_release`. A token fits one request,
one engine process and one use.

`consent_run {planFile, approvalFile}` opens an approved run while hold mode is on. A paused request
that fits the plan goes on at once, with its audit line already on disk. Any other request is held as
before, and `runCode` says why. The permission bundle still decides first. The run ends with hold
mode, a reset, the browser or its own time, and never opens again.

A plan file for a browser run:

    {"text": "free words, shown as unchecked",
     "plan": {"version": 1, "runId": "books-1", "title": "Buy a book",
       "planBinding": "<64 hex>", "notBeforeMs": 0, "expiresAtMs": 0, "maxSteps": 2,
       "caps": {"amountPaise": 5000, "qty": 1, "count": 2}, "ordered": false,
       "steps": [{"stepId": "buy", "method": "POST", "origin": "https://shop.example",
         "path": {"exact": "/order"}, "maxUses": 2, "amountField": "form.amount",
         "fields": [{"name": "form.item", "bound": {"exact": "book"}},
                    {"name": "form.amount", "bound": {"intRange": {"min": 1, "max": 2500}}}]}]}}

A path can also be `{"under": {"prefix": "/a/", "maxSegments": 1}}`, and a bound `{"oneOf": ["a"]}`.
Field names say where the value travels: `query.x`, `form.x`, `json.a.b`, and `header.x` for a header
that the page added itself. JSON inside a list cannot be named, so such a request is held.

A browser permission is declared with `nexus bundle declare`, which leaves the request in `pending`
and prints the command for the person. The signature covers the full hash of the manifest, the store
file and the time of the yes. The next use of the permission takes the signature in, and nothing is
asked again until the task ends. Every process that reads the store checks the signature, so a line
that only says "approved" counts for nothing (`approvalRefused` in `bundle status` says why). An
approval that was given before this check existed has no signature: approve that permission again.

## What this does not protect against

- **A stolen password.** A process of the same user can put a false `sudo` in the path or an alias in
  the shell, read the keyboard, or type into the terminal window. Then the password, and with it every
  approval, is the agent's. Type `/usr/bin/sudo`, in a terminal that the agent did not open. The real
  cure is to run the agent as another user.
- **Changed files of the user.** The same process can delete `used-runs` together with the audit files,
  edit a journal, or put an old copy back. The same goes
  for the bundle store: an old copy forgets what was spent since, up to the approved limit again,
  and an old payment journal forgets what was paid. An old, unexpired approval could then open again. Signatures
  cannot be forged this way, so nothing larger than an approved plan can be opened.
- **A site that orders on a GET.** Under a permission a page can send nothing that is not named in it, but
  a plain GET always goes. BUNDLE.md lists what else the rule cannot see.
- **A session without a permission.** `nexus --jsonl` without `--bundle` has no such limits: there a click can still order. The bridge
  and `parallel` refuse to start without one, the plain engine does not.
- **Another program.** The engine holds only what goes through it. An agent with a shell can send a
  request with any other tool.
- **Misleading words.** Anything outside this command, and the "NOT CHECKED" part inside it, may lie.
- **A false program from the start.** Whoever builds the binary that you install as root is trusted.
- **Money that a step does not name.** The text says `MONEY NOT COUNTED` for such a step.
