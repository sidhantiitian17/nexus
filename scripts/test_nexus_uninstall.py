#!/usr/bin/env python3
"""Agent18 uninstaller tests (agent43 integrated). Run: python3 -m unittest discover -s scripts -p test_nexus_uninstall.py -v"""
import hashlib, json, os, shutil, subprocess, sys, tempfile, unittest
from pathlib import Path

CODE = Path(__file__).resolve().parent / "nexus_uninstall.py"
sys.path.insert(0, str(CODE.parent))
import nexus_uninstall as nu  # noqa: E402


def sha(b): return hashlib.sha256(b).hexdigest()


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="agent18-"))
        self.prefix = self.tmp / "prefix"
        self.outside = self.tmp / "outside"
        self.outside.mkdir()
        (self.outside / "victim.txt").write_text("victim")
        self.install()

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def install(self, userdata=True):
        p = self.prefix
        for d in ["bin", "share", "share/nexus"] + (["data", "data/profiles"] if userdata else []):
            (p / d).mkdir(parents=True, exist_ok=True)
        files = {
            "bin/nexus": b"#!/bin/sh\necho nexus\n",
            "bin/nexus-supervisor": b"supervisor-bytes",
            "share/nexus/nexus_uninstall.py": CODE.read_bytes(),
            "share/nexus/notes.txt": b"owned notes",
        }
        if userdata:
            files["data/profiles/user.json"] = b'{"user":1}'
            files["data/state.db"] = b"state-v1"
        entries = []
        for d in ["bin", "share", "share/nexus"]:
            entries.append({"path": d, "kind": "dir", "category": "program"})
        for d in (["data", "data/profiles"] if userdata else []):
            entries.append({"path": d, "kind": "dir", "category": "userdata"})
        for rel, data in files.items():
            (p / rel).write_bytes(data)
            cat = "userdata" if rel.startswith("data/") else "program"
            entries.append({"path": rel, "kind": "file", "category": cat,
                            "sha256": sha(data), "mode": 0o755 if rel.startswith("bin/") else 0o644})
        manifest = {"schema": nu.MANIFEST_SCHEMA, "app": "nexus", "entries": entries}
        (p / nu.MANIFEST_REL).write_text(json.dumps(manifest, indent=2))
        return manifest

    def run_cli(self, *args, prefix=None):
        cmd = [sys.executable, str(CODE), "--prefix", str(prefix or self.prefix), *args]
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
        summary = None
        for line in r.stdout.splitlines():
            if line.startswith("SUMMARY "):
                summary = json.loads(line[len("SUMMARY "):])
        return r, summary

    def tree(self, root=None):
        root = root or self.prefix
        if not root.exists():
            return []
        return sorted(str(x.relative_to(root)) for x in root.rglob("*"))


class TestDefaultPreserve(Fixture):
    def test_default_removes_only_program_preserves_userdata(self):
        r, s = self.run_cli()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse((self.prefix / "bin/nexus").exists())
        self.assertFalse((self.prefix / "share/nexus/notes.txt").exists())
        self.assertEqual((self.prefix / "data/state.db").read_bytes(), b"state-v1")
        self.assertTrue((self.prefix / nu.RECEIPT_REL).exists())
        self.assertTrue((self.prefix / nu.UNINSTALLER_REL).exists())  # retained for purge
        self.assertEqual(s["owned_leftover"], 0)
        self.assertEqual(s["preserved_userdata_files"], 2)
        self.assertEqual(s["foreign"], 0)

    def test_default_then_purge_leaves_zero(self):
        self.assertEqual(self.run_cli()[0].returncode, 0)
        r, s = self.run_cli("--purge")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse(self.prefix.exists())
        self.assertEqual(s["owned_leftover"], 0)
        self.assertEqual(s["leftover_total"], 0)

    def test_direct_purge_leaves_zero(self):
        r, s = self.run_cli("--purge")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse(self.prefix.exists())
        self.assertEqual(s["leftover_total"], 0)

    def test_no_userdata_default_removes_prefix_entirely(self):
        shutil.rmtree(self.prefix); self.install(userdata=False)
        r, s = self.run_cli()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse(self.prefix.exists())
        self.assertEqual(s["leftover_total"], 0)

    def test_modified_userdata_still_preserved_and_purgeable(self):
        (self.prefix / "data/state.db").write_bytes(b"state-v2-changed")
        r, s = self.run_cli()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual((self.prefix / "data/state.db").read_bytes(), b"state-v2-changed")
        self.assertEqual(s["modified_userdata_files"], 1)
        self.assertEqual(self.run_cli("--purge")[0].returncode, 0)
        self.assertFalse(self.prefix.exists())

    def test_second_default_is_idempotent_noop(self):
        self.run_cli()
        before = self.tree()
        r, s = self.run_cli()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.tree(), before)
        self.assertEqual(s["removed_files"], 0)

    def test_missing_prefix_idempotent(self):
        r, s = self.run_cli(prefix=self.tmp / "nope")
        self.assertEqual(r.returncode, 0)
        self.assertEqual(s["leftover_total"], 0)


class TestForeignAndModified(Fixture):
    def test_foreign_file_never_deleted_and_reported(self):
        (self.prefix / "bin/foreign-tool").write_text("not ours")
        (self.prefix / "share/nexus/foreign.txt").write_text("not ours")
        r, s = self.run_cli("--purge")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual((self.prefix / "bin/foreign-tool").read_text(), "not ours")
        self.assertEqual((self.prefix / "share/nexus/foreign.txt").read_text(), "not ours")
        self.assertFalse((self.prefix / "bin/nexus").exists())
        self.assertEqual(s["foreign_files"], 2)
        self.assertEqual(s["owned_leftover"], 0)
        self.assertGreater(s["leftover_total"], 0)

    def test_modified_program_binary_refuses_zero_deletions(self):
        (self.prefix / "bin/nexus").write_bytes(b"tampered")
        before = self.tree()
        r, s = self.run_cli()
        self.assertEqual(r.returncode, 3, r.stdout + r.stderr)
        self.assertEqual(self.tree(), before)  # preflight: nothing deleted

    def test_force_modified_deletes_only_manifest_files(self):
        (self.prefix / "bin/nexus").write_bytes(b"tampered")
        (self.prefix / "bin/foreign").write_text("keep")
        r, s = self.run_cli("--purge", "--force-modified")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue((self.prefix / "bin/foreign").exists())
        self.assertFalse((self.prefix / "bin/nexus").exists())

    def test_missing_manifest_with_binary_refuses(self):
        os.remove(self.prefix / nu.MANIFEST_REL)
        r, _ = self.run_cli()
        self.assertEqual(r.returncode, 3)
        self.assertTrue((self.prefix / "bin/nexus").exists())

    def test_type_mismatch_refuses_zero_deletions(self):
        os.remove(self.prefix / "bin/nexus")
        (self.prefix / "bin/nexus").mkdir()
        before = self.tree()
        r, _ = self.run_cli()
        self.assertEqual(r.returncode, 3)
        self.assertEqual(self.tree(), before)

    def test_missing_program_file_ok(self):
        os.remove(self.prefix / "bin/nexus-supervisor")
        r, s = self.run_cli("--purge")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(s["missing_entries"], 1)
        self.assertFalse(self.prefix.exists())


class TestSymlinkTraversal(Fixture):
    def rewrite_manifest(self, mutate):
        p = self.prefix / nu.MANIFEST_REL
        m = json.loads(p.read_text()); mutate(m); p.write_text(json.dumps(m))

    def test_traversal_entry_refused_zero_deletions(self):
        self.rewrite_manifest(lambda m: m["entries"].append(
            {"path": "../outside/victim.txt", "kind": "file", "category": "program",
             "sha256": sha(b"victim")}))
        before = self.tree()
        r, _ = self.run_cli("--purge")
        self.assertEqual(r.returncode, 4, r.stdout + r.stderr)
        self.assertEqual((self.outside / "victim.txt").read_text(), "victim")
        self.assertEqual(self.tree(), before)

    def test_absolute_entry_refused(self):
        self.rewrite_manifest(lambda m: m["entries"].append(
            {"path": "/etc/passwd", "kind": "file", "category": "program",
             "sha256": "0" * 64}))
        self.assertEqual(self.run_cli()[0].returncode, 4)

    def test_duplicate_entry_refused(self):
        self.rewrite_manifest(lambda m: m["entries"].append(dict(m["entries"][3])))
        self.assertEqual(self.run_cli()[0].returncode, 4)

    def test_symlinked_program_file_refused(self):
        os.remove(self.prefix / "bin/nexus")
        os.symlink(self.outside / "victim.txt", self.prefix / "bin/nexus")
        r, _ = self.run_cli("--purge")
        self.assertEqual(r.returncode, 4, r.stdout + r.stderr)
        self.assertEqual((self.outside / "victim.txt").read_text(), "victim")
        self.assertTrue((self.prefix / "bin/nexus-supervisor").exists())  # zero deletions

    def test_symlinked_dir_component_refused(self):
        shutil.rmtree(self.prefix / "data")
        os.symlink(self.outside, self.prefix / "data")
        r, _ = self.run_cli("--purge")
        self.assertEqual(r.returncode, 4, r.stdout + r.stderr)
        self.assertEqual((self.outside / "victim.txt").read_text(), "victim")
        self.assertTrue((self.prefix / "bin/nexus").exists())

    def test_symlink_prefix_refused(self):
        link = self.tmp / "prefix-link"
        os.symlink(self.prefix, link)
        r, _ = self.run_cli(prefix=link)
        self.assertEqual(r.returncode, 4)
        self.assertTrue((self.prefix / "bin/nexus").exists())

    def test_symlinked_manifest_refused(self):
        os.remove(self.prefix / nu.MANIFEST_REL)
        os.symlink(self.outside / "victim.txt", self.prefix / nu.MANIFEST_REL)
        self.assertEqual(self.run_cli()[0].returncode, 4)

    def test_foreign_symlink_reported_not_followed(self):
        os.symlink(self.outside, self.prefix / "bin/evil-link")
        r, s = self.run_cli("--purge")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue((self.prefix / "bin/evil-link").is_symlink())
        self.assertEqual((self.outside / "victim.txt").read_text(), "victim")
        self.assertEqual(s["foreign_symlinks"], 1)

    def test_dangerous_prefix_refused(self):
        for bad in ["/", "/usr", "/etc", str(Path.home())]:
            r, _ = self.run_cli(prefix=Path(bad))
            self.assertEqual(r.returncode, 4, bad)

    def test_relative_prefix_refused(self):
        r = subprocess.run([sys.executable, str(CODE), "--prefix", "relative/path"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 2)


class TestManifestValidation(Fixture):
    def rewrite(self, obj):
        (self.prefix / nu.MANIFEST_REL).write_text(
            obj if isinstance(obj, str) else json.dumps(obj))

    def test_bad_json_refused(self):
        self.rewrite("{nope"); self.assertEqual(self.run_cli()[0].returncode, 3)

    def test_wrong_schema_refused(self):
        self.rewrite({"schema": "x", "app": "nexus", "entries": []})
        self.assertEqual(self.run_cli()[0].returncode, 3)

    def test_unknown_entry_key_refused(self):
        m = json.loads((self.prefix / nu.MANIFEST_REL).read_text())
        m["entries"][0]["evil"] = 1; self.rewrite(m)
        self.assertEqual(self.run_cli()[0].returncode, 4)

    def test_bad_sha_refused(self):
        m = json.loads((self.prefix / nu.MANIFEST_REL).read_text())
        [e for e in m["entries"] if e["kind"] == "file"][0]["sha256"] = "zz"
        self.rewrite(m); self.assertEqual(self.run_cli()[0].returncode, 4)

    def test_unknown_category_refused(self):
        m = json.loads((self.prefix / nu.MANIFEST_REL).read_text())
        m["entries"][0]["category"] = "system"; self.rewrite(m)
        self.assertEqual(self.run_cli()[0].returncode, 4)


class TestModes(Fixture):
    def test_dry_run_zero_mutation(self):
        before = self.tree()
        r, s = self.run_cli("--purge", "--dry-run")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.tree(), before)
        self.assertGreater(s["would_remove_files"], 0)
        self.assertEqual(s["removed_files"], 0)

    def test_scan_only_zero_mutation_reports_counts(self):
        (self.prefix / "bin/foreign").write_text("x")
        before = self.tree()
        r, s = self.run_cli("--scan-only")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.tree(), before)
        self.assertEqual(s["present_program_files"], 4)
        self.assertEqual(s["present_userdata_files"], 2)
        self.assertEqual(s["foreign_files"], 1)

    def test_strict_unknown_arg(self):
        r, _ = self.run_cli("--purge-everything")
        self.assertEqual(r.returncode, 2)
        self.assertTrue((self.prefix / "bin/nexus").exists())

    def test_make_manifest_roundtrip(self):
        p2 = self.tmp / "prefix2"
        (p2 / "bin").mkdir(parents=True); (p2 / "share/nexus").mkdir(parents=True)
        (p2 / "data").mkdir()
        (p2 / "bin/nexus").write_bytes(b"bin2")
        shutil.copy(CODE, p2 / nu.UNINSTALLER_REL)
        (p2 / "data/u.txt").write_bytes(b"u")
        r = subprocess.run([sys.executable, str(CODE), "--make-manifest", "--prefix", str(p2),
                            "--program", "bin", "--program", "bin/nexus",
                            "--program", "share", "--program", "share/nexus",
                            "--program", nu.UNINSTALLER_REL,
                            "--userdata", "data", "--userdata", "data/u.txt"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue((p2 / nu.MANIFEST_REL).exists())
        r2, s2 = self.run_cli("--purge", prefix=p2)
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertFalse(p2.exists())

    def test_make_manifest_refuses_traversal(self):
        r = subprocess.run([sys.executable, str(CODE), "--make-manifest",
                            "--prefix", str(self.prefix), "--program", "../outside/victim.txt"],
                           capture_output=True, text=True)
        self.assertEqual(r.returncode, 4)


if __name__ == "__main__":
    unittest.main(verbosity=2)
