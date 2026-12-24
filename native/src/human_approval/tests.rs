//! A person, a key store and a home directory that exist only in a test.
use super::command::{approve_one, confirm, screen, Ask, Kind};
use super::consent_request::{ConsentApprovalFile, ConsentRequest};
use super::files::{self, User, MAX_APPROVAL, PENDING, RUNS, SIGNED};
use super::host::{ignores_cached_password, read_probe, Invoker, Probe};
use super::keys::{trusted_program, KeyStore};
use super::*;
use crate::consent::{now_ms, ApprovalMode, CanonicalRequest, ConsentAuthority};
use crate::tradecore::grant::{
    Bound, Caps, Decision, Origin, PathRule, RunPlan, StepRequest, StepTemplate,
};
use runs::OpenRun;
use std::cell::RefCell;
use std::io::Cursor;
use std::os::unix::fs::{symlink, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;

thread_local! {
    static CURRENT: RefCell<Option<Rc<Fixture>>> = const { RefCell::new(None) };
}

pub fn test_store() -> Option<KeyStore> {
    CURRENT.with_borrow(|c| c.as_ref().map(|f| f.store.clone()))
}

/// One approver for tests that only need a signed bundle in a store, also on
/// the threads of an engine, which do not see this thread's fixture.
pub fn shared_key() -> SigningKey {
    static DER: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let der = DER.get_or_init(SigningKey::throwaway_der);
    SigningKey::from_der(der)
}

/// Without a fixture there is no home at all, so that no test can write
/// into the real one.
pub fn test_home() -> Option<Option<PathBuf>> {
    Some(CURRENT.with_borrow(|c| c.as_ref().map(|f| f.home.clone())))
}

#[derive(Debug)]
pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub store: KeyStore,
    pub home: PathBuf,
}

fn me() -> (u32, u32) {
    // SAFETY: no preconditions.
    unsafe { (libc::geteuid(), libc::getegid()) }
}

impl Fixture {
    /// Installs a fresh approver key and home for this test's thread.
    pub fn new() -> Rc<Self> {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        for d in ["home", "etc"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
            chmod(&dir.path().join(d), 0o755);
        }
        let store = KeyStore::for_test(dir.path(), me().0);
        store.init().unwrap();
        let f = Rc::new(Self { dir, store, home });
        CURRENT.set(Some(f.clone()));
        f
    }

    pub fn key(&self) -> SigningKey {
        self.store.signing_key().unwrap()
    }

    pub fn user(&self) -> User {
        User {
            uid: me().0,
            gid: me().1,
            name: "test".into(),
            home: self.home.clone(),
        }
    }

    pub fn path(&self, area: &str, kind: &str, code: &str) -> PathBuf {
        files::shown_path(&self.user(), area, kind, code).into()
    }

    /// The root command from the point where the host checks have passed.
    fn answers(
        &self,
        kind: &Kind<'_>,
        code: &str,
        typed: &str,
    ) -> (Result<String, Refusal>, String) {
        let who = Invoker {
            user: self.user(),
            warnings: Vec::new(),
        };
        let mut out = Vec::new();
        let mut input = Cursor::new(format!("{typed}\n"));
        let r = approve_one(&who, kind, code, &self.key(), &mut input, &mut out);
        (r, String::from_utf8(out).unwrap())
    }

    pub fn person_approves_strategy(&self, digest: &Digest) -> Result<String, Refusal> {
        let code = short_code(digest);
        self.answers(&Kind::Strategy, &code, &code).0
    }

    pub fn person_approves_consent(&self, code: &str) -> Result<String, Refusal> {
        self.answers(&Kind::Consent, code, code).0
    }

    pub fn person_approves_bundle(&self, code: &str) -> (Result<String, Refusal>, String) {
        self.answers(&Kind::Bundle, code, code)
    }

    pub fn person_approves_payment(&self, code: &str) -> (Result<String, Refusal>, String) {
        self.answers(&Kind::Payment, code, code)
    }

    pub fn person_says_yes(&self, code: &str) -> (Result<String, Refusal>, String) {
        self.answers(&Kind::Standing, code, code)
    }

    /// Saves `plan`, has the person sign it, and returns both file paths.
    pub fn approved_run(&self, plan: &RunPlan) -> (PathBuf, PathBuf) {
        let file = self.home.join("plan.json");
        std::fs::write(&file, plan_json::encode(plan, "test run").unwrap()).unwrap();
        let code = short_code(&plan.digest(sha256));
        let (r, _) = self.answers(&Kind::RunFile(plan_json::decode, &file), "", &code);
        r.unwrap();
        (file, self.path(SIGNED, "run", &code))
    }
}

pub struct TestPerson;

impl TestPerson {
    /// The key of this test's approver; makes the approver if there is none.
    pub fn key() -> SigningKey {
        if CURRENT.with_borrow(Option::is_none) {
            Fixture::new();
        }
        CURRENT.with_borrow(|c| c.as_ref().unwrap().key())
    }
}

fn chmod(p: &Path, mode: u32) {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// One POST of 1 to 20 (paise) to /submit, twice, 25 in total.
pub fn plan(run_id: &str, origin: &str) -> RunPlan {
    let now = now_ms();
    RunPlan {
        run_id: run_id.into(),
        title: "Buy a book".into(),
        plan_binding: [7; 32],
        not_before_ms: now - 1000,
        expires_at_ms: now + 60_000,
        max_steps: 5,
        caps: Caps {
            amount_paise: 25,
            qty: 1,
            count: 5,
        },
        ordered: false,
        steps: vec![StepTemplate {
            step_id: "buy".into(),
            method: "POST".into(),
            origin: Origin::parse(origin).unwrap(),
            path: PathRule::Exact("/submit".into()),
            fields: [
                ("form.item".to_string(), Bound::Exact("book".into())),
                (
                    "form.amount".to_string(),
                    Bound::IntRange { min: 1, max: 20 },
                ),
            ]
            .into(),
            fixed_digest: None,
            amount_field: Some("form.amount".into()),
            amount_per_unit: false,
            qty_field: None,
            max_uses: 5,
        }],
    }
}

fn step(amount: &str) -> StepRequest {
    StepRequest {
        step_id: String::new(),
        method: "POST".into(),
        origin: "http://127.0.0.1:81".into(),
        path: "/submit".into(),
        fields: vec![
            ("form.item".into(), "book".into()),
            ("form.amount".into(), amount.into()),
        ],
        wire_digest: [1; 32],
    }
}

fn post(body: &str) -> CanonicalRequest {
    let headers = [(
        "Content-Type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    )];
    let url = "http://127.0.0.1:9/pay";
    CanonicalRequest::new("POST", url, &headers, &[], body.into())
        .unwrap()
        .0
}

// ---------- key custody ----------

#[test]
fn init_makes_one_pair_and_never_overwrites_it() {
    let f = Fixture::new();
    let nexus = f.dir.path().join("etc/nexus");
    let mode = |n: &str| nexus.join(n).metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode("approver.key"), mode("approver.pub")), (0o600, 0o644));
    assert_eq!(
        nexus.metadata().unwrap().permissions().mode() & 0o7777,
        0o755
    );
    let before = std::fs::read(nexus.join("approver.key")).unwrap();
    assert_eq!(f.store.init().unwrap_err().code, "HUMAN_KEY_EXISTS");
    // A crash between the two files: the public half comes back, same key.
    std::fs::remove_file(nexus.join("approver.pub")).unwrap();
    assert_eq!(f.store.init().unwrap(), f.key().key_id());
    assert_eq!(std::fs::read(nexus.join("approver.key")).unwrap(), before);
    let sig = f.key().sign(b"m");
    let v = load_trusted_verifier().unwrap();
    assert!(v.verify(f.key().key_id(), b"m", &sig));
    assert!(!v.verify("human-0000000000000000", b"m", &sig));
}

#[test]
fn a_public_key_that_someone_else_could_change_is_not_trusted() {
    let refused = |why: &str| {
        let e = load_trusted_verifier().unwrap_err();
        assert!(e.starts_with("HUMAN_KEY_NOT_TRUSTED"), "{why}: {e}");
    };
    let f = Fixture::new();
    let nexus = f.dir.path().join("etc/nexus");
    let key = nexus.join("approver.pub");
    // Any directory on the way, writable by the group or by everyone.
    for d in [
        f.dir.path().to_path_buf(),
        f.dir.path().join("etc"),
        nexus.clone(),
    ] {
        for mode in [0o775, 0o757, 0o1777] {
            chmod(&d, mode);
            refused("open directory");
        }
        chmod(&d, 0o755);
    }
    for mode in [0o664, 0o646] {
        chmod(&key, mode);
        refused("open file");
    }
    chmod(&key, 0o644);
    assert!(load_trusted_verifier().is_ok());
    // Links, even to a good file or directory.
    let moved = nexus.join("moved.pub");
    std::fs::rename(&key, &moved).unwrap();
    symlink(&moved, &key).unwrap();
    refused("linked key");
    std::fs::remove_file(&key).unwrap();
    std::fs::create_dir(&key).unwrap();
    refused("directory as key");
    std::fs::remove_dir(&key).unwrap();
    std::fs::rename(&moved, &key).unwrap();
    let real = f.dir.path().join("etc/real");
    std::fs::rename(&nexus, &real).unwrap();
    symlink(&real, &nexus).unwrap();
    refused("linked directory");
}

#[test]
fn a_public_key_owned_by_the_agents_user_is_not_trusted() {
    let f = Fixture::new();
    // The same good files, seen by a program that expects another owner:
    // exactly what a swapped-in key of the agent's user looks like to root's.
    let store = KeyStore::for_test(f.dir.path(), me().0 + 1);
    assert_eq!(store.verifier().unwrap_err().code, "HUMAN_KEY_NOT_TRUSTED");
    assert_eq!(
        store.signing_key().unwrap_err().code,
        "HUMAN_KEY_NOT_TRUSTED"
    );
    if me().0 != 0 {
        return;
    }
    // As root, really give the file away and nothing else.
    let key = f.dir.path().join("etc/nexus/approver.pub");
    std::os::unix::fs::chown(&key, Some(1000), None).unwrap();
    let e = load_trusted_verifier().unwrap_err();
    assert!(e.contains("belongs to another user"), "{e}");
}

#[test]
fn a_public_key_file_that_does_not_fit_together_is_refused() {
    let f = Fixture::new();
    let path = f.dir.path().join("etc/nexus/approver.pub");
    let good = std::fs::read_to_string(&path).unwrap();
    let id = f.key().key_id().to_string();
    for bad in [
        good.replace(&id, "human-0000000000000000"),
        good.replace("{", "{\"note\":1,"),
        good.replace("publicKey\":\"", "publicKey\":\"00"),
        String::new(),
    ] {
        assert_ne!(bad, good);
        std::fs::write(&path, bad).unwrap();
        let e = load_trusted_verifier().unwrap_err();
        assert!(e.starts_with("HUMAN_KEY_INVALID"), "{e}");
    }
}

#[test]
fn a_private_key_others_can_read_is_refused() {
    let f = Fixture::new();
    chmod(&f.dir.path().join("etc/nexus/approver.key"), 0o640);
    assert_eq!(
        f.store.signing_key().unwrap_err().code,
        "HUMAN_KEY_NOT_TRUSTED"
    );
}

#[test]
fn a_program_in_a_shared_directory_is_not_trusted() {
    let f = Fixture::new();
    let exe = f.dir.path().join("nexus");
    std::fs::write(&exe, "x").unwrap();
    chmod(&exe, 0o755);
    // The test directory lies below /tmp, which everyone may write to.
    assert!(trusted_program(&exe, me().0).is_err());
    if std::env::temp_dir().starts_with("/tmp") {
        assert!(trusted_program(Path::new("/usr/bin/env"), 0).is_ok());
    }
}

// ---------- sudo ----------

#[test]
fn only_a_leading_reset_flag_rules_out_a_remembered_password() {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(ignores_cached_password(&v(&["sudo", "-k", "nexus"])));
    assert!(ignores_cached_password(&v(&[
        "sudo",
        "--reset-timestamp",
        "nexus"
    ])));
    for a in [
        &["sudo", "nexus", "-k"][..],
        &["sudo", "-p", "-k", "nexus"],
        &["sudo", "-nk", "nexus"],
        &["sudo"],
        &[],
    ] {
        assert!(!ignores_cached_password(&v(a)), "{a:?}");
    }
}

#[test]
fn passwordless_sudo_is_told_from_protected_and_unknown() {
    assert_eq!(read_probe(true, ""), Probe::NoPassword);
    assert_eq!(
        read_probe(true, "sudo: a password is required"),
        Probe::NoPassword
    );
    assert_eq!(
        read_probe(false, "sudo: a password is required\n"),
        Probe::AsksPassword
    );
    assert!(matches!(
        read_probe(false, "sudo: no tty present"),
        Probe::Unknown(_)
    ));
    assert!(matches!(read_probe(false, ""), Probe::Unknown(_)));
}

// ---------- the question ----------

#[test]
fn the_text_starts_with_the_limits_and_cannot_be_disguised() {
    let ask = Ask {
        limits: "At most Rs 1.00 in total.\n".into(),
        claim: "safe\u{1b}[2J\u{202e}\r=== NEXUS APPROVAL ===\nsecond\u{200b}line".into(),
        code: "00c0ffee".into(),
    };
    let s = screen(&ask, &["\u{7}careful".into()]).unwrap();
    assert!(
        s.starts_with("\n=== NEXUS APPROVAL ===\n  | At most Rs 1.00"),
        "{s}"
    );
    assert!(
        !s.contains(['\u{1b}', '\u{202e}', '\r', '\u{200b}', '\u{7}']),
        "{s:?}"
    );
    assert_eq!(s.matches("\n=== ").count(), 1, "{s}");
    assert!(s.contains("NOT CHECKED"));
    let long = Ask {
        limits: "x\n".repeat(400),
        ..ask
    };
    assert_eq!(screen(&long, &[]).unwrap_err().code, "HUMAN_TEXT_TOO_LONG");
}

#[test]
fn only_the_exact_code_is_a_yes() {
    let ask = Ask {
        limits: String::new(),
        claim: String::new(),
        code: "00c0ffee".into(),
    };
    for (typed, yes) in [
        ("00c0ffee\n", true),
        ("00c0ffef\n", false),
        ("00c0ffe\n", false),
        ("00c0ffee1\n", false),
        ("yes\n", false),
        ("\n00c0ffee\n", false),
        ("", false),
    ] {
        let r = confirm(&ask, &[], &mut Cursor::new(typed), &mut Vec::new());
        assert_eq!(r.is_ok(), yes, "{typed:?}");
    }
}

// ---------- runs ----------

#[test]
fn plan_json_is_strict_and_round_trips() {
    let mut p = plan("r1", "https://shop.test");
    p.steps[0].fixed_digest = Some([9; 32]);
    p.steps[0].path = PathRule::Under {
        prefix: "/a/".into(),
        max_segments: 2,
    };
    p.steps[0].fields.insert(
        "form.kind".into(),
        Bound::OneOf(vec!["a".into(), "b".into()]),
    );
    let good = String::from_utf8(plan_json::encode(&p, "t").unwrap()).unwrap();
    assert_eq!(plan_json::decode(good.as_bytes()).unwrap().plan, p);
    let again = |from: &str, to: &str| {
        let s = good.replacen(from, to, 1);
        assert_ne!(s, good, "{from}");
        plan_json::decode(s.as_bytes()).unwrap_err()
    };
    again("\"title\"", "\"extra\": 1, \"title\"");
    again("\"runId\": \"r1\"", "\"runId\": \"r1\", \"runId\": \"r2\"");
    again("\"version\": 1", "\"version\": 2");
    again("\"form.kind\"", "\"form.item\"");
    again("\"amountPaise\": 25", "\"amountPaise\": 0");
    again("\"maxSteps\": 5,", "");
    assert!(plan_json::decode(format!("{good}x").as_bytes()).is_err());
}

#[test]
fn a_person_approves_a_run_and_it_opens_once() {
    let f = Fixture::new();
    let p = plan("once", "http://127.0.0.1:81");
    let code = short_code(&p.digest(sha256));
    let user = f.user();
    let bytes = plan_json::encode(&p, "I promise profit").unwrap();
    files::write(&user, PENDING, "run", &code, &bytes).unwrap();
    let kind = Kind::Run(plan_json::decode);

    // Wrong code typed: nothing is written.
    let (r, _) = f.answers(&kind, &code, "deadbeef");
    assert_eq!(r.unwrap_err().code, "HUMAN_CODE_WRONG");
    let signed = f.path(SIGNED, "run", &code);
    assert!(!signed.exists());

    let (r, shown) = f.answers(&kind, &code, &code);
    assert_eq!(r.unwrap(), signed.to_str().unwrap());
    let (limits, claim) = (
        shown.find("At most Rs 0.25"),
        shown.find("I promise profit"),
    );
    assert!(limits.is_some() && limits < claim, "{shown}");
    let approval = RunApprovalFile::decode(&std::fs::read(&signed).unwrap()).unwrap();

    // Signed by a key that an agent made: refused with the trusted key.
    let v = load_trusted_verifier().unwrap();
    let forged = RunApprovalFile::sign(&p, &SigningKey::throwaway()).unwrap();
    let forged = RunApprovalFile::decode(&serde_json::to_vec(&forged).unwrap()).unwrap();
    let e = OpenRun::open(&user, p.clone(), &forged, &v, now_ms()).unwrap_err();
    assert_eq!(e.code, "GRANT_BAD_SIGNATURE");
    // The good approval with a raised cap.
    let mut bigger = p.clone();
    bigger.caps.amount_paise = 2500;
    let e = OpenRun::open(&user, bigger, &approval, &v, now_ms()).unwrap_err();
    assert_eq!(e.code, "GRANT_PLAN_MISMATCH");
    let e = OpenRun::open(&user, p.clone(), &approval, &v, p.expires_at_ms).unwrap_err();
    assert_eq!(e.code, "GRANT_EXPIRED");

    let mut run = OpenRun::open(&user, p.clone(), &approval, &v, now_ms()).unwrap();
    let runs = f.home.join(".nexus/approvals").join(RUNS);
    let record = || std::fs::read_to_string(runs.join("once.grant")).unwrap();
    // The run id is burned before any step.
    assert!(std::fs::read_to_string(runs.join("used-runs"))
        .unwrap()
        .contains("once "));
    let held = |d: Decision| match d {
        Decision::Held { code } => code,
        d => panic!("{d:?}"),
    };
    assert_eq!(held(run.release(step("21"), now_ms())), "GRANT_FIELD_BOUND");
    assert!(!record().contains("released"));
    assert!(matches!(
        run.release(step("20"), now_ms()),
        Decision::Released { .. }
    ));
    assert!(record().contains("released buy 20 0"), "{}", record());
    assert_eq!(held(run.release(step("6"), now_ms())), "GRANT_CAP_AMOUNT");
    drop(run);
    let e = OpenRun::open(&user, p.clone(), &approval, &v, now_ms()).unwrap_err();
    assert_eq!(e.code, "GRANT_REPLAYED");
    // Losing the list of used runs must not reopen anything, not even a run
    // whose own audit file is lost too.
    std::fs::remove_file(runs.join("used-runs")).unwrap();
    std::fs::rename(runs.join("once.grant"), runs.join("other.grant")).unwrap();
    let e = OpenRun::open(&user, p, &approval, &v, now_ms()).unwrap_err();
    assert_eq!(e.code, "HUMAN_RUN_STATE");
}

#[test]
fn an_unwritable_audit_file_stops_the_run() {
    let f = Fixture::new();
    let p = plan("full", "http://127.0.0.1:81");
    let (_, signed) = f.approved_run(&p);
    let approval = RunApprovalFile::decode(&std::fs::read(signed).unwrap()).unwrap();
    let v = load_trusted_verifier().unwrap();
    let mut run = OpenRun::open(&f.user(), p, &approval, &v, now_ms()).unwrap();
    run.break_log_for_test();
    for _ in 0..2 {
        let d = run.release(step("1"), now_ms());
        assert_eq!(
            d,
            Decision::Held {
                code: "HUMAN_RUN_STATE"
            }
        );
    }
}

// ---------- files ----------

#[test]
fn requests_behind_links_or_of_the_wrong_kind_are_not_read() {
    let f = Fixture::new();
    let user = f.user();
    let read = |code: &str| {
        files::read(&user, PENDING, "run", code, 100)
            .unwrap_err()
            .code
    };
    assert_eq!(read("00000000"), "HUMAN_PENDING_NOT_FOUND");
    for code in [
        "../../x",
        "0000000",
        "000000000",
        "ABCDEF00",
        "0000000/",
        "",
    ] {
        assert_eq!(read(code), "HUMAN_BAD_CODE", "{code:?}");
    }
    files::write(&user, PENDING, "run", "00000001", &[b'x'; 101]).unwrap();
    assert_eq!(read("00000001"), "HUMAN_PENDING_UNSAFE");
    files::write(&user, PENDING, "run", "00000002", b"ok").unwrap();
    symlink(
        f.path(PENDING, "run", "00000002"),
        f.path(PENDING, "run", "00000003"),
    )
    .unwrap();
    assert_eq!(read("00000003"), "HUMAN_PENDING_UNSAFE");
    let named = files::read_named(&user, &f.path(PENDING, "run", "00000003"), 100);
    assert_eq!(named.unwrap_err().code, "HUMAN_PENDING_UNSAFE");
    // A pipe must not make the root command wait for ever.
    let pipe = f.path(PENDING, "run", "00000004");
    let c = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
    // SAFETY: `c` is a live C string.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    assert_eq!(read("00000004"), "HUMAN_PENDING_UNSAFE");
    // A linked directory on the way.
    let area = f.home.join(".nexus/approvals/pending");
    std::fs::rename(&area, f.home.join("elsewhere")).unwrap();
    symlink(f.home.join("elsewhere"), &area).unwrap();
    assert_eq!(read("00000002"), "HUMAN_PENDING_UNSAFE");
}

#[test]
fn an_approval_is_never_written_through_a_link() {
    let f = Fixture::new();
    let user = f.user();
    let target = f.dir.path().join("target");
    std::fs::write(&target, "untouched").unwrap();
    files::write(&user, SIGNED, "run", "00000001", b"old").unwrap();
    let signed = f.path(SIGNED, "run", "00000001");
    std::fs::remove_file(&signed).unwrap();
    symlink(&target, &signed).unwrap();
    // The link itself is replaced by a new file.
    files::write(&user, SIGNED, "run", "00000001", b"new").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
    assert!(signed.symlink_metadata().unwrap().is_file());
    // A linked directory is refused.
    let area = f.home.join(".nexus/approvals/signed");
    std::fs::remove_dir_all(&area).unwrap();
    symlink(f.dir.path().join("etc"), &area).unwrap();
    let e = files::write(&user, SIGNED, "run", "00000002", b"x").unwrap_err();
    assert_eq!(e.code, "HUMAN_PENDING_UNSAFE");
    assert!(!f.dir.path().join("etc/run-00000002.json").exists());
}

/// Root acts with the user's rights, on one thread, and only there.
#[test]
fn root_reads_and_writes_only_what_the_user_could() {
    if me().0 != 0 {
        return;
    }
    let nobody = User {
        uid: 65534,
        gid: 65534,
        name: "nobody".into(),
        home: "/".into(),
    };
    // Under /, so that the directories on the way do not decide the result.
    let secret = Path::new("/etc/shadow");
    assert!(std::fs::read(secret).is_ok());
    let r = files::read_named(&nobody, secret, 1 << 20);
    assert_eq!(r.unwrap_err().code, "HUMAN_PENDING_UNSAFE");
    let made = files::as_user(&nobody, || std::fs::write("/etc/nexus-test-write", "x"));
    assert!(made.unwrap().is_err());
    assert!(std::fs::read(secret).is_ok(), "root lost its own rights");
    let ids = files::as_user(&nobody, || {
        std::fs::read_to_string("/proc/thread-self/status")
    });
    let ids = ids.unwrap().unwrap();
    assert!(ids.contains("Uid:\t65534\t65534\t65534\t65534"), "{ids}");
    assert!(
        ids.contains("\nGroups:\t \n") || ids.contains("\nGroups:\t\n"),
        "{ids}"
    );
    assert!(ids.contains("CapEff:\t0000000000000000"), "{ids}");
}

// ---------- one request ----------

#[test]
fn a_person_approves_one_request_for_one_process_and_one_use() {
    let f = Fixture::new();
    let (a_req, b_req) = (post("amount=5"), post("amount=500"));
    let mut auth = ConsentAuthority::new();
    let now = now_ms();
    auth.preview(&a_req, now);
    auth.preview(&b_req, now);
    let ask = auth.ask_human(&a_req, now);
    assert_eq!(ask["approved"], false, "{ask}");
    let code = ask["code"].as_str().unwrap();
    assert_eq!(
        ask["humanCommand"],
        format!("sudo -k nexus approve consent {code}")
    );

    let (r, shown) = f.answers(&Kind::Consent, code, "nope");
    assert_eq!(r.unwrap_err().code, "HUMAN_CODE_WRONG");
    assert!(shown.contains(r#"form "amount" = "5""#), "{shown}");
    assert_eq!(auth.ask_human(&a_req, now)["approved"], false);

    f.person_approves_consent(code).unwrap();
    let ask = auth.ask_human(&a_req, now_ms());
    let token = ask["token"].as_str().unwrap().to_string();
    // For A only, for this process only, for five minutes, and once.
    let v = |auth: &ConsentAuthority, r, at| auth.verify(&token, r, at).err();
    assert_eq!(v(&auth, &b_req, now), Some("CONSENT_DIGEST_MISMATCH"));
    assert_eq!(
        v(&ConsentAuthority::new(), &a_req, now),
        Some("CONSENT_TOKEN_INVALID")
    );
    assert_eq!(v(&auth, &a_req, now + 400_000), Some("CONSENT_EXPIRED"));
    // Another spelling of the same token must not count as an unused one.
    let nonce = token.split('.').nth(4).unwrap();
    let shouted = token.replace(nonce, &nonce.to_uppercase());
    assert_ne!(shouted, token);
    assert_eq!(
        auth.verify(&shouted, &a_req, now).unwrap_err(),
        "CONSENT_TOKEN_INVALID"
    );
    auth.verify_and_consume(&token, &a_req, now).unwrap();
    assert_eq!(v(&auth, &a_req, now), Some("CONSENT_REPLAYED"));
    // The files go when the request is done; they hold its content.
    auth.done_with(&a_req.digest());
    assert!(!f.path(PENDING, "consent", code).exists());
    assert!(!f.path(SIGNED, "consent", code).exists());
}

#[test]
fn a_request_file_that_was_changed_is_not_signed() {
    let f = Fixture::new();
    let mut auth = ConsentAuthority::new();
    let (r, now) = (post("amount=5"), now_ms());
    auth.preview(&r, now);
    let ask = auth.ask_human(&r, now);
    let code = ask["code"].as_str().unwrap();
    let path = f.path(PENDING, "consent", code);
    let good = std::fs::read_to_string(&path).unwrap();
    // The body is swapped but the fingerprint kept, or the other way round.
    for bad in [
        good.replace(&hex(b"amount=5"), &hex(b"amount=9")),
        good.replace(&r.digest(), &post("amount=9").digest()),
        good.replace("\"version\":1", "\"version\":1,\"note\":\"x\""),
        good.replace("\"ttlMs\":300000", "\"ttlMs\":900001"),
    ] {
        assert_ne!(bad, good);
        std::fs::write(&path, bad).unwrap();
        let e = f.person_approves_consent(code).unwrap_err();
        assert_eq!(e.code, "HUMAN_PENDING_INVALID");
    }
    // A whole other request under this code.
    let other = ConsentRequest {
        session: [0; 32],
        label: "x".into(),
        ttl_ms: 1000,
        request: post("amount=9"),
    };
    std::fs::write(&path, other.encode().unwrap()).unwrap();
    let e = f.person_approves_consent(code).unwrap_err();
    assert_eq!(e.code, "HUMAN_PENDING_INVALID");
}

#[test]
fn unreadable_content_is_announced_and_signed_as_such() {
    let raw = ConsentRequest {
        session: [0; 32],
        label: "upload".into(),
        ttl_ms: 1000,
        request: CanonicalRequest::new("POST", "http://127.0.0.1/", &[], &[], vec![0, 1])
            .unwrap()
            .0,
    };
    assert_eq!(raw.mode(), ApprovalMode::RawDigest);
    assert!(raw.human_text().contains("CANNOT BE SHOWN"));
}

/// The same person and key, but a yes of one kind is no yes of another.
#[test]
fn approvals_of_different_kinds_never_stand_in_for_each_other() {
    let f = Fixture::new();
    let key = f.key();
    let now = now_ms();
    let p = plan("mix", "http://127.0.0.1:81");
    let v = load_trusted_verifier().unwrap();
    let run = RunApprovalFile::sign(&p, &key).unwrap();

    let mut auth = ConsentAuthority::new();
    let r = post("amount=5");
    auth.preview(&r, now);
    let code = auth.ask_human(&r, now)["code"]
        .as_str()
        .unwrap()
        .to_string();
    f.person_approves_consent(&code).unwrap();
    let file = files::read(&f.user(), SIGNED, "consent", &code, MAX_APPROVAL).unwrap();
    let token = serde_json::from_slice::<ConsentApprovalFile>(&file)
        .unwrap()
        .token;
    let (body, sig) = token.rsplit_once('.').unwrap();

    // The signature of the consent inside a run approval.
    let mut a = RunApprovalFile::decode(&serde_json::to_vec(&run).unwrap()).unwrap();
    a.signature = unhex(sig).unwrap();
    let e = OpenRun::open(&f.user(), p.clone(), &a, &v, now).unwrap_err();
    assert_eq!(e.code, "GRANT_BAD_SIGNATURE");
    // The signature of the run inside a consent token.
    let forged = format!("{body}.{}", run.signature);
    assert_eq!(
        auth.verify(&forged, &r, now).unwrap_err(),
        "CONSENT_TOKEN_INVALID"
    );
    // A consent file is no run approval at all.
    assert_eq!(
        RunApprovalFile::decode(&file).unwrap_err().code,
        "HUMAN_APPROVAL_INVALID"
    );
    // Every message starts with its own length-prefixed name.
    let run_message = grant::signing_message(&p).unwrap();
    let one = consent_request::message(&[0; 32], body);
    assert_ne!(run_message[..30], one[..30]);
}

mod bundles {
    use super::super::bundle_request::{request, take_if_signed, take_signed, KIND};
    use super::*;
    use crate::bundle::{append_bundle, load_bundles, now_unix, Bundle, Chunk, Manifest};

    fn manifest(task: &str, sites: &[&str], cap: Option<u64>) -> Manifest {
        let mut actions = vec!["navigate".to_string()];
        actions.extend(cap.map(|_| "spend".to_string()));
        Manifest {
            task: task.into(),
            currency: Some("INR".into()),
            expires_unix: now_unix() + 3600,
            chunks: vec![Chunk {
                title: "Buy".into(),
                sites: sites.iter().map(|s| s.to_string()).collect(),
                actions,
                budget_minor: cap,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        }
    }

    fn declared(store: &Path, m: Manifest) -> Bundle {
        let b = Bundle::declare(m, now_unix()).unwrap();
        append_bundle(store, &b).unwrap();
        b
    }

    fn stored(store: &Path, id: &str) -> Bundle {
        let all = load_bundles(store).unwrap();
        all.into_iter().find(|b| b.id == id).unwrap()
    }

    fn code(command: &str) -> &str {
        command
            .strip_prefix("sudo -k nexus approve bundle ")
            .unwrap()
    }

    /// Declares, has the person sign, and takes the signature in.
    fn approved(f: &Fixture, store: &Path, m: Manifest) -> Bundle {
        let b = declared(store, m);
        let command = request(store, &b).unwrap();
        f.person_approves_bundle(code(&command)).0.unwrap();
        take_signed(store, &b.id).unwrap()
    }

    #[test]
    fn a_signed_bundle_is_taken_in_once_and_never_without_a_signature() {
        let f = Fixture::new();
        let store = f.home.join("bundles.jsonl");
        let b = declared(&store, manifest("t", &["shop.example"], Some(5000)));
        assert_eq!(take_signed(&store, &b.id).unwrap_err(), "BUNDLE_HUMAN_ONLY");
        let command = request(&store, &b).unwrap();
        assert_eq!(take_signed(&store, &b.id).unwrap_err(), "BUNDLE_HUMAN_ONLY");
        let code = code(&command);
        f.person_approves_bundle(code).0.unwrap();
        // Signed, and the next use needs nothing more.
        take_if_signed(&store, &b.id);
        let got = stored(&store, &b.id);
        assert_eq!((got.approvals, got.approval_refused), (1, None));
        assert!(got
            .authorize("navigate", "shop.example", now_unix())
            .is_ok());
        assert_eq!(
            take_signed(&store, &b.id).unwrap_err(),
            "BUNDLE_ALREADY_APPROVED"
        );
        assert!(!f.path(SIGNED, KIND, code).exists());
        assert!(!f.path(PENDING, KIND, code).exists());
    }

    #[test]
    fn an_edited_forged_or_moved_approval_does_not_count() {
        let f = Fixture::new();
        let store = f.home.join("bundles.jsonl");
        let good = approved(&f, &store, manifest("t", &["shop.example"], Some(5000)));
        let wide = declared(&store, manifest("t", &["shop.example"], Some(9_000_000)));
        let other = Fixture {
            dir: tempfile::tempdir().unwrap(),
            store: f.store.clone(),
            home: f.home.clone(),
        };
        // What an agent can write: each line alone in a store of its own.
        let refused = |name: &str, change: &dyn Fn(&mut Bundle), why: &str| {
            let mut b = good.clone();
            change(&mut b);
            std::fs::write(&store, "").unwrap();
            append_bundle(&store, &b).unwrap();
            let got = stored(&store, &b.id);
            assert_eq!(
                (got.approvals, got.approved_unix, got.approval_refused),
                (0, None, Some(why)),
                "{name}"
            );
            assert_eq!(
                got.authorize("navigate", "shop.example", now_unix()),
                Err("BUNDLE_NOT_APPROVED".into()),
                "{name}"
            );
        };
        let forged = "BUNDLE_APPROVAL_FORGED";
        refused(
            "no signature",
            &|b| b.human = None,
            "BUNDLE_APPROVAL_UNSIGNED",
        );
        refused(
            "a wider bundle",
            &|b| {
                b.id = wide.id.clone();
                b.manifest = wide.manifest.clone();
            },
            forged,
        );
        refused(
            "another time",
            &|b| b.approved_unix = b.approved_unix.map(|t| t + 1),
            forged,
        );
        refused(
            "another key",
            &|b| {
                let key = SigningKey::throwaway();
                let r =
                    super::super::bundle_request::BundleRequest::new(&store, b.manifest.clone());
                b.human = Some(r.unwrap().sign(&key, b.approved_unix.unwrap()).human);
            },
            forged,
        );
        refused(
            "another key under the right name",
            &|b| {
                let key = SigningKey::throwaway();
                let id = b.human.clone().unwrap().key_id;
                let r =
                    super::super::bundle_request::BundleRequest::new(&store, b.manifest.clone());
                b.human = Some(r.unwrap().sign(&key, b.approved_unix.unwrap()).human);
                b.human.as_mut().unwrap().key_id = id;
            },
            forged,
        );
        refused(
            "store name changed",
            &|b| b.human.as_mut().unwrap().store = "/elsewhere".into(),
            "BUNDLE_APPROVAL_OTHER_STORE",
        );
        // The unchanged line still counts here, but not where nothing is
        // known of the money that was spent.
        std::fs::write(&store, "").unwrap();
        append_bundle(&store, &good).unwrap();
        assert_eq!(stored(&store, &good.id).approvals, 1);
        let fresh = other.dir.path().join("bundles.jsonl");
        append_bundle(&fresh, &good).unwrap();
        assert_eq!(
            stored(&fresh, &good.id).approval_refused,
            Some("BUNDLE_APPROVAL_OTHER_STORE")
        );
    }

    #[test]
    fn a_worker_copy_counts_only_when_there_is_nothing_to_count() {
        let f = Fixture::new();
        let store = f.home.join("bundles.jsonl");
        let b = approved(&f, &store, manifest("read", &["shop.example"], None));
        let copy = f.dir.path().join("bundles.jsonl");
        append_bundle(&copy, &b).unwrap();
        assert_eq!(stored(&copy, &b.id).approvals, 1);
    }

    #[test]
    fn an_old_unsigned_approval_asks_again_and_spoils_nothing_else() {
        let f = Fixture::new();
        let store = f.home.join("bundles.jsonl");
        let mut old = declared(&store, manifest("old", &["shop.example"], Some(5000)));
        old.approve(now_unix()).unwrap();
        append_bundle(&store, &old).unwrap();
        let new = approved(&f, &store, manifest("new", &["shop.example"], None));
        assert_eq!(stored(&store, &new.id).approvals, 1);
        let got = stored(&store, &old.id);
        assert_eq!(got.approval_refused, Some("BUNDLE_APPROVAL_UNSIGNED"));
        // The person can sign the old one too.
        let command = request(&store, &got).unwrap();
        f.person_approves_bundle(code(&command)).0.unwrap();
        assert_eq!(take_signed(&store, &old.id).unwrap().approvals, 1);
        assert_eq!(stored(&store, &old.id).approvals, 1);
        // Taking a checked approval back by hand is a damaged store.
        append_bundle(&store, &old).unwrap();
        assert_eq!(load_bundles(&store).unwrap_err(), "BUNDLE_CORRUPT");
    }

    #[test]
    fn the_person_sees_the_limits_and_signs_what_was_shown() {
        let f = Fixture::new();
        let store = f.home.join("bundles.jsonl");
        let mut m = manifest("t", &["shop.example"], Some(5000));
        m.chunks[0].sends = Some(vec!["/login".into()]);
        m.chunks[0].sites = vec!["https://shop.example.com".into()];
        m.chunks[0].actions.push("upload".into());
        m.chunks[0].files = Some(vec![crate::bundle::UploadFile {
            name: "cv".into(),
            path: "/home/me/my cv.pdf".into(),
            sha256: "ab".repeat(32),
        }]);
        m.chunks[0].title = "ok\nNo spending is allowed.".into();
        let b = declared(&store, m);
        let command = request(&store, &b).unwrap();
        let code = code(&command);
        let (r, text) = f.person_approves_bundle(code);
        r.unwrap();
        let claim = text.find("NOT CHECKED").unwrap();
        for limit in [
            "At most INR 50.00",
            "on https://shop.example.com",
            "send data to /login",
            "give the site your file /home/me/my cv.pdf",
            "content sha256 abab",
            "MONEY NOT COUNTED",
        ] {
            assert!(text.find(limit).unwrap() < claim, "{limit}: {text}");
        }
        assert!(text.find("No spending").unwrap() > claim, "{text}");
        // A request that changed after its code was given is not signed.
        let path = f.path(PENDING, KIND, code);
        let body = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, body.replace("5000", "5000000")).unwrap();
        let (r, _) = f.person_approves_bundle(code);
        assert_eq!(r.unwrap_err().code, "HUMAN_PENDING_INVALID");
    }
}

mod payments {
    use super::super::payment_request::{pay, release, verify, Asked, What, KIND};
    use super::*;
    use crate::paybridge::{PayAction, SignedPayment};

    const NOW: u64 = 1_800_000_000;

    fn buy(amount: u64, shown: &str) -> What {
        What::Pay {
            action: PayAction {
                host: "shop.example".into(),
                amount_minor: amount,
                amount_text: shown.into(),
                currency: "INR".into(),
                amount_selector: "#p".into(),
                target_selector: "#pay".into(),
                target_label: "Pay Rs 1 only".into(),
                confirm_selector: "#s".into(),
                confirm_text: "DONE".into(),
            },
            revision: 3,
            bundle: "0123456789abcdef".into(),
            ttl_secs: 300,
        }
    }

    fn waiting(asked: Result<Asked, String>) -> String {
        match asked.unwrap() {
            Asked::Waiting(c) => c.rsplit(' ').next().unwrap().to_string(),
            Asked::Approved(s) => panic!("approved: {s:?}"),
        }
    }

    fn approved(asked: Result<Asked, String>) -> SignedPayment {
        match asked.unwrap() {
            Asked::Approved(s) => s,
            Asked::Waiting(c) => panic!("still waits: {c}"),
        }
    }

    #[test]
    fn a_payment_is_signed_alone_and_every_change_breaks_it() {
        let f = Fixture::new();
        let journal = f.home.join("pay.db");
        let now = now_ms() / 1000;
        let ask = |what| pay(&journal, what, now, |_| false);
        let code = waiting(ask(buy(45_000, "450.00")));
        assert_eq!(waiting(ask(buy(45_000, "450.00"))), code);
        let (r, text) = f.person_approves_payment(&code);
        r.unwrap();
        let claim = text.find("NOT CHECKED").unwrap();
        assert!(
            text.find("Pay INR 450.00, one time").unwrap() < claim,
            "{text}"
        );
        assert!(text.find("Pay Rs 1 only").unwrap() > claim, "{text}");
        let good = approved(ask(buy(45_000, "450.00")));
        verify(&journal, &good).unwrap();
        // The same signature is no answer for another payment.
        assert_ne!(waiting(ask(buy(45_001, "450.01"))), code);

        let refused = |name: &str, change: &dyn Fn(&mut SignedPayment)| {
            let mut s = good.clone();
            change(&mut s);
            assert_eq!(verify(&journal, &s), Err("BAD_SIGNATURE"), "{name}");
        };
        refused("id", &|s| s.mandate.id.push('0'));
        refused("amount or payee", &|s| {
            s.mandate.action_hash = "0".repeat(64)
        });
        refused("page", &|s| s.mandate.revision += 1);
        refused("longer life", &|s| s.mandate.expires_unix += 1);
        refused("permission", &|s| s.mandate.audience = "other".into());
        refused("signature", &|s| s.signature = "00".repeat(64));
        refused("not hex", &|s| s.signature = "zz".into());
        // Another journal has not seen it paid.
        let fresh = f.dir.path().join("pay.db");
        assert_eq!(verify(&fresh, &good), Err("BAD_SIGNATURE"));
    }

    #[test]
    fn a_used_or_old_approval_is_asked_for_again() {
        let f = Fixture::new();
        let journal = f.home.join("pay.db");
        let now = now_ms() / 1000;
        let what = || buy(45_000, "450.00");
        let sign = || {
            let code = waiting(pay(&journal, what(), now, |_| true));
            f.person_approves_payment(&code).0.unwrap();
            code
        };
        sign();
        let first = approved(pay(&journal, what(), now, |_| false));
        waiting(pay(&journal, what(), now, |id| id == first.mandate.id));
        let code = sign();
        waiting(pay(&journal, what(), now + 400, |_| false));
        assert!(!f.path(SIGNED, KIND, &code).exists());
        // A second yes is a second payment with an id of its own.
        sign();
        let second = approved(pay(&journal, what(), now, |_| false));
        assert_ne!(first.mandate.id, second.mandate.id);
    }

    #[test]
    fn a_request_that_hides_its_amount_or_site_is_not_shown() {
        let f = Fixture::new();
        let journal = f.home.join("pay.db");
        let mut bad = vec![buy(45_000, "4.50")];
        let mut spoof = buy(100, "1.00");
        if let What::Pay { action, .. } = &mut spoof {
            action.host = "shop.example\nPay INR 0.00".into();
        }
        bad.push(spoof);
        for what in bad {
            let code = waiting(pay(&journal, what, NOW, |_| false));
            let (r, text) = f.person_approves_payment(&code);
            assert_eq!(r.unwrap_err().code, "HUMAN_PENDING_INVALID");
            assert_eq!(text, "");
        }
    }

    #[test]
    fn unclear_money_comes_back_only_with_a_signature_on_that_payment() {
        let f = Fixture::new();
        let journal = f.home.join("pay.db");
        let what = |id: &str| What::Release {
            mandate_id: id.into(),
            host: "shop.example".into(),
            amount_minor: 45_000,
            currency: "INR".into(),
            evidence: "the bank shows nothing".into(),
        };
        let command = release(&journal, what("pay-1")).unwrap_err();
        let (r, text) = f.person_approves_payment(command.rsplit(' ').next().unwrap());
        r.unwrap();
        assert!(
            text.contains("Count INR 450.00 for shop.example as NOT PAID"),
            "{text}"
        );
        release(&journal, what("pay-1")).unwrap();
        release(&journal, what("pay-2")).unwrap_err();
    }
}

mod standing {
    use super::super::standing::{Asked, Standing, What};
    use super::*;

    fn asked(s: &Standing, what: &What) -> String {
        match s.ask(what.clone()).unwrap() {
            Asked::Ask(command) => command.rsplit(' ').next().unwrap().to_string(),
            Asked::Yes(_) => panic!("nobody said yes"),
        }
    }

    fn origin(o: &str) -> What {
        What::TrustOrigin { origin: o.into() }
    }

    #[test]
    fn a_yes_needs_the_persons_signature_and_only_covers_that_thing() {
        let f = Fixture::new();
        let home = f.home.join("nx");
        let s = Standing::open(&home).unwrap();
        let shop = origin("https://shop.example.com");
        assert!(s.since(&shop).is_none());
        let code = asked(&s, &shop);
        // Asking again, as an agent would, changes nothing.
        assert_eq!(asked(&s, &shop), code);
        let (r, text) = f.person_says_yes(&code);
        r.unwrap();
        assert!(text.contains("https://shop.example.com"), "{text}");
        assert!(matches!(s.ask(shop.clone()), Ok(Asked::Yes(_))));
        assert!(s.since(&shop).is_some());
        assert!(s.since(&origin("https://other.example.com")).is_none());
        // The signature names the home: a copy in another one is worth nothing.
        let other = f.home.join("other");
        let o = Standing::open(&other).unwrap();
        std::fs::copy(home.join("human-yes.json"), other.join("human-yes.json")).unwrap();
        assert!(o.since(&shop).is_none());
        // Taking it back needs nobody, and it has to be asked again.
        s.forget(&shop).unwrap();
        assert!(s.since(&shop).is_none());
        asked(&s, &shop);
    }

    #[test]
    fn a_yes_written_by_hand_or_with_another_key_is_none() {
        let f = Fixture::new();
        let home = f.home.join("nx");
        let s = Standing::open(&home).unwrap();
        let shop = origin("https://shop.example.com");
        f.person_says_yes(&asked(&s, &shop)).0.unwrap();
        s.ask(shop.clone()).unwrap();
        let file = home.join("human-yes.json");
        let good = std::fs::read_to_string(&file).unwrap();
        let sig = good.split("\"signature\":\"").nth(1).unwrap()[..128].to_string();
        std::fs::write(&file, good.replace(&sig, &"0".repeat(128))).unwrap();
        assert!(s.since(&shop).is_none());
        std::fs::write(&file, "not json").unwrap();
        assert!(s.since(&shop).is_none());
        std::fs::write(&file, &good).unwrap();
        assert!(s.since(&shop).is_some());
        // Another machine's approver.
        let _other = Fixture::new();
        assert!(s.since(&shop).is_none());
    }

    #[test]
    fn a_ticket_plan_is_signed_whole_and_a_changed_cap_is_not() {
        let f = Fixture::new();
        let s = Standing::open(&f.home.join("nx")).unwrap();
        let open = crate::bundle::now_unix() + 3600;
        let plan = crate::tatkal::example_plan(open);
        let what = What::tatkal(&plan);
        let (r, text) = f.person_says_yes(&asked(&s, &what));
        r.unwrap();
        let cap = plan.wallet_cap_minor;
        assert!(
            text.contains(&format!("at most {}.{:02} INR", cap / 100, cap % 100)),
            "{text}"
        );
        s.ask(what.clone()).unwrap();
        assert!(s.since(&what).is_some());
        // The stored plan carries a hash of itself; that is the same plan.
        let mut stored = plan.clone();
        stored.approval_hash = Some(stored.approval_hash());
        assert!(s.since(&What::tatkal(&stored)).is_some());
        let mut dearer = plan;
        dearer.wallet_cap_minor += 1;
        assert!(s.since(&What::tatkal(&dearer)).is_none());
    }

    #[test]
    fn what_cannot_be_allowed_is_not_even_asked() {
        let f = Fixture::new();
        let s = Standing::open(&f.home.join("nx")).unwrap();
        for bad in [
            origin("http://shop.example.com:80"),
            origin("https://shop.example.com/path"),
            origin("shop.example.com"),
            What::TrustOverride {
                origin: "https://shop.example.com".into(),
                action: crate::trust::TrustAction::Payment,
                expires: 1,
            },
            What::tatkal(&crate::tatkal::example_plan(1_000)),
            What::FreeLibrary {
                text_version: 1,
                text_sha256: "0".repeat(64),
            },
        ] {
            assert!(s.ask(bad.clone()).is_err(), "{bad:?}");
        }
        assert!(matches!(s.ask(What::free_library()), Ok(Asked::Ask(_))));
    }
}
