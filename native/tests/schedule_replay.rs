//! A scheduled job is an unsigned local file whose hash was fixed when the
//! person added it. The rule that a replay needs a signed spec (APISPEC-09)
//! is for files from elsewhere, so it must not stop these jobs, and the
//! fixed hash must still stop a file that was changed later.
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn nexus(home: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nexus"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("NEXUS_HOME", home.join("store"))
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    (out.status.success(), text)
}

#[test]
fn a_scheduled_unsigned_file_runs_and_a_changed_one_does_not() {
    if unsafe { libc::geteuid() } == 0 {
        return; // browser modes refuse root
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let write = |name: &str, text: &str| {
        fs::write(home.join(name), text).unwrap();
        fs::set_permissions(home.join(name), fs::Permissions::from_mode(0o600)).unwrap();
    };
    for name in ["same.jsonl", "changed.jsonl"] {
        write(name, "{\"id\":\"1\",\"op\":\"ping\"}\n");
    }

    // The same file by hand, with no signature and no local exception.
    let (ok, text) = nexus(home, &["replay", "same.jsonl"]);
    assert!(!ok && text.contains("APISPEC_INVALID"), "{text}");

    let add = ["schedule", "add", "job", "--every", "60s", "--file"];
    let (ok, text) = nexus(home, &[&add[..], &["same.jsonl"]].concat());
    assert!(ok, "{text}");
    let (ok, text) = nexus(home, &["schedule", "run-due"]);
    assert!(ok && text.contains("\"ran\":true"), "{text}");

    let (ok, text) = nexus(home, &["schedule", "remove", "job"]);
    assert!(ok, "{text}");
    let (ok, text) = nexus(home, &[&add[..], &["changed.jsonl"]].concat());
    assert!(ok, "{text}");
    write(
        "changed.jsonl",
        "{\"id\":\"1\",\"op\":\"ping\"}\n{\"id\":\"2\",\"op\":\"ping\"}\n",
    );
    let (ok, text) = nexus(home, &["schedule", "run-due"]);
    assert!(!ok && !text.contains("\"ran\":true"), "{text}");
}
