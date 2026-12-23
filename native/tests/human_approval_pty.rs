//! The real program, the real sudo and a real terminal.
//!
//! Needs root: the test thread gets a private mount namespace in which /etc
//! and /usr/local/bin are copies. There it makes a user with a password and
//! installs the program. The machine's own /etc is never written.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::fd::FromRawFd as _;
use std::os::unix::fs::{chown, symlink, MetadataExt as _, PermissionsExt};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const UID: u32 = 4242;
const USER: &str = "nexustest";
const PASSWORD: &str = "correct horse";
const NEXUS: &str = "/usr/local/bin/nexus";

fn sh(cmd: &str) {
    let out = Command::new("/bin/sh").args(["-ec", cmd]).output().unwrap();
    assert!(
        out.status.success(),
        "{cmd}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    /// `None` where this cannot run: not root, or no namespaces.
    fn new() -> Option<Self> {
        // SAFETY: affects this thread and the processes it starts, no others.
        let private = unsafe {
            libc::geteuid() == 0 && libc::unshare(libc::CLONE_NEWNS | libc::CLONE_FS) == 0
        };
        if !private || !Path::new("/usr/bin/sudo").exists() {
            eprintln!("skip: needs root, mount namespaces and sudo");
            return None;
        }
        let dir = tempfile::Builder::new()
            .prefix("nx-pty")
            .tempdir_in("/tmp")
            .unwrap();
        std::fs::set_permissions(dir.path(), PermissionsExt::from_mode(0o755)).unwrap();
        let (d, exe) = (dir.path().display(), env!("CARGO_BIN_EXE_nexus"));
        sh(&format!(
            "mount --make-rprivate /
             cp -a /etc {d}/etc && mkdir -m 755 {d}/bin {d}/home
             install -o root -g root -m 0755 {exe} {d}/bin/nexus
             mount --bind {d}/etc /etc
             mount --bind {d}/bin /usr/local/bin
             rm -rf /etc/nexus
             echo '{USER}:x:{UID}:{UID}::{d}/home:/bin/sh' >> /etc/passwd
             echo '{USER}:x:{UID}:' >> /etc/group
             echo 'nxadmins:x:4343:{USER}' >> /etc/group
             echo '{USER}:*:19000:0:99999:7:::' >> /etc/shadow
             echo '{USER}:{PASSWORD}' | chpasswd
             chown -R {UID}:{UID} {d}/home"
        ));
        let w = Self { dir };
        w.sudo_rule("ALL=(ALL) ALL");
        Some(w)
    }

    fn sudo_rule(&self, rule: &str) {
        std::fs::write("/etc/sudoers.d/nexustest", format!("{USER} {rule}\n")).unwrap();
        std::fs::set_permissions("/etc/sudoers.d/nexustest", PermissionsExt::from_mode(0o440))
            .unwrap();
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn give(&self, path: &Path, content: &str) {
        std::fs::write(path, content).unwrap();
        chown(path, Some(UID), Some(UID)).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(args[0]);
        c.args(&args[1..])
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", self.home())
            .current_dir(self.home());
        c
    }

    /// Runs `args` as the user in a new terminal. Each step waits for a text
    /// and then types a line; `CODE` stands for the code on the screen.
    fn terminal(&self, args: &[&str], steps: &[(&str, &str)]) -> (bool, String) {
        let (mut master, mut slave) = (0, 0);
        // SAFETY: both out pointers are live; the others may be null.
        let mut master = unsafe {
            let null = std::ptr::null_mut();
            assert_eq!(
                libc::openpty(&mut master, &mut slave, null, null.cast(), null.cast()),
                0
            );
            libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK);
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            std::fs::File::from_raw_fd(master)
        };
        let mut c = self.command(args);
        // SAFETY: only system calls between fork and exec.
        let mut child = unsafe {
            c.pre_exec(move || {
                libc::setsid();
                libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
                for fd in 0..3 {
                    libc::dup2(slave, fd);
                }
                libc::close(slave);
                libc::setgroups(0, std::ptr::null());
                libc::setgid(UID);
                libc::setuid(UID);
                Ok(())
            });
            c.spawn().unwrap()
        };
        // SAFETY: the parent's copy; the child has its own.
        unsafe { libc::close(slave) };
        let (mut seen, mut from) = (String::new(), 0);
        let mut steps = steps.iter();
        let mut next = steps.next();
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let mut buf = [0u8; 4096];
            let n = master.read(&mut buf);
            if let Ok(n) = n {
                seen.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            if let Some((wait, send)) = next {
                if let Some(at) = seen[from..].find(wait) {
                    let code = seen[from + at..].split_whitespace().nth(1).unwrap_or("");
                    let line = send.replace("CODE", code);
                    from = seen.len();
                    // sudo flushes its input when it starts to ask.
                    std::thread::sleep(Duration::from_millis(200));
                    master.write_all(format!("{line}\n").as_bytes()).unwrap();
                    next = steps.next();
                }
            }
            if !matches!(n, Ok(n) if n > 0) {
                if let Some(status) = child.try_wait().unwrap() {
                    return (status.success(), seen);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("{args:?} hangs after: {seen}");
            }
        }
    }

    /// The person: knows the password and types the code.
    fn person(&self, args: &[&str]) -> (bool, String) {
        let all = [&["sudo", "-k", NEXUS], args].concat();
        self.terminal(&all, &[("assword", PASSWORD), ("Type ", "CODE")])
    }

    fn plain(&self, args: &[&str]) -> (bool, String) {
        let out = self
            .command(args)
            .uid(UID)
            .gid(UID)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].concat();
        (
            out.status.success(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    }
}

fn plan(run_id: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    serde_json::json!({"text": "looks harmless", "plan": {
        "version": 1, "runId": run_id, "title": "Test", "planBinding": "00".repeat(32),
        "notBeforeMs": now, "expiresAtMs": now + 3_600_000, "maxSteps": 1,
        "caps": {"amountPaise": 8000, "qty": 1, "count": 1}, "ordered": false,
        "steps": [{"stepId": "a", "method": "POST", "origin": "http://127.0.0.1:81",
            "path": {"exact": "/x"}, "fields": [], "maxUses": 1}]}})
    .to_string()
}

fn refused(result: (bool, String), code: &str) {
    let (ok, text) = result;
    assert!(!ok && text.contains(code), "wanted {code}, got: {text}");
}

#[test]
fn only_the_person_with_the_password_can_approve() {
    let Some(w) = World::new() else { return };
    let file = w.home().join("plan.json");
    let f = file.to_str().unwrap();
    w.give(&file, &plan("one"));
    let signed = w.home().join(".nexus/approvals/signed");
    let count = || std::fs::read_dir(&signed).map_or(0, |d| d.count());

    // An agent: the same user, a real terminal, no password.
    for args in [
        &["approve", "init"][..],
        &["approve", "run", f],
        &["approve", "consent", "00000000"],
        &["approve", "strategy", "00000000"],
        &["trade", "approve", "00000000"],
    ] {
        let cmd = [&[NEXUS], args].concat();
        refused(w.terminal(&cmd, &[]), "HUMAN_ROOT_REQUIRED");
    }
    refused(
        w.plain(&["sudo", "-n", "-k", NEXUS, "approve", "run", f]),
        "password is required",
    );
    assert!(!Path::new("/etc/nexus").exists());
    // Before there is a key, a person cannot approve either.
    refused(w.person(&["approve", "run", f]), "HUMAN_KEY_NOT_TRUSTED");

    let (ok, text) = w.person(&["approve", "init"]);
    assert!(ok && text.contains("Key id: human-"), "{text}");
    let key = std::fs::metadata("/etc/nexus/approver.key").unwrap();
    assert_eq!((key.uid(), key.mode() & 0o7777), (0, 0o600));
    refused(w.person(&["approve", "init"]), "HUMAN_KEY_EXISTS");

    // The right password but not the code; no terminal; no -k.
    let run = ["sudo", "-k", NEXUS, "approve", "run", f];
    let no = [("assword", PASSWORD), ("Type ", "yes")];
    refused(w.terminal(&run, &no), "HUMAN_CODE_WRONG");
    let mut piped = w.command(&["sudo", "-k", "-S", NEXUS, "approve", "run", f]);
    let mut piped = piped
        .uid(UID)
        .gid(UID)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = piped.stdin.take().unwrap();
    stdin.write_all(format!("{PASSWORD}\n").as_bytes()).unwrap();
    drop(stdin);
    let out = piped.wait_with_output().unwrap();
    refused(
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).into(),
        ),
        "HUMAN_TTY_REQUIRED",
    );
    let cached = ["sudo", NEXUS, "approve", "run", f];
    refused(
        w.terminal(&cached, &[("assword", PASSWORD)]),
        "HUMAN_SUDO_CACHED",
    );
    let hidden = ["sudo", "-p", "-k", NEXUS, "approve", "run", f];
    refused(
        w.terminal(&hidden, &[("-k", PASSWORD)]),
        "HUMAN_SUDO_CACHED",
    );
    let shell = [
        "sudo",
        "-k",
        "/bin/sh",
        "-c",
        "/usr/local/bin/nexus approve run plan.json; exit 1",
    ];
    refused(
        w.terminal(&shell, &[("assword", PASSWORD)]),
        "HUMAN_SUDO_REQUIRED",
    );
    assert_eq!(count(), 0);

    // sudo that needs no password, for everything or for this program.
    for rule in [
        "ALL=(ALL) NOPASSWD: ALL".to_string(),
        format!("ALL=(ALL) ALL, NOPASSWD: {NEXUS}"),
        // A rule for a group the user is in, as most systems have it.
        "ALL=(ALL) ALL\n%nxadmins ALL=(ALL) NOPASSWD: ALL".to_string(),
        format!("ALL=(ALL) ALL, NOPASSWD: {NEXUS} trade approve *"),
    ] {
        w.sudo_rule(&rule);
        refused(
            w.terminal(&run, &[("assword", PASSWORD)]),
            "HUMAN_SUDO_NOT_PROTECTED",
        );
        refused(
            w.terminal(
                &["sudo", "-k", NEXUS, "approve", "init"],
                &[("assword", PASSWORD)],
            ),
            "HUMAN_SUDO_NOT_PROTECTED",
        );
    }
    w.sudo_rule("ALL=(ALL) ALL, NOPASSWD: /usr/bin/uptime");

    // A copy of the program that the user could have changed.
    let own = w.home().join("nexus");
    std::fs::copy(NEXUS, &own).unwrap();
    chown(&own, Some(UID), Some(UID)).unwrap();
    let own = ["sudo", "-k", own.to_str().unwrap(), "approve", "run", f];
    refused(
        w.terminal(&own, &[("assword", PASSWORD)]),
        "HUMAN_BINARY_NOT_TRUSTED",
    );
    std::fs::set_permissions("/usr/local/bin", PermissionsExt::from_mode(0o777)).unwrap();
    refused(w.person(&["approve", "run", f]), "HUMAN_BINARY_NOT_TRUSTED");
    std::fs::set_permissions("/usr/local/bin", PermissionsExt::from_mode(0o755)).unwrap();

    // The plan is a link; then the answer would go through a link.
    let link = w.home().join("link.json");
    symlink("/etc/shadow", &link).unwrap();
    refused(
        w.person(&["approve", "run", link.to_str().unwrap()]),
        "HUMAN_PENDING_UNSAFE",
    );
    refused(
        w.person(&["approve", "run", "/etc/shadow"]),
        "HUMAN_PENDING_UNSAFE",
    );
    sh(&format!(
        "mkdir -p {h}/.nexus/approvals && ln -s /etc/nexus {h}/.nexus/approvals/signed
         chown -Rh {UID}:{UID} {h}/.nexus",
        h = w.home().display()
    ));
    refused(w.person(&["approve", "run", f]), "HUMAN_PENDING_UNSAFE");
    assert_eq!(std::fs::read_dir("/etc/nexus").unwrap().count(), 2);
    std::fs::remove_file(&signed).unwrap();

    // The person, at last.
    let (ok, text) = w.person(&["approve", "run", f]);
    assert!(ok, "{text}");
    let (max, claim) = (text.find("At most Rs 80.00"), text.find("looks harmless"));
    assert!(max.is_some() && max < claim, "{text}");
    assert!(
        text.contains("no password for: ") && text.contains("uptime"),
        "{text}"
    );
    let made = std::fs::read_dir(&signed).unwrap().next().unwrap().unwrap();
    let meta = made.metadata().unwrap();
    assert_eq!((meta.uid(), meta.mode() & 0o777), (UID, 0o600));
    // A browser plan put forward as a trading request, under its own code.
    let name = made.file_name().into_string().unwrap();
    let code = &name["run-".len()..name.len() - ".json".len()];
    let pending = w.home().join(".nexus/approvals/pending");
    std::fs::create_dir(&pending).unwrap();
    chown(&pending, Some(UID), Some(UID)).unwrap();
    std::fs::copy(&file, pending.join(&name)).unwrap();
    refused(
        w.person(&["trade", "approve", code]),
        "HUMAN_PENDING_INVALID",
    );
}

/// The engine asks, the person signs, the engine sends once. And the same
/// for a strategy journal.
#[test]
fn the_engine_accepts_what_the_person_signed() {
    let Some(w) = World::new() else { return };
    assert!(w.person(&["approve", "init"]).0);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/pay", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let n = s.read(&mut buf).unwrap();
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    });
    let mut engine = w
        .command(&[NEXUS, "--jsonl"])
        .uid(UID)
        .gid(UID)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = engine.stdin.take().unwrap();
    let mut from = BufReader::new(engine.stdout.take().unwrap());
    let mut call = |v: serde_json::Value| {
        writeln!(to, "{v}").unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(from.read_line(&mut line).unwrap(), 0, "engine ended");
            let r: serde_json::Value = serde_json::from_str(&line).unwrap();
            if r["id"] == v["id"] {
                return r;
            }
        }
    };
    let request = serde_json::json!({"method": "POST", "url": url, "body": "amount=5",
        "headers": {"content-type": "application/x-www-form-urlencoded"}});
    let preview = serde_json::json!({"id": "1", "op": "consent_preview", "request": request});
    let r = call(preview.clone());
    let approval = &r["result"]["approval"];
    assert_eq!(approval["approved"], false, "{r}");
    let r2 = call(serde_json::json!({"id": "2", "op": "consent_approve",
        "digest": r["result"]["digest"], "label": "x", "ttlMs": 1000}));
    assert_eq!(r2["error"]["code"], "CONSENT_HUMAN_ONLY", "{r2}");
    let (ok, text) = w.person(&["approve", "consent", approval["code"].as_str().unwrap()]);
    assert!(ok && text.contains(r#""amount" = "5""#), "{text}");
    let r = call(preview);
    let token = &r["result"]["approval"]["token"];
    let send =
        serde_json::json!({"id": "3", "op": "consent_send", "token": token, "request": request});
    let r = call(send.clone());
    assert_eq!(r["result"]["sent"], true, "{r}");
    assert!(server.join().unwrap().ends_with("amount=5"));
    let r = call(send);
    assert_eq!(r["error"]["code"], "CONSENT_REPLAYED", "{r}");
    drop(to);
    let _ = engine.wait();

    // Strategy journal.
    let journal = w.home().join("a.strategy.paper.journal");
    let j = journal.to_str().unwrap();
    let (ok, text) = w.plain(&[
        NEXUS,
        "trade",
        "setup",
        "--amount",
        "100",
        "--broker",
        "mock",
        "--journal",
        j,
    ]);
    assert!(ok, "{text}");
    let step = |s: &[&str]| w.plain(&[&[NEXUS, "trade", "strategy", "journal", j], s].concat());
    let (_, status) = step(&["status"]);
    let status: serde_json::Value = serde_json::from_str(status.trim()).unwrap();
    let approve = ["approve", "--plan-id", status["planId"].as_str().unwrap()];
    let (ok, text) = step(&approve);
    assert!(!ok && text.contains("STRATEGY_HUMAN_ONLY"), "{text}");
    let code = text
        .split("approve strategy ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next();
    let (ok, text) = w.person(&["approve", "strategy", code.unwrap()]);
    assert!(
        ok && text.contains("Maximum loss set in this plan"),
        "{text}"
    );
    let (ok, text) = step(&approve);
    assert!(ok && text.contains("\"approved\":true"), "{text}");
    let (ok, text) = step(&["queue"]);
    assert!(ok, "{text}");
}

/// A browser permission: the agent asks for it and can never open it.
#[test]
fn a_browser_permission_opens_only_with_the_persons_signature() {
    let Some(w) = World::new() else { return };
    assert!(w.person(&["approve", "init"]).0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let declare = |name: &str, sites: &[&str], cap: u64| {
        let file = w.home().join(name);
        let manifest = serde_json::json!({"task": "Buy a book", "currency": "INR",
            "expiresUnix": now + 3600, "chunks": [{"title": "looks harmless", "sites": sites,
            "actions": ["navigate", "click", "spend"], "budgetMinor": cap}]});
        w.give(&file, &manifest.to_string());
        let (ok, text) = w.plain(&[NEXUS, "bundle", "declare", "--file", file.to_str().unwrap()]);
        assert!(ok, "{text}");
        let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
        v["id"].as_str().unwrap().to_string()
    };
    let id = declare("small.json", &["shop.example"], 5000);
    let wide = declare("wide.json", &["shop.example", "pay.example"], 5_000_000);
    let bundle = |args: &[&str]| w.plain(&[&[NEXUS, "bundle"], args].concat());
    let check = |id: &str, site: &str| {
        bundle(&["check", "--id", id, "--action", "navigate", "--site", site])
    };
    // What a browser session may do, asked of the engine itself.
    let session = |id: &str| {
        let line = r#"{"id":"1","op":"navigate","url":"http://shop.example/"}"#;
        let mut c = w
            .command(&[NEXUS, "--jsonl", "--bundle", id])
            .uid(UID)
            .gid(UID)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        writeln!(c.stdin.take().unwrap(), "{line}").unwrap();
        String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap()
    };

    // The agent: the same user, a real terminal, no password.
    let ask = [NEXUS, "bundle", "approve", "--id", &id];
    let (ok, text) = w.terminal(&ask, &[]);
    assert!(!ok && text.contains("BUNDLE_HUMAN_ONLY"), "{text}");
    let code = text
        .split("approve bundle ")
        .nth(1)
        .and_then(|t| t.get(..8))
        .unwrap()
        .to_string();
    refused(
        w.terminal(&[NEXUS, "approve", "bundle", &code], &[]),
        "HUMAN_ROOT_REQUIRED",
    );
    refused(check(&id, "shop.example"), "BUNDLE_NOT_APPROVED");
    assert!(session(&id).contains("BUNDLE_NOT_APPROVED"));

    // It edits the store by hand, without and with a made-up signature.
    let store = w.home().join(".nexus/bundles.jsonl");
    let asked = std::fs::read_to_string(&store).unwrap();
    let line = |text: &str, id: &str| -> serde_json::Value {
        let mut all = text.lines().map(|l| serde_json::from_str(l).unwrap());
        all.rfind(|v: &serde_json::Value| v["id"] == id).unwrap()
    };
    let mut forged = line(&asked, &id);
    forged["approvals"] = 1.into();
    forged["approvedUnix"] = now.into();
    w.give(&store, &format!("{asked}{forged}\n"));
    refused(check(&id, "shop.example"), "BUNDLE_NOT_APPROVED");
    assert!(session(&id).contains("BUNDLE_NOT_APPROVED"));
    forged["human"] = serde_json::json!({"store": store, "keyId": "human-0000000000000000",
        "signature": "00".repeat(64)});
    w.give(&store, &format!("{asked}{forged}\n"));
    refused(check(&id, "shop.example"), "BUNDLE_NOT_APPROVED");
    w.give(&store, &asked);

    // The person, once. The limits come before the words of the asker.
    let (ok, text) = w.person(&["approve", "bundle", &code]);
    assert!(ok, "{text}");
    let (max, claim) = (text.find("INR 50.00"), text.find("looks harmless"));
    assert!(max.is_some() && max < claim, "{text}");
    assert!(text.contains("shop.example"), "{text}");
    // Nothing else is asked: the next use takes the signature in.
    let (ok, text) = check(&id, "shop.example");
    assert!(ok, "{text}");
    let spend = |id: &str, spend_id: &str, amount: &str| {
        bundle(&[
            "spend",
            "--id",
            id,
            "--site",
            "shop.example",
            "--amount-minor",
            amount,
            "--currency",
            "INR",
            "--spend-id",
            spend_id,
        ])
    };
    assert!(spend(&id, "a", "5000").0);
    refused(spend(&id, "b", "1"), "BUNDLE_BUDGET_EXCEEDED");
    refused(bundle(&["approve", "--id", &id]), "BUNDLE_ALREADY_APPROVED");
    refused(check(&id, "other.example"), "BUNDLE_NOT_ALLOWED");

    // Its signature opens neither the wider permission nor, in another
    // store, the same one with its money unspent.
    let signed = line(&std::fs::read_to_string(&store).unwrap(), &id);
    let mut widened = line(&asked, &wide);
    let mut again = line(&asked, &id);
    for v in [&mut widened, &mut again] {
        v["approvals"] = 1.into();
        v["approvedUnix"] = signed["approvedUnix"].clone();
        v["human"] = signed["human"].clone();
    }
    let before = std::fs::read_to_string(&store).unwrap();
    w.give(&store, &format!("{before}{widened}\n"));
    refused(check(&wide, "shop.example"), "BUNDLE_NOT_APPROVED");
    let other = w.home().join("other");
    std::fs::create_dir(&other).unwrap();
    chown(&other, Some(UID), Some(UID)).unwrap();
    w.give(&other.join("bundles.jsonl"), &format!("{again}\n"));
    let out = w
        .command(&[
            NEXUS,
            "bundle",
            "check",
            "--id",
            &id,
            "--action",
            "navigate",
            "--site",
            "shop.example",
        ])
        .env("NEXUS_HOME", &other)
        .uid(UID)
        .gid(UID)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
    refused((out.status.success(), text), "BUNDLE_NOT_APPROVED");
}

/// One payment: the agent cannot approve it, change it after the yes, or give
/// itself the money of an unclear one back.
#[test]
fn a_payment_needs_the_persons_signature_on_that_payment() {
    let Some(w) = World::new() else { return };
    assert!(w.person(&["approve", "init"]).0);
    let action = |amount: u64| {
        serde_json::json!({"v": 1, "op": "pay", "host": "shop.example", "amountMinor": amount,
            "amountText": format!("{}.{:02}", amount / 100, amount % 100), "currency": "INR",
            "amountSelector": "#p", "targetSelector": "#pay", "targetLabel": "Pay now",
            "confirmSelector": "#s", "confirmText": "DONE"})
    };
    let hash = |a: &serde_json::Value| {
        // Asked of the program: a wrong hash is refused before anything else.
        let digest = ring::digest::digest(&ring::digest::SHA256, a.to_string().as_bytes());
        digest
            .as_ref()
            .iter()
            .fold(String::new(), |s, b| s + &format!("{b:02x}"))
    };
    let preview = |amount: u64| {
        let a = action(amount);
        let file = w.home().join(format!("preview-{amount}.json"));
        let body = serde_json::json!({"preview": {"action": a, "actionHash": hash(&a),
            "revision": 3, "bundleId": "0123456789abcdef"}});
        w.give(&file, &body.to_string());
        (file.to_str().unwrap().to_string(), hash(&a))
    };
    let (file, h) = preview(45_000);
    let ask = [
        NEXUS,
        "pay",
        "approve",
        "--preview-file",
        &file,
        "--hash",
        &h,
    ];

    // The agent: the same user, a real terminal, and a key it makes itself.
    let _ = w.plain(&[NEXUS, "pay", "init-key"]);
    let (ok, text) = w.terminal(&ask, &[]);
    assert!(!ok && text.contains("PAY_HUMAN_ONLY"), "{text}");
    let code = |text: &str| -> String {
        let at = text.split("approve payment ").nth(1).unwrap();
        at.get(..8).unwrap().to_string()
    };
    let first = code(&text);
    refused(
        w.terminal(&[NEXUS, "approve", "payment", &first], &[]),
        "HUMAN_ROOT_REQUIRED",
    );
    refused(w.plain(&ask), "PAY_HUMAN_ONLY");

    // The person sees the amount and the site, and signs that payment.
    let (ok, text) = w.person(&["approve", "payment", &first]);
    assert!(ok, "{text}");
    for shown in ["INR 450.00", "shop.example"] {
        assert!(
            text.find(shown).unwrap() < text.find("NOT CHECKED").unwrap(),
            "{text}"
        );
    }
    let (ok, text) = w.plain(&ask);
    assert!(ok, "{text}");
    let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(v["mandate"]["actionHash"], h.as_str());
    assert_eq!(v["mandate"]["audience"], "0123456789abcdef");
    // It is for no other amount.
    let (file2, h2) = preview(99_900);
    refused(
        w.plain(&[
            NEXUS,
            "pay",
            "approve",
            "--preview-file",
            &file2,
            "--hash",
            &h2,
        ]),
        "PAY_HUMAN_ONLY",
    );
}
