#!/usr/bin/env python3
"""Nexus one-command uninstaller, paired with an install manifest.

Prototype (Mission Dream agent18). Stdlib only, no network, no root.

Pairing contract
----------------
The installer writes ``$PREFIX/share/nexus/install-manifest.json``:

    {"schema": "nexus-install-manifest/1", "app": "nexus",
     "entries": [{"path": "bin/nexus", "kind": "file",
                  "category": "program", "sha256": "<hex>", "mode": 493},
                 {"path": "bin", "kind": "dir", "category": "program"},
                 {"path": "data/state.db", "kind": "file",
                  "category": "userdata", "sha256": "<hex>"}]}

Every path is relative to the prefix. The uninstaller deletes ONLY
manifest-listed entries (plus the manifest/receipt file itself, a
fixed known path). Anything else in the prefix is foreign: reported
by the leftover scan, never deleted.

Behaviour
---------
  nexus_uninstall.py --prefix DIR              # remove program, keep user data
  nexus_uninstall.py --prefix DIR --purge      # also remove listed user data
  nexus_uninstall.py --prefix DIR --dry-run    # preflight + counts, no mutation
  nexus_uninstall.py --prefix DIR --scan-only  # leftover/ownership report only
  nexus_uninstall.py --make-manifest --prefix DIR \
      --program bin/nexus --userdata data/state.db ...

Default run with user data present keeps the data plus a
``preserved-manifest.json`` receipt and the uninstaller itself, so a
later one-command ``--purge`` can still prove ownership and finish
the job. With no user data, the whole prefix is removed if empty.

Safety rules (all checked in preflight, before ANY deletion; a
refusal deletes zero files):
  * prefix must be absolute, not a symlink, not /, /usr, /etc, ...,
    not $HOME itself, depth >= 2;
  * manifest entries: no absolute paths, no ``..``/``.``/empty
    components, no duplicates, strict schema/keys/categories,
    file entries carry a 64-hex sha256;
  * any symlink at the prefix, the manifest, an entry, or any path
    component between prefix and entry -> refuse (exit 4);
  * program file whose sha256 differs from the manifest -> refuse
    (exit 3) unless --force-modified; foreign files are never
    deleted even then;
  * no manifest but files present -> refuse (exit 3): ownership
    cannot be proven;
  * user-data files may change after install (hash mismatch is
    counted, not refused): preserved by default, removed only by
    explicit --purge;
  * directories are removed only when empty (rmdir), deepest first;
  * after deletion a leftover scan walks the prefix without
    following symlinks and classifies every remaining entry as
    preserved-userdata / retained-for-purge / foreign /
    owned-leftover. Owned-leftover > 0 -> exit 5.

Exit codes: 0 ok, 2 usage, 3 ownership/hash refusal,
4 unsafe path/symlink/traversal, 5 owned leftover remains.
Last stdout line is ``SUMMARY {json}`` with exact counts.
"""
import hashlib
import json
import os
import stat
import sys

MANIFEST_SCHEMA = "nexus-install-manifest/1"
RECEIPT_SCHEMA = "nexus-preserved-manifest/1"
MANIFEST_REL = "share/nexus/install-manifest.json"
RECEIPT_REL = "share/nexus/preserved-manifest.json"
UNINSTALLER_REL = "share/nexus/nexus_uninstall.py"
KNOWN_META = {MANIFEST_REL, RECEIPT_REL}
DANGEROUS_PREFIXES = {"/", "/usr", "/etc", "/bin", "/sbin", "/var",
                      "/home", "/root", "/opt", "/lib", "/lib64"}
ENTRY_KEYS = {"path", "kind", "category", "sha256", "mode"}
HEX = set("0123456789abcdef")


class Refuse(Exception):
    def __init__(self, code, msg):
        super().__init__(msg)
        self.code = code
        self.msg = msg


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def validate_rel_path(path):
    """Return path or raise Refuse(4). Pure string checks, no FS."""
    if not isinstance(path, str) or not path:
        raise Refuse(4, f"manifest entry path not a non-empty string: {path!r}")
    if "\x00" in path or "\\" in path or path.startswith("/"):
        raise Refuse(4, f"unsafe manifest entry path: {path!r}")
    parts = path.split("/")
    if any(p in ("", ".", "..") for p in parts):
        raise Refuse(4, f"traversal/empty component in manifest entry path: {path!r}")
    return path


def validate_manifest(obj, expect_schema):
    if not isinstance(obj, dict) or set(obj) != {"schema", "app", "entries"}:
        raise Refuse(3, "manifest top-level keys must be exactly schema/app/entries")
    if obj["schema"] != expect_schema or obj["app"] != "nexus":
        raise Refuse(3, f"manifest schema/app mismatch: {obj['schema']!r}/{obj['app']!r}")
    if not isinstance(obj["entries"], list):
        raise Refuse(3, "manifest entries must be a list")
    seen = set()
    for e in obj["entries"]:
        if not isinstance(e, dict) or not set(e) <= ENTRY_KEYS or \
                not {"path", "kind", "category"} <= set(e):
            raise Refuse(4, f"manifest entry keys invalid: {sorted(e) if isinstance(e, dict) else e!r}")
        validate_rel_path(e["path"])
        if e["path"] in seen:
            raise Refuse(4, f"duplicate manifest entry: {e['path']}")
        seen.add(e["path"])
        if e["path"] in KNOWN_META:
            raise Refuse(4, f"manifest must not list its own metadata file: {e['path']}")
        if e["kind"] not in ("file", "dir"):
            raise Refuse(4, f"manifest entry kind invalid: {e['path']} {e['kind']!r}")
        if e["category"] not in ("program", "userdata"):
            raise Refuse(4, f"manifest entry category invalid: {e['path']} {e['category']!r}")
        if e["kind"] == "file":
            s = e.get("sha256")
            if not isinstance(s, str) or len(s) != 64 or not set(s) <= HEX:
                raise Refuse(4, f"manifest file entry sha256 invalid: {e['path']}")
        elif "sha256" in e:
            raise Refuse(4, f"manifest dir entry must not carry sha256: {e['path']}")
        if "mode" in e and (not isinstance(e["mode"], int) or isinstance(e["mode"], bool)
                            or not 0 <= e["mode"] <= 0o7777):
            raise Refuse(4, f"manifest entry mode invalid: {e['path']}")
    return obj["entries"]


def check_prefix(prefix):
    if not os.path.isabs(prefix):
        raise Refuse(2, f"prefix must be an absolute path: {prefix}")
    norm = os.path.normpath(prefix)
    home = os.path.normpath(os.environ.get("HOME", "/nonexistent-home"))
    if norm in DANGEROUS_PREFIXES or norm == home or len(norm.split("/")) < 3:
        raise Refuse(4, f"refusing dangerous prefix: {norm}")
    if os.path.islink(norm):
        raise Refuse(4, f"refusing symlinked prefix: {norm}")
    if os.path.exists(norm) and not os.path.isdir(norm):
        raise Refuse(4, f"prefix exists and is not a directory: {norm}")
    return norm


def lstat_or_none(path):
    try:
        return os.lstat(path)
    except FileNotFoundError:
        return None


def check_no_symlink_components(prefix, rel):
    """Every existing component prefix->rel must not be a symlink."""
    cur = prefix
    for part in rel.split("/"):
        cur = os.path.join(cur, part)
        st = lstat_or_none(cur)
        if st is None:
            return  # deeper components cannot exist
        if stat.S_ISLNK(st.st_mode):
            raise Refuse(4, f"symlink in owned path, refusing: {cur}")


def load_manifest(prefix):
    """Return (entries, source) where source is 'manifest'|'receipt'|None."""
    for rel, schema, source in ((MANIFEST_REL, MANIFEST_SCHEMA, "manifest"),
                                (RECEIPT_REL, RECEIPT_SCHEMA, "receipt")):
        path = os.path.join(prefix, rel)
        st = lstat_or_none(path)
        if st is None:
            continue
        check_no_symlink_components(prefix, rel)
        if not stat.S_ISREG(st.st_mode):
            raise Refuse(4, f"manifest is not a regular file: {path}")
        try:
            with open(path, "r", encoding="utf-8") as f:
                obj = json.load(f)
        except (OSError, ValueError) as e:
            raise Refuse(3, f"manifest unreadable/invalid JSON: {path}: {e}")
        return validate_manifest(obj, schema), source
    return None, None


def walk_prefix(prefix):
    """All entries under prefix, relative paths, never following symlinks."""
    out = []
    if not os.path.isdir(prefix) or os.path.islink(prefix):
        return out
    stack = [prefix]
    while stack:
        cur = stack.pop()
        try:
            names = sorted(os.listdir(cur))
        except OSError:
            continue
        for name in names:
            path = os.path.join(cur, name)
            rel = os.path.relpath(path, prefix)
            st = lstat_or_none(path)
            if st is None:
                continue
            if stat.S_ISLNK(st.st_mode):
                out.append((rel, "symlink"))
            elif stat.S_ISDIR(st.st_mode):
                out.append((rel, "dir"))
                stack.append(path)
            elif stat.S_ISREG(st.st_mode):
                out.append((rel, "file"))
            else:
                out.append((rel, "other"))
    return sorted(out)


def preflight(prefix, entries, force_modified):
    """Classify every entry; raise Refuse before any deletion."""
    info = {"present": [], "missing": 0, "modified_userdata_files": 0,
            "modified_program_files": 0}
    for e in entries:
        check_no_symlink_components(prefix, e["path"])
        path = os.path.join(prefix, e["path"])
        st = lstat_or_none(path)
        if st is None:
            info["missing"] += 1
            continue
        is_dir = stat.S_ISDIR(st.st_mode)
        is_file = stat.S_ISREG(st.st_mode)
        if (e["kind"] == "dir" and not is_dir) or (e["kind"] == "file" and not is_file):
            raise Refuse(3, f"type mismatch for owned entry {e['path']}: "
                            f"manifest says {e['kind']}, disk differs; refusing, zero deletions")
        if e["kind"] == "file" and sha256_file(path) != e["sha256"]:
            if e["category"] == "program":
                info["modified_program_files"] += 1
                if not force_modified:
                    raise Refuse(3, f"program file modified since install: {e['path']}; "
                                    "refusing, zero deletions (see --force-modified)")
            else:
                info["modified_userdata_files"] += 1
        info["present"].append(e)
    return info


def classify_leftover(prefix, entries, retained_paths, preserved_paths):
    owned = {e["path"]: e for e in entries} if entries else {}
    counts = {"leftover_total": 0, "owned_leftover": 0, "foreign": 0,
              "foreign_files": 0, "foreign_symlinks": 0, "foreign_dirs": 0,
              "preserved_entries": 0, "retained_entries": 0, "blocked_dirs": 0}
    detail = []
    walked = walk_prefix(prefix)
    all_rels = [rel for rel, _ in walked]
    for rel, kind in walked:
        counts["leftover_total"] += 1
        if rel in preserved_paths:
            cls = "preserved-userdata"; counts["preserved_entries"] += 1
        elif rel in retained_paths or rel in KNOWN_META:
            cls = "retained-for-purge"; counts["retained_entries"] += 1
        elif rel in owned and kind == "dir" and \
                any(other.startswith(rel + "/") for other in all_rels):
            # Owned dir kept only because foreign/preserved/retained
            # content lives inside it. Not a failure: deleting it
            # would mean deleting content we do not own.
            cls = "blocked-dir"; counts["blocked_dirs"] += 1
        elif rel in owned:
            cls = "owned-leftover"; counts["owned_leftover"] += 1
        else:
            cls = "foreign"; counts["foreign"] += 1
            if kind == "file":
                counts["foreign_files"] += 1
            elif kind == "symlink":
                counts["foreign_symlinks"] += 1
            elif kind == "dir":
                counts["foreign_dirs"] += 1
        detail.append((rel, kind, cls))
    return counts, detail


def atomic_write_json(path, obj):
    tmp = path + ".tmp-agent18"
    if os.path.islink(tmp) or os.path.islink(path):
        raise Refuse(4, f"refusing to write through symlink: {path}")
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(obj, f, indent=2, sort_keys=True)
        f.write("\n")
    os.replace(tmp, path)


def depth(rel):
    return rel.count("/")


def do_uninstall(prefix, purge, dry_run, scan_only, force_modified):
    summary = {"prefix": prefix, "mode": "scan-only" if scan_only else
               ("purge" if purge else "default"), "dry_run": dry_run,
               "removed_files": 0, "removed_dirs": 0, "would_remove_files": 0,
               "would_remove_dirs": 0, "missing_entries": 0,
               "modified_program_files": 0, "modified_userdata_files": 0,
               "preserved_userdata_files": 0, "present_program_files": 0,
               "present_userdata_files": 0, "source": None}
    if not os.path.exists(prefix):
        summary.update(classify_leftover(prefix, [], set(), set())[0])
        print(f"uninstall: prefix {prefix} does not exist; nothing to do")
        return summary, 0

    entries, source = load_manifest(prefix)
    summary["source"] = source
    if entries is None:
        remaining = walk_prefix(prefix)
        if remaining:
            raise Refuse(3, f"no install manifest under {prefix} but "
                            f"{len(remaining)} entries present; ownership unproven, "
                            "refusing to delete anything")
        if not scan_only and not dry_run:
            os.rmdir(prefix)
            summary["removed_dirs"] += 1
        summary.update(classify_leftover(prefix, [], set(), set())[0])
        return summary, 0

    info = preflight(prefix, entries, force_modified)
    summary["missing_entries"] = info["missing"]
    summary["modified_program_files"] = info["modified_program_files"]
    summary["modified_userdata_files"] = info["modified_userdata_files"]
    present = info["present"]
    summary["present_program_files"] = sum(
        1 for e in present if e["kind"] == "file" and e["category"] == "program")
    summary["present_userdata_files"] = sum(
        1 for e in present if e["kind"] == "file" and e["category"] == "userdata")

    userdata_present = [e for e in present if e["category"] == "userdata"]
    keep_userdata = bool(userdata_present) and not purge
    # Receipt mode + default = already uninstalled; keep everything.
    already = (source == "receipt" and not purge)

    def to_remove(e):
        if already:
            return False
        if e["category"] == "userdata":
            return purge
        # Retain the uninstaller itself when user data is kept, so the
        # later --purge is still one command with proven ownership.
        if keep_userdata and e["path"] == UNINSTALLER_REL:
            return False
        return True

    remove_files = [e for e in present if e["kind"] == "file" and to_remove(e)]
    remove_dirs = [e for e in present if e["kind"] == "dir" and to_remove(e)]
    summary["would_remove_files"] = len(remove_files)
    summary["would_remove_dirs"] = len(remove_dirs)
    summary["preserved_userdata_files"] = 0 if purge else summary["present_userdata_files"]

    preserved_paths = {e["path"] for e in present if e["category"] == "userdata"} \
        if not purge else set()
    retained_paths = set()
    if keep_userdata or already:
        retained_paths = {UNINSTALLER_REL}

    if scan_only or dry_run:
        counts, detail = classify_leftover(prefix, entries, retained_paths, preserved_paths)
        # In scan/dry-run nothing is removed yet; report current state
        # honestly: owned entries still present are not "leftover".
        summary.update(counts)
        summary["owned_leftover"] = 0
        summary["present_owned_entries"] = len(present)
        for rel, kind, cls in detail:
            if cls == "owned-leftover":
                cls = "present-owned"  # nothing removed yet in scan/dry-run
            print(f"scan: {cls:18s} {kind:7s} {rel}")
        return summary, 0

    if keep_userdata and source == "manifest":
        # Keep every dir entry too: purge must be able to rmdir the
        # (then empty) ancestor dirs of preserved/retained files.
        kept = [e["path"] for e in present if e["category"] == "userdata"] \
            + [UNINSTALLER_REL]
        ancestors = {"/".join(p.split("/")[:i])
                     for p in kept for i in range(1, len(p.split("/")))}
        receipt_entries = [e for e in present
                           if e["category"] == "userdata"
                           or e["path"] == UNINSTALLER_REL
                           or (e["kind"] == "dir" and e["path"] in ancestors)]
        receipt_path = os.path.join(prefix, RECEIPT_REL)
        os.makedirs(os.path.dirname(receipt_path), exist_ok=True)
        check_no_symlink_components(prefix, RECEIPT_REL)
        atomic_write_json(receipt_path,
                          {"schema": RECEIPT_SCHEMA, "app": "nexus",
                           "entries": receipt_entries})

    for e in sorted(remove_files, key=lambda x: -depth(x["path"])):
        os.remove(os.path.join(prefix, e["path"]))
        summary["removed_files"] += 1
        print(f"uninstall: removed file {e['path']}")
    # Metadata files: manifest always goes once consumed; receipt goes
    # on purge, stays while user data is preserved.
    meta_to_remove = [MANIFEST_REL] if source == "manifest" else []
    if purge:
        meta_to_remove.append(RECEIPT_REL)
    for rel in meta_to_remove:
        path = os.path.join(prefix, rel)
        if lstat_or_none(path) is not None:
            check_no_symlink_components(prefix, rel)
            os.remove(path)
            summary["removed_files"] += 1
            print(f"uninstall: removed file {rel}")
    for e in sorted(remove_dirs, key=lambda x: -depth(x["path"])):
        try:
            os.rmdir(os.path.join(prefix, e["path"]))
            summary["removed_dirs"] += 1
            print(f"uninstall: removed dir {e['path']}")
        except OSError:
            pass  # non-empty (foreign/preserved inside): stays, scan reports it
    try:
        os.rmdir(prefix)
        summary["removed_dirs"] += 1
        print(f"uninstall: removed prefix dir {prefix}")
    except OSError:
        pass

    counts, detail = classify_leftover(prefix, entries, retained_paths, preserved_paths)
    summary.update(counts)
    for rel, kind, cls in detail:
        print(f"leftover: {cls:18s} {kind:7s} {rel}")
    if summary["owned_leftover"] > 0:
        print("uninstall: ERROR owned leftover remains", file=sys.stderr)
        return summary, 5
    return summary, 0


def do_make_manifest(prefix, program, userdata):
    if not os.path.isdir(prefix):
        raise Refuse(3, f"prefix does not exist: {prefix}")
    entries, seen = [], set()
    for category, paths in (("program", program), ("userdata", userdata)):
        for rel in paths:
            validate_rel_path(rel)
            if rel in seen or rel in KNOWN_META:
                raise Refuse(4, f"duplicate/metadata path in make-manifest: {rel}")
            seen.add(rel)
            check_no_symlink_components(prefix, rel)
            path = os.path.join(prefix, rel)
            st = lstat_or_none(path)
            if st is None:
                raise Refuse(3, f"make-manifest path missing: {rel}")
            if stat.S_ISDIR(st.st_mode):
                entries.append({"path": rel, "kind": "dir", "category": category})
            elif stat.S_ISREG(st.st_mode):
                entries.append({"path": rel, "kind": "file", "category": category,
                                "sha256": sha256_file(path),
                                "mode": stat.S_IMODE(st.st_mode)})
            else:
                raise Refuse(4, f"make-manifest path not file/dir: {rel}")
    entries.sort(key=lambda e: e["path"])
    out = os.path.join(prefix, MANIFEST_REL)
    os.makedirs(os.path.dirname(out), exist_ok=True)
    check_no_symlink_components(prefix, MANIFEST_REL)
    atomic_write_json(out, {"schema": MANIFEST_SCHEMA, "app": "nexus", "entries": entries})
    print(f"make-manifest: wrote {out} entries={len(entries)}")
    return {"prefix": prefix, "mode": "make-manifest", "entries": len(entries),
            "program_entries": len(program), "userdata_entries": len(userdata)}, 0


USAGE = ("usage: nexus_uninstall.py --prefix DIR [--purge] [--dry-run] "
         "[--scan-only] [--force-modified]\n"
         "       nexus_uninstall.py --make-manifest --prefix DIR "
         "[--program REL]... [--userdata REL]...")


def main(argv):
    prefix, purge, dry_run, scan_only, force_modified = None, False, False, False, False
    make, program, userdata = False, [], []
    i = 0
    while i < len(argv):
        a = argv[i]
        if a in ("--prefix", "--program", "--userdata"):
            i += 1
            if i >= len(argv):
                print(f"uninstall: {a} needs a value\n{USAGE}", file=sys.stderr)
                return 2
            if a == "--prefix":
                if prefix is not None:
                    print("uninstall: --prefix given twice", file=sys.stderr); return 2
                prefix = argv[i]
            elif a == "--program":
                program.append(argv[i])
            else:
                userdata.append(argv[i])
        elif a.startswith("--prefix="):
            if prefix is not None:
                print("uninstall: --prefix given twice", file=sys.stderr); return 2
            prefix = a[len("--prefix="):]
        elif a == "--purge":
            purge = True
        elif a == "--dry-run":
            dry_run = True
        elif a == "--scan-only":
            scan_only = True
        elif a == "--force-modified":
            force_modified = True
        elif a == "--make-manifest":
            make = True
        elif a in ("--help", "-h"):
            print(USAGE); return 0
        else:
            print(f"uninstall: unknown option: {a}\n{USAGE}", file=sys.stderr)
            return 2
        i += 1
    if prefix is None:
        print(f"uninstall: --prefix is required\n{USAGE}", file=sys.stderr)
        return 2
    if make and (purge or dry_run or scan_only or force_modified):
        print("uninstall: --make-manifest cannot combine with uninstall flags",
              file=sys.stderr)
        return 2
    if not make and (program or userdata):
        print("uninstall: --program/--userdata only with --make-manifest",
              file=sys.stderr)
        return 2
    if scan_only and purge:
        print("uninstall: --scan-only cannot combine with --purge", file=sys.stderr)
        return 2
    try:
        checked = check_prefix(prefix)
        if make:
            summary, code = do_make_manifest(checked, program, userdata)
        else:
            summary, code = do_uninstall(checked, purge, dry_run, scan_only, force_modified)
    except Refuse as r:
        print(f"uninstall: REFUSED: {r.msg}", file=sys.stderr)
        print("SUMMARY " + json.dumps({"refused": True, "exit": r.code, "error": r.msg},
                                      sort_keys=True))
        return r.code
    print("SUMMARY " + json.dumps(summary, sort_keys=True))
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
