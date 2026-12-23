# Nexus one-command install / uninstall

Agent17 (install) + agent18 (uninstall) prototypes, integrated by
agent43 (Mission Dream 2026-12-20). No sudo, ever. Default prefix
`~/.local`; system prefixes and root are refused without explicit
flags. Shell rc is never edited — the installer prints the exact
PATH line.

## Ek command install

```sh
# payload banao (binary + uninstaller ek saath pack hota hai)
bash scripts/package-install.sh \
  --binary native/target/release/nexus \
  --version 0.1.0 --out nexus-0.1.0.tar.gz

# install (clean prefix, atomic activation, smoke test)
bash scripts/install.sh --payload nexus-0.1.0.tar.gz
# -> ~/.local/bin/nexus --version
```

Layout:

```
<prefix>/bin/nexus -> ../lib/nexus/current/bin/nexus
<prefix>/lib/nexus/current -> versions/<v>
<prefix>/lib/nexus/versions/<v>/{bin/nexus,share/nexus/...,VERSION,MANIFEST.sha256}
<prefix>/lib/nexus/previous            (rollback pointer)
<prefix>/share/nexus/{nexus_uninstall.py,uninstall.sh,install-manifest.json}
```

Guarantees: payload ke har file ka SHA-256 `MANIFEST.sha256` se
verify hota hai kuch visible hone se pehle; unlisted file, symlink,
tar traversal/link entry, version traversal — sab reject. Staging
same-filesystem hai, activation symlink rename(2) swap hai. Foreign
`bin/nexus` kabhi clobber nahi hota. Versions immutable hain (same
version + alag manifest = refuse; same manifest = idempotent).
Smoke (`nexus --version`) fail ho toh auto-rollback, `previous`
pointer exact restore. Manual rollback:
`bash scripts/install.sh --rollback [--prefix DIR]` (reversible).
Concurrent install lock, `--dry-run` prefix untouched.

## Ek command uninstall

```sh
bash ~/.local/share/nexus/uninstall.sh            # program remove
bash ~/.local/share/nexus/uninstall.sh --purge    # + listed userdata
bash ~/.local/share/nexus/uninstall.sh --dry-run  # counts, no mutation
```

Installer har successful install/rollback ke baad
`share/nexus/install-manifest.json` likhta hai (saare installed
versions ke owned files/dirs). Uninstaller sirf manifest-listed
entries delete karta hai; wrapper do verified owned symlinks
(`bin/nexus`, `lib/nexus/current`) bhi hatata hai. Foreign
file/symlink kabhi delete nahi hota — leftover scan mein report
hota hai. Modified program file = refusal (zero deletions),
`--force-modified` sirf manifest files par. Symlink/traversal/
dangerous prefix (`/`, `$HOME`, system dirs) refuse.

User data (`~/.nexus`, prefix ke bahar) kabhi touch nahi hota,
`--purge` par bhi nahi; purge sirf prefix ke andar manifest-listed
userdata hatata hai (aaj payload mein userdata hai hi nahi).

## Tests

```sh
bash scripts/test-install.sh                 # agent17: 29 checks
python3 -m unittest discover -s scripts -p 'test_nexus_uninstall.py'  # agent18: 33
bash scripts/test-install-uninstall.sh       # agent43 end-to-end
```

## Imaandaar limits

- Checksum hai, signature nahi: manifest trusted channel se aana
  chahiye (minisign/cosign agla kadam).
- `curl | sh` distribution, release hosting, auto-update: nahi hai.
- Chrome dependency installer check/install nahi karta
  (`scripts/check-chrome.sh` alag hai); payload mein binary +
  uninstaller hai, supervisor/worker assets abhi payload mein nahi.
- Uninstaller ko `python3` (stdlib only) chahiye; single-binary
  vision ke liye Rust port baad mein.
- macOS/Windows untested; GNU tar/coreutils assume hai.
- Smoke-fail first install par failed version dir debugging ke liye
  reh jaata hai aur manifest nahi banta; uninstall ownership
  unproven bolkar refuse karega — woh dir haath se hatana hoga.
