use super::*;
use std::sync::Arc;

const T0: u64 = 1_798_000_000_000;
const HOUR: u64 = 3_600_000;
const HOST: &str = "https://paper.example.test";

/// Toy hash so the core needs no crate. NOT cryptography: collisions are easy
/// to build. The caller supplies SHA-256.
fn toy_hash(b: &[u8]) -> Digest {
    let mut out = [0u8; 32];
    for (lane, chunk) in (1u64..).zip(out.as_chunks_mut::<8>().0) {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ lane.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for x in b {
            h = (h ^ u64::from(*x)).wrapping_mul(0x0100_0000_01b3);
            h ^= h >> 29;
        }
        chunk.copy_from_slice(&h.to_be_bytes());
    }
    out
}

/// Fake signature: a keyed toy hash. NOT cryptography, and unlike Ed25519 the
/// checker knows the secret. It only lets tests tell "signed" from "not".
struct FakeHuman;

fn fake_sign(key_id: &str, message: &[u8]) -> Vec<u8> {
    let mut c = Canon::new("test-only-secret");
    toy_hash(c.str(key_id).bytes(message).as_bytes()).to_vec()
}

impl ApprovalVerifier for FakeHuman {
    fn verify(&self, key_id: &str, message: &[u8], sig: &[u8]) -> bool {
        key_id == "owner-key" && sig == fake_sign(key_id, message)
    }
}

fn fields(list: &[(&str, Bound)]) -> BTreeMap<String, Bound> {
    list.iter()
        .map(|(n, b)| (n.to_string(), b.clone()))
        .collect()
}

fn buy() -> StepTemplate {
    StepTemplate {
        step_id: "buy".into(),
        method: "POST".into(),
        origin: Origin::parse(HOST).unwrap(),
        path: PathRule::Exact("/v1/orders".into()),
        fields: fields(&[
            ("symbol", Bound::OneOf(vec!["ALPHA".into(), "BETA".into()])),
            ("side", Bound::Exact("BUY".into())),
            ("qty", Bound::IntRange { min: 1, max: 10 }),
            ("amount", Bound::IntRange { min: 1, max: 5_000 }),
        ]),
        fixed_digest: None,
        amount_field: Some("amount".into()),
        amount_per_unit: false,
        qty_field: Some("qty".into()),
        max_uses: 100,
    }
}

fn plan() -> RunPlan {
    RunPlan {
        run_id: "run-1".into(),
        title: "Paper run".into(),
        plan_binding: [7; 32],
        not_before_ms: T0,
        expires_at_ms: T0 + HOUR,
        max_steps: 100,
        caps: Caps {
            amount_paise: 8_000,
            qty: 50,
            count: 100,
        },
        ordered: false,
        steps: vec![buy()],
    }
}

fn approve(plan: &RunPlan) -> Approval {
    Approval {
        plan_digest: plan.digest(toy_hash),
        run_id: plan.run_id.clone(),
        approver_key_id: "owner-key".into(),
        signature: fake_sign("owner-key", &signing_message(plan).unwrap()),
    }
}

fn open(plan: &RunPlan) -> RunGrant {
    let mut used = UsedRuns::new(toy_hash);
    RunGrant::open(plan.clone(), &approve(plan), &FakeHuman, T0, &mut used).unwrap()
}

fn req(amount: &str, qty: &str) -> StepRequest {
    let list = [
        ("symbol", "ALPHA"),
        ("side", "BUY"),
        ("qty", qty),
        ("amount", amount),
    ];
    StepRequest {
        step_id: "buy".into(),
        method: "POST".into(),
        origin: HOST.into(),
        path: "/v1/orders".into(),
        fields: list.map(|(n, v)| (n.into(), v.into())).to_vec(),
        wire_digest: [9; 32],
    }
}

fn code(d: Decision) -> &'static str {
    match d {
        Decision::Released { .. } => "RELEASED",
        Decision::Held { code } => code,
    }
}

#[test]
fn in_plan_step_goes_at_once_and_one_paisa_over_is_held() {
    let mut g = open(&plan());
    assert_eq!(code(g.release(&req("5000", "1"), T0)), "RELEASED");
    assert_eq!(code(g.release(&req("2999", "1"), T0)), "RELEASED");
    let before = g.spent();
    assert_eq!(before.amount_paise, 7_999);
    assert_eq!(code(g.release(&req("2", "1"), T0)), "GRANT_CAP_AMOUNT");
    assert_eq!(g.spent(), before);
    // Exactly the cap still fits.
    assert_eq!(code(g.release(&req("1", "1"), T0)), "RELEASED");
    assert_eq!(code(g.release(&req("5001", "1"), T0)), "GRANT_FIELD_BOUND");
}

// -------------------------------------------------------------- decisions

#[test]
fn every_way_out_of_the_plan_has_its_own_code_and_spends_nothing() {
    type Change = fn(&mut StepRequest);
    let cases: &[(&str, Change)] = &[
        ("GRANT_STEP_UNKNOWN", |r| r.step_id = "sell".into()),
        ("GRANT_METHOD", |r| r.method = "post".into()),
        ("GRANT_METHOD", |r| r.method = "PUT".into()),
        ("GRANT_ORIGIN", |r| r.origin = "https://other.test".into()),
        ("GRANT_PATH", |r| r.path = "/v1/transfer".into()),
        ("GRANT_EXTRA_FIELD", |r| {
            r.fields.push(("note".into(), "hi".into()))
        }),
        ("GRANT_EXTRA_FIELD", |r| r.fields[0].0 = "Symbol".into()),
        ("GRANT_EXTRA_FIELD", |r| {
            r.fields.push(("amount".into(), "1".into()))
        }),
        ("GRANT_MISSING_FIELD", |r| {
            r.fields.pop();
        }),
        ("GRANT_FIELD_BOUND", |r| r.fields[0].1 = "GAMMA".into()),
        ("GRANT_FIELD_BOUND", |r| r.fields[1].1 = "SELL".into()),
        ("GRANT_FIELD_BOUND", |r| r.fields[2].1 = "11".into()),
        ("GRANT_FIELD_BOUND", |r| r.fields[2].1 = "0".into()),
    ];
    let mut g = open(&plan());
    let (spent, head) = (g.spent(), g.head());
    for (want, change) in cases {
        let mut r = req("100", "1");
        change(&mut r);
        assert_eq!(code(g.release(&r, T0)), *want, "{r:?}");
        assert_eq!((g.spent(), g.head()), (spent, head));
    }
    assert_eq!(code(g.release(&req("100", "1"), T0)), "RELEASED");
}

#[test]
fn numbers_have_one_spelling() {
    let mut g = open(&plan());
    for odd in [
        "+5",
        "-5",
        "05",
        "5.0",
        "5e0",
        " 5",
        "5 ",
        "5\n",
        "",
        "0x5",
        "５",
        "5_0",
        "99999999999999999999",
        "18446744073709551621",
    ] {
        assert_eq!(
            code(g.release(&req("100", odd), T0)),
            "GRANT_FIELD_BOUND",
            "{odd:?}"
        );
    }
    assert_eq!(whole("0"), Some(0));
    assert_eq!(whole("00"), None);
}

#[test]
fn origin_spellings() {
    let mut g = open(&plan());
    let mut go = |origin: &str| {
        let mut r = req("1", "1");
        r.origin = origin.into();
        code(g.release(&r, T0))
    };
    // The same origin by definition, so the plan covers it.
    for same in [
        "HTTPS://Paper.EXAMPLE.test",
        "https://paper.example.test:443",
    ] {
        assert_eq!(go(same), "RELEASED", "{same}");
    }
    for other in [
        "http://paper.example.test",
        "http://paper.example.test:443",
        "https://paper.example.test:8443",
        "https://paper.example.test:0443",
        "https://paper.example.test:",
        "https://paper.example.test.",
        "https://paper.example.test/",
        "https://a@paper.example.test",
        "https://paper.example.test:443@evil.test",
        "https://paper.example.test.evil.test",
        "https://sub.paper.example.test",
        "https://paper.example.test ",
        "https://pаper.example.test",
        "https:/paper.example.test",
        "paper.example.test",
        "",
    ] {
        assert_eq!(go(other), "GRANT_ORIGIN", "{other}");
    }
}

#[test]
fn origins_that_a_plan_may_not_name() {
    for bad in [
        "https://*",
        "https://*.example.test",
        "https://",
        "https://a..test",
        "https://.test",
        "https://-a.test",
        "https://a-.test",
        "https://xn--pper-7ve.test",
        "https://a:0",
        "https://a:65536",
        "https://a:+1",
        "ftp://a",
        "https://[::1]",
        "https://127.1",
        "https://0x7f000001",
        "https://0x7f.1",
        "https://127.0.0.01",
        "https://2130706433",
        "https://a_b.test",
    ] {
        let e = Origin::parse(bad).unwrap_err();
        assert_eq!(e.code, "GRANT_ORIGIN", "{bad}");
    }
    assert_eq!(
        Origin::parse("http://127.0.0.1:9000").unwrap().text(),
        "http://127.0.0.1:9000"
    );
    let long = format!("https://{}.test", "a".repeat(64));
    assert!(Origin::parse(&long).is_err());
    assert!(Origin::parse(&format!("https://{}test", "abc.".repeat(63))).is_err());
}

#[test]
fn path_tricks_are_held() {
    let mut p = plan();
    p.steps[0].path = PathRule::Under {
        prefix: "/v1/orders/".into(),
        max_segments: 2,
    };
    let mut g = open(&p);
    let mut go = |path: &str| {
        let mut r = req("1", "1");
        r.path = path.into();
        code(g.release(&r, T0))
    };
    for good in ["/v1/orders/17", "/v1/orders/17/legs", "/v1/orders/a.b"] {
        assert_eq!(go(good), "RELEASED", "{good}");
    }
    for bad in [
        "/v1/orders",
        "/v1/orders/",
        "/v1/orders/1/2/3",
        "/v1/orders/1/",
        "/v1/orders//1",
        "/v1/orders/./1",
        "/v1/orders/../1",
        "/v1/orders/..",
        "/v1/orders/...",
        "/v1/orders/%2e%2e",
        "/v1/orders/a%2fb",
        "/v1/orders/a%20b",
        "/v1/orders/1?x=1",
        "/v1/orders/1#x",
        "/v1/orders/..;/x",
        "/v1/orders/a\\b",
        "/v1/orders/a b",
        "/v1/orders/\u{430}",
        "/v1/ordersX/1",
        "//v1/orders/1",
        "v1/orders/1",
        "/V1/orders/1",
        "",
    ] {
        assert_eq!(go(bad), "GRANT_PATH", "{bad}");
    }
    let mut r = req("1", "1");
    r.path = format!("/v1/orders/{}", "a".repeat(MAX_PATH));
    assert_eq!(code(g.release(&r, T0)), "GRANT_PATH");
    let mut exact = open(&plan());
    for bad in [
        "/v1/orders/",
        "/v1/orders/1",
        "/v1/./orders",
        "/v1//orders",
        "/v1/%6frders",
    ] {
        r.path = bad.into();
        assert_eq!(code(exact.release(&r, T0)), "GRANT_PATH", "{bad}");
    }
}

#[test]
fn caps_on_quantity_and_count_and_uses() {
    let mut p = plan();
    p.caps.qty = 15;
    let mut g = open(&p);
    assert_eq!(code(g.release(&req("1", "10"), T0)), "RELEASED");
    assert_eq!(code(g.release(&req("1", "6"), T0)), "GRANT_CAP_QTY");
    assert_eq!(code(g.release(&req("1", "5"), T0)), "RELEASED");
    assert_eq!(
        g.spent(),
        Caps {
            amount_paise: 2,
            qty: 15,
            count: 2
        }
    );

    // The lower of the two step limits wins, whichever it is.
    for (max_steps, count) in [(2, 9), (9, 2)] {
        let mut p = plan();
        p.max_steps = max_steps;
        p.caps.count = count;
        let mut g = open(&p);
        assert_eq!(code(g.release(&req("1", "1"), T0)), "RELEASED");
        assert_eq!(code(g.release(&req("1", "1"), T0)), "RELEASED");
        assert_eq!(code(g.release(&req("1", "1"), T0)), "GRANT_CAP_COUNT");
    }
    let mut p = plan();
    p.steps[0].max_uses = 1;
    let mut g = open(&p);
    assert_eq!(code(g.release(&req("1", "1"), T0)), "RELEASED");
    assert_eq!(code(g.release(&req("1", "1"), T0)), "GRANT_STEP_USED");
}

#[test]
fn a_price_per_unit_counts_as_price_times_quantity() {
    let mut p = plan();
    p.steps[0].amount_per_unit = true;
    let mut g = open(&p);
    assert_eq!(code(g.release(&req("1000", "8"), T0)), "RELEASED");
    assert_eq!(g.spent().amount_paise, 8_000);
    assert_eq!(code(g.release(&req("1", "1"), T0)), "GRANT_CAP_AMOUNT");
    // 2^32 times 2^32 would wrap round to zero; it is held.
    let mut p = plan();
    p.caps.amount_paise = MAX_VALUE;
    p.caps.qty = MAX_VALUE;
    let s = &mut p.steps[0];
    s.amount_per_unit = true;
    for f in ["qty", "amount"] {
        s.fields.insert(
            f.into(),
            Bound::IntRange {
                min: 1,
                max: MAX_VALUE,
            },
        );
    }
    let top = (1u64 << 32).to_string();
    assert_eq!(
        code(open(&p).release(&req(&top, &top), T0)),
        "GRANT_CAP_AMOUNT"
    );
}

#[test]
fn a_fixed_step_needs_the_exact_bytes() {
    let mut p = plan();
    p.steps[0].fixed_digest = Some([9; 32]);
    let mut g = open(&p);
    let mut r = req("1", "1");
    r.wire_digest = [8; 32];
    assert_eq!(code(g.release(&r, T0)), "GRANT_DIGEST");
    assert_eq!(code(g.release(&req("1", "1"), T0)), "RELEASED");
}

fn three_steps() -> RunPlan {
    let mut p = plan();
    p.ordered = true;
    p.steps = ["a", "b", "c"]
        .map(|id| StepTemplate {
            step_id: id.into(),
            max_uses: 2,
            ..buy()
        })
        .to_vec();
    p
}

fn named(id: &str) -> StepRequest {
    StepRequest {
        step_id: id.into(),
        ..req("1", "1")
    }
}

#[test]
fn ordered_steps_cannot_skip_or_go_back() {
    let mut g = open(&three_steps());
    for (id, want) in [
        ("b", "GRANT_STEP_ORDER"),
        ("a", "RELEASED"),
        ("a", "RELEASED"),
        ("a", "GRANT_STEP_USED"),
        ("c", "GRANT_STEP_ORDER"),
        ("b", "RELEASED"),
        ("a", "GRANT_STEP_ORDER"),
        ("c", "RELEASED"),
    ] {
        assert_eq!(code(g.release(&named(id), T0)), want, "{id}");
    }
    let mut any = three_steps();
    any.ordered = false;
    let mut g = open(&any);
    assert_eq!(code(g.release(&named("c"), T0)), "RELEASED");
    assert_eq!(code(g.release(&named("a"), T0)), "RELEASED");
}

#[test]
fn time_only_moves_forward() {
    let mut g = open(&plan());
    let end = T0 + HOUR;
    assert_eq!(code(g.release(&req("1", "1"), end - 1)), "RELEASED");
    assert_eq!(code(g.release(&req("1", "1"), end)), "GRANT_EXPIRED");
    for back in [end - 1, T0, 0] {
        assert_eq!(code(g.release(&req("1", "1"), back)), "GRANT_EXPIRED");
    }
    // Expiry is logged once, however often the agent asks.
    assert_eq!(g.audit().len(), 3);
    // A held step moves the clock too.
    let mut g = open(&plan());
    assert_eq!(
        code(g.release(&named("nope"), T0 + 500)),
        "GRANT_STEP_UNKNOWN"
    );
    assert_eq!(code(g.release(&req("1", "1"), T0)), "RELEASED");
    assert_eq!(g.audit().last().unwrap().at_ms, T0 + 500);
}

#[test]
fn revoke_is_permanent() {
    let mut g = open(&plan());
    let Decision::Released { seq, .. } = g.release(&req("1", "1"), T0) else {
        panic!("held")
    };
    assert!(g.revoke(T0).is_some());
    assert!(g.revoke(T0).is_none());
    assert_eq!(code(g.release(&req("1", "1"), T0)), "GRANT_REVOKED");
    assert!(g.settle(seq, true, T0).is_ok());
    assert_eq!(code(g.release(&req("1", "1"), T0)), "GRANT_REVOKED");
    // Also on an expired grant.
    let mut g = open(&plan());
    assert_eq!(code(g.release(&req("1", "1"), T0 + HOUR)), "GRANT_EXPIRED");
    assert!(g.revoke(T0).is_some());
}

#[test]
fn settling_never_gives_caps_back() {
    let mut g = open(&plan());
    assert_eq!(code(g.release(&req("5000", "2"), T0)), "RELEASED");
    let spent = g.spent();
    assert_eq!(g.steps()[&2], StepState::InFlight);
    g.settle(2, false, T0).unwrap();
    assert_eq!(g.steps()[&2], StepState::Failed);
    assert_eq!(g.spent(), spent);
    for seq in [1, 2, 3, 99] {
        assert_eq!(g.settle(seq, true, T0).unwrap_err().code, "GRANT_SEQ");
    }
}

// ---------------------------------------------------------------- opening

fn open_code(p: &RunPlan, a: &Approval, now: u64, used: &mut UsedRuns) -> &'static str {
    match RunGrant::open(p.clone(), a, &FakeHuman, now, used) {
        Ok(_) => "OPEN",
        Err(e) => e.code,
    }
}

#[test]
fn only_the_signed_plan_opens() {
    let a = plan();
    let mut b = plan();
    b.caps.amount_paise += 1;
    let mut used = UsedRuns::new(toy_hash);
    let good = approve(&a);
    let with = |change: fn(&mut Approval)| {
        let mut x = good.clone();
        change(&mut x);
        x
    };
    let unsigned = with(|x| x.signature.clear());
    let no_key = with(|x| x.approver_key_id.clear());
    let agent_key = with(|x| x.approver_key_id = "agent-key".into());
    let flipped = with(|x| x.signature[0] ^= 1);
    let other_run = with(|x| x.run_id = "run-2".into());
    // The agent rewrites the digest to fit its own plan, keeping the signature.
    let mut relabelled = good.clone();
    relabelled.plan_digest = b.digest(toy_hash);
    // The agent signs with its own key and claims the owner's.
    let mut forged = approve(&b);
    forged.signature = fake_sign("agent-key", &signing_message(&b).unwrap());
    // A signature over the bare digest is not an approval of the plan.
    let mut bare = good.clone();
    bare.signature = fake_sign("owner-key", &a.digest(toy_hash));
    for (p, ap, want) in [
        (&a, &unsigned, "GRANT_UNSIGNED"),
        (&a, &no_key, "GRANT_UNSIGNED"),
        (&a, &agent_key, "GRANT_BAD_SIGNATURE"),
        (&a, &flipped, "GRANT_BAD_SIGNATURE"),
        (&a, &other_run, "GRANT_PLAN_MISMATCH"),
        (&b, &good, "GRANT_PLAN_MISMATCH"),
        (&b, &relabelled, "GRANT_BAD_SIGNATURE"),
        (&b, &forged, "GRANT_BAD_SIGNATURE"),
        (&a, &bare, "GRANT_BAD_SIGNATURE"),
    ] {
        assert_eq!(open_code(p, ap, T0, &mut used), want);
    }
    assert_eq!(open_code(&a, &good, T0 - 1, &mut used), "GRANT_NOT_YET");
    assert_eq!(open_code(&a, &good, T0 + HOUR, &mut used), "GRANT_EXPIRED");
    // Signing covers more than the plan digest: a signature made for some
    // other use of that digest is no approval.
    assert_ne!(toy_hash(&signing_message(&a).unwrap()), a.digest(toy_hash));
    // None of those attempts used the run up.
    assert!(!used.contains("run-1"));
    assert_eq!(open_code(&a, &good, T0, &mut used), "OPEN");
}

#[test]
fn a_run_id_opens_once_even_after_a_restart() {
    let p = plan();
    let mut used = UsedRuns::new(toy_hash);
    assert_eq!(open_code(&p, &approve(&p), T0, &mut used), "OPEN");
    assert_eq!(open_code(&p, &approve(&p), T0, &mut used), "GRANT_REPLAYED");
    let mut again = UsedRuns::from_record(&used.to_record(), toy_hash).unwrap();
    assert_eq!(
        open_code(&p, &approve(&p), T0, &mut again),
        "GRANT_REPLAYED"
    );
    // A new plan, properly signed, still cannot take the old id.
    let mut other = plan();
    other.title = "Another".into();
    assert_eq!(
        open_code(&other, &approve(&other), T0, &mut again),
        "GRANT_REPLAYED"
    );
}

#[test]
fn a_used_runs_record_is_strict() {
    let mut used = UsedRuns::new(toy_hash);
    for id in ["run-1", "run-2"] {
        let mut p = plan();
        p.run_id = id.into();
        assert_eq!(open_code(&p, &approve(&p), T0, &mut used), "OPEN");
    }
    let text = used.to_record();
    assert!(UsedRuns::from_record(&text, toy_hash).is_ok());
    let lines: Vec<&str> = text.lines().collect();
    let mut bad = vec![
        String::new(),
        text.trim_end().to_string(),
        format!("{text}\n"),
        text.replace("v1", "v2"),
        text.replace("run-2", "run-3"),
        text.replace(" 0\n", " 1\n"),
        text.replace('\n', "\r\n"),
    ];
    for i in 0..lines.len() {
        let mut l = lines.clone();
        l.remove(i);
        bad.push(format!("{}\n", l.join("\n")));
        let mut l = lines.clone();
        l.insert(i, lines[i]);
        bad.push(format!("{}\n", l.join("\n")));
    }
    for b in bad {
        let e = UsedRuns::from_record(&b, toy_hash).unwrap_err();
        assert_eq!(e.code, "GRANT_RECORD", "{b:?}");
    }
}

// ----------------------------------------------------------------- resume

fn resume(record: &str, now: u64, used: &mut UsedRuns) -> Result<RunGrant, Refusal> {
    let p = plan();
    RunGrant::resume(p.clone(), &approve(&p), &FakeHuman, record, now, used)
}

/// A grant with one settled and one in-flight step, as a crash leaves it.
fn crashed() -> (String, UsedRuns, Caps) {
    let mut used = UsedRuns::new(toy_hash);
    let p = plan();
    let mut g = RunGrant::open(p.clone(), &approve(&p), &FakeHuman, T0, &mut used).unwrap();
    // The saved file is the header and first line, then one append per line.
    let mut file = g.to_record();
    for amount in ["5000", "2000"] {
        let Decision::Released { line, .. } = g.release(&req(amount, "3"), T0 + 5) else {
            panic!("held")
        };
        file += &format!("{}\n", line.text());
    }
    file += &format!("{}\n", g.settle(2, true, T0 + 6).unwrap().text());
    assert_eq!(file, g.to_record());
    let used = UsedRuns::from_record(&used.to_record(), toy_hash).unwrap();
    (file, used, g.spent())
}

#[test]
fn resume_keeps_what_was_spent() {
    let (file, mut used, spent) = crashed();
    // The clock came back wrong; the log still knows better.
    let mut g = resume(&file, 0, &mut used).unwrap();
    assert_eq!(g.spent(), spent);
    assert_eq!(g.steps()[&2], StepState::Done);
    assert_eq!(g.steps()[&3], StepState::Unknown);
    assert_eq!(g.audit().last().unwrap().at_ms, T0 + 6);
    assert_eq!(code(g.release(&req("1001", "1"), T0)), "GRANT_CAP_AMOUNT");
    assert_eq!(code(g.release(&req("1000", "1"), T0)), "RELEASED");
    g.settle(3, false, T0).unwrap();
    assert_eq!(g.spent().amount_paise, 8_000);
}

#[test]
fn a_grant_cannot_be_open_twice_or_rolled_back() {
    let (file, mut used, _) = crashed();
    let g = resume(&file, T0, &mut used).unwrap();
    assert_eq!(
        resume(&file, T0, &mut used).unwrap_err().code,
        "GRANT_REPLAYED"
    );
    let e = resume(&g.to_record(), T0, &mut used).unwrap_err();
    assert_eq!(e.code, "GRANT_REPLAYED", "newest record, but still open");
    let mut restarted = UsedRuns::from_record(&used.to_record(), toy_hash).unwrap();
    let e = resume(&file, T0, &mut restarted).unwrap_err();
    assert_eq!(e.code, "GRANT_REPLAYED", "copy from before the last resume");
    assert!(resume(&g.to_record(), T0, &mut restarted).is_ok());
    // A record from an open grant does not make a second one.
    let mut used = UsedRuns::new(toy_hash);
    let p = plan();
    let g = RunGrant::open(p.clone(), &approve(&p), &FakeHuman, T0, &mut used).unwrap();
    let e = resume(&g.to_record(), T0, &mut used).unwrap_err();
    assert_eq!(e.code, "GRANT_REPLAYED");
}

#[test]
fn a_record_alone_opens_nothing() {
    let (file, used, _) = crashed();
    let fresh = |text: &str| UsedRuns::from_record(text, toy_hash).unwrap();
    let p = plan();
    let mut a = approve(&p);
    a.signature[3] ^= 1;
    let mut u = fresh(&used.to_record());
    let e = RunGrant::resume(p, &a, &FakeHuman, &file, T0, &mut u).unwrap_err();
    assert_eq!(e.code, "GRANT_BAD_SIGNATURE");
    let mut empty = UsedRuns::new(toy_hash);
    assert_eq!(
        resume(&file, T0, &mut empty).unwrap_err().code,
        "GRANT_RECORD"
    );
    // Same run id, but the used entry belongs to another plan.
    let mut wider = plan();
    wider.caps.amount_paise = 9_000;
    let a = approve(&wider);
    let key_id = "owner-key".to_string();
    for text in [file, forge(&wider, &[Event::Opened { key_id }])] {
        let e = RunGrant::resume(wider.clone(), &a, &FakeHuman, &text, T0, &mut u).unwrap_err();
        assert_eq!(e.code, "GRANT_RECORD");
    }
}

#[test]
fn a_damaged_grant_record_is_refused() {
    let (file, used, _) = crashed();
    let saved = used.to_record();
    let lines: Vec<&str> = file.lines().collect();
    let mut bad = vec![
        file.trim_end().to_string(),
        format!("{file}\n"),
        file.replace("released buy 5000 3", "released buy 1 3"),
        file.replace(" done ", " failed "),
        file.replace("run-1", "run-2"),
        file[..file.len() - 9].to_string(),
        lines[0].to_string() + "\n",
        String::new(),
    ];
    // Any line but the last removed; every line repeated.
    for i in 0..lines.len() {
        let mut l = lines.clone();
        l.insert(i, lines[i]);
        bad.push(l.join("\n") + "\n");
        if i + 1 < lines.len() {
            let mut l = lines.clone();
            l.remove(i);
            bad.push(l.join("\n") + "\n");
        }
    }
    for b in bad {
        let mut used = UsedRuns::from_record(&saved, toy_hash).unwrap();
        let e = resume(&b, T0, &mut used).unwrap_err();
        assert!(
            matches!(e.code, "GRANT_RECORD" | "GRANT_AUDIT"),
            "{e:?} {b}"
        );
    }
}

/// Rebuilds a chain over chosen events, as someone who can write the file could.
fn forge(p: &RunPlan, events: &[Event]) -> String {
    let mut prev = p.digest(toy_hash);
    let mut out = format!("{GRANT_HEADER} run-1 {}\n", hex(&prev));
    for (seq, event) in (1u64..).zip(events) {
        let mut l = AuditLine {
            seq,
            at_ms: T0,
            prev,
            event: event.clone(),
            own: [0; 32],
        };
        l.own = l.digest(toy_hash);
        prev = l.own;
        out += &format!("{}\n", l.text());
    }
    out
}

#[test]
fn a_well_chained_record_must_still_obey_the_plan() {
    let (_, used, _) = crashed();
    let saved = used.to_record();
    let key_id = "owner-key".to_string();
    let opened = Event::Opened { key_id };
    let rel = |step: &str, amount_paise, qty| Event::Released {
        step_id: step.into(),
        amount_paise,
        qty,
        wire: [0; 32],
    };
    let go = |events: &[Event]| {
        let mut used = UsedRuns::from_record(&saved, toy_hash).unwrap();
        resume(&forge(&plan(), events), T0, &mut used).map_err(|e| e.code)
    };
    assert!(go(&[opened.clone(), rel("buy", 8_000, 1)]).is_ok());
    let settled = Event::Settled {
        release_seq: 1,
        done: true,
    };
    for events in [
        vec![rel("buy", 1, 1)],
        vec![opened.clone(), opened.clone()],
        vec![opened.clone(), rel("sell", 1, 1)],
        vec![opened.clone(), rel("buy", 8_001, 1)],
        vec![opened.clone(), rel("buy", 1, 51)],
        vec![opened.clone(), Event::Revoked, rel("buy", 1, 1)],
        vec![opened.clone(), Event::Expired, rel("buy", 1, 1)],
        vec![opened.clone(), settled],
    ] {
        assert_eq!(go(&events).unwrap_err(), "GRANT_RECORD", "{events:?}");
    }
}

#[test]
fn revoked_and_expired_survive_a_restart() {
    for (revoke, want) in [(true, "GRANT_REVOKED"), (false, "GRANT_EXPIRED")] {
        let mut used = UsedRuns::new(toy_hash);
        let p = plan();
        let mut g = RunGrant::open(p.clone(), &approve(&p), &FakeHuman, T0, &mut used).unwrap();
        if revoke {
            g.revoke(T0);
        } else {
            assert_eq!(code(g.release(&req("1", "1"), T0 + HOUR)), want);
        }
        let mut used = UsedRuns::from_record(&used.to_record(), toy_hash).unwrap();
        let mut g = resume(&g.to_record(), T0, &mut used).unwrap();
        assert_eq!(code(g.release(&req("1", "1"), T0)), want);
    }
}

// -------------------------------------------------------------- audit log

#[test]
fn the_audit_log_shows_edits_and_gaps() {
    let mut g = open(&plan());
    for _ in 0..4 {
        assert_eq!(code(g.release(&req("1", "1"), T0)), "RELEASED");
    }
    let (root, head) = (g.plan().digest(toy_hash), g.head());
    let check = |l: &[AuditLine], h| verify_audit(&root, l, h, toy_hash);
    let log = g.audit().to_vec();
    assert!(check(&log, Some(&head)).is_ok());
    for i in 0..log.len() {
        let mut l = log.clone();
        l.remove(i);
        assert_eq!(
            check(&l, Some(&head)).unwrap_err().code,
            "GRANT_AUDIT",
            "{i}"
        );
        // Without a head kept elsewhere, only a cut at the end stays hidden.
        assert_eq!(check(&l, None).is_ok(), i + 1 == log.len());
        let mut l = log.clone();
        l[i].at_ms += 1;
        assert!(check(&l, None).is_err());
        let mut l = log.clone();
        l[i].own[0] ^= 1;
        assert!(check(&l, None).is_err());
    }
    let mut l = log.clone();
    l.swap(2, 3);
    assert!(check(&l, None).is_err());
    assert!(verify_audit(&[0; 32], &log, None, toy_hash).is_err());
    // A line that is chained correctly but goes back in time.
    let mut l = log.clone();
    let last = l.last_mut().unwrap();
    last.at_ms = T0 - 1;
    last.own = last.digest(toy_hash);
    assert!(check(&l, None).is_err());
    let mut l = log;
    let last = l.last_mut().unwrap();
    last.seq += 1;
    last.own = last.digest(toy_hash);
    assert!(check(&l, None).is_err());
}

// -------------------------------------------------------------- the plan

#[test]
fn plans_that_are_refused() {
    type Change = fn(&mut RunPlan);
    let cases: &[(&str, Change)] = &[
        ("no steps", |p| p.steps.clear()),
        ("too many steps", |p| {
            p.steps = (0..65)
                .map(|i| StepTemplate {
                    step_id: format!("s{i}"),
                    ..buy()
                })
                .collect()
        }),
        ("no expiry", |p| p.expires_at_ms = 0),
        ("empty window", |p| p.expires_at_ms = p.not_before_ms),
        ("long window", |p| p.expires_at_ms = T0 + MAX_WINDOW_MS + 1),
        ("amount cap 0", |p| p.caps.amount_paise = 0),
        ("qty cap 0", |p| p.caps.qty = 0),
        ("count cap 0", |p| p.caps.count = 0),
        ("max_steps 0", |p| p.max_steps = 0),
        ("no real amount cap", |p| p.caps.amount_paise = u64::MAX),
        ("no real qty cap", |p| p.caps.qty = u64::MAX),
        ("no real count cap", |p| p.caps.count = u64::MAX),
        ("no real max_steps", |p| p.max_steps = u64::MAX),
        ("run id with a line break", |p| p.run_id = "a\nb".into()),
        ("empty run id", |p| p.run_id.clear()),
        ("blank title", |p| p.title = "  ".into()),
        ("long title", |p| p.title = "x".repeat(257)),
        ("same id twice", |p| p.steps.push(buy())),
        ("same id but for case", |p| {
            p.steps.push(StepTemplate {
                step_id: "BUY".into(),
                ..buy()
            })
        }),
        ("lookalike step id", |p| {
            p.steps[0].step_id = "bu\u{443}".into()
        }),
        ("small-letter method", |p| p.steps[0].method = "post".into()),
        ("empty method", |p| p.steps[0].method.clear()),
        ("any method", |p| p.steps[0].method = "*".into()),
        ("uses 0", |p| p.steps[0].max_uses = 0),
        ("uses unlimited", |p| p.steps[0].max_uses = u64::MAX),
        ("dots in path", |p| {
            p.steps[0].path = PathRule::Exact("/v1/../orders".into())
        }),
        ("escaped path", |p| {
            p.steps[0].path = PathRule::Exact("/v1%2forders".into())
        }),
        ("prefix without an end", |p| {
            p.steps[0].path = PathRule::Under {
                prefix: "/v1/orders".into(),
                max_segments: 1,
            }
        }),
        ("prefix of nothing", |p| {
            p.steps[0].path = PathRule::Under {
                prefix: "/v1/".into(),
                max_segments: 0,
            }
        }),
        ("amount field unbounded", |p| {
            p.steps[0].fields.remove("amount");
        }),
        ("qty field unbounded", |p| {
            p.steps[0].fields.remove("qty");
        }),
        ("amount field not a number", |p| {
            p.steps[0].amount_field = Some("symbol".into())
        }),
        ("amount written oddly", |p| {
            let b = Bound::OneOf(vec!["5".into(), "05".into()]);
            p.steps[0].fields.insert("amount".into(), b);
        }),
        ("amount above the cap", |p| p.caps.amount_paise = 4_999),
        ("qty above the cap", |p| p.caps.qty = 9),
        ("reversed range", |p| {
            let b = Bound::IntRange { min: 2, max: 1 };
            p.steps[0].fields.insert("qty".into(), b);
        }),
        ("endless range", |p| {
            let b = Bound::IntRange {
                min: 0,
                max: u64::MAX,
            };
            p.steps[0].fields.insert("price".into(), b);
        }),
        ("no choices", |p| {
            let b = Bound::OneOf(vec![]);
            p.steps[0].fields.insert("symbol".into(), b);
        }),
        ("same choice twice", |p| {
            let b = Bound::OneOf(vec!["A".into(), "A".into()]);
            p.steps[0].fields.insert("symbol".into(), b);
        }),
        ("too many fields", |p| {
            for i in 0..29 {
                let b = Bound::Exact("1".into());
                p.steps[0].fields.insert(format!("f{i}"), b);
            }
        }),
        ("long value", |p| {
            let b = Bound::Exact("x".repeat(257));
            p.steps[0].fields.insert("note".into(), b);
        }),
        ("fields that differ in case", |p| {
            p.steps[0]
                .fields
                .insert("QTY".into(), Bound::Exact("1".into()));
        }),
        ("field name with a hidden mark", |p| {
            p.steps[0]
                .fields
                .insert("a\u{200b}".into(), Bound::Exact("1".into()));
        }),
        ("per unit without quantity", |p| {
            p.steps[0].amount_per_unit = true;
            p.steps[0].qty_field = None;
        }),
        ("per unit without amount", |p| {
            p.steps[0].amount_per_unit = true;
            p.steps[0].amount_field = None;
        }),
    ];
    assert!(plan().validate().is_ok());
    for (name, change) in cases {
        let mut p = plan();
        change(&mut p);
        for r in [
            p.validate().err(),
            p.human_text().err(),
            signing_message(&p).err(),
        ] {
            assert_eq!(r.map(|e| e.code), Some("GRANT_PLAN_INVALID"), "{name}");
        }
        let a = Approval {
            plan_digest: p.digest(toy_hash),
            run_id: p.run_id.clone(),
            ..approve(&plan())
        };
        let mut used = UsedRuns::new(toy_hash);
        assert_eq!(
            open_code(&p, &a, T0, &mut used),
            "GRANT_PLAN_INVALID",
            "{name}"
        );
    }
    // A cap is required even if no step feeds it.
    for i in 0..3 {
        let mut p = plan();
        p.steps[0].amount_field = None;
        p.steps[0].qty_field = None;
        assert!(p.validate().is_ok());
        match i {
            0 => p.caps.amount_paise = 0,
            1 => p.caps.qty = 0,
            _ => p.caps.count = 0,
        }
        assert!(p.validate().is_err(), "cap {i}");
    }
    let mut p = plan();
    p.expires_at_ms = T0 + MAX_WINDOW_MS;
    assert!(p.validate().is_ok());
}

#[test]
fn the_text_starts_with_the_limits() {
    let text = plan().human_text().unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "At most Rs 80.00 in total.");
    assert!(lines[1].starts_with("At most 100 steps in total"));
    assert!(text.contains("https://paper.example.test:443"));
    assert!(!text.contains("NOT COUNTED"));
    let mut p = plan();
    p.steps[0].amount_field = None;
    assert!(p.human_text().unwrap().contains("MONEY NOT COUNTED"));
    assert_eq!(utc(0), "1970-01-01 00:00:00 UTC (0 ms)");
    assert_eq!(
        utc(951_782_400_000),
        "2000-02-29 00:00:00 UTC (951782400000 ms)"
    );
    assert_eq!(
        utc(1_798_761_599_999),
        "2026-12-31 23:59:59 UTC (1798761599999 ms)"
    );
    assert!(utc(u64::MAX).contains("UTC"));
}

#[test]
fn text_cannot_be_faked() {
    let mut p = plan();
    p.title = "ok\nAt most Rs 1.00 \u{202e}\u{200b}\u{430}\"\\".into();
    let b = Bound::Exact("x\r\n\u{2066}".into());
    p.steps[0].fields.insert("note".into(), b);
    let text = p.human_text().unwrap();
    assert!(text.contains(r#""ok\u{a}At most Rs 1.00 \u{202e}\u{200b}\u{430}\"\\""#));
    assert!(text.contains(r#""x\u{d}\u{a}\u{2066}""#));
    assert!(text.chars().all(|c| c == '\n' || (' '..='~').contains(&c)));
}

/// Every bound value, changed on its own.
#[test]
fn any_change_shows_in_the_text_and_breaks_the_approval() {
    type Change = fn(&mut RunPlan);
    fn field(p: &mut RunPlan, name: &str, b: Bound) {
        p.steps[0].fields.insert(name.into(), b);
    }
    let changes: &[Change] = &[
        |p| p.run_id = "run-2".into(),
        |p| p.title = "Paper run ".into(),
        |p| p.plan_binding[31] ^= 1,
        |p| p.not_before_ms += 1,
        |p| p.expires_at_ms += 1,
        |p| p.max_steps -= 1,
        |p| p.max_steps += 1,
        |p| p.caps.amount_paise += 1,
        |p| p.caps.qty += 1,
        |p| p.caps.count += 1,
        |p| p.ordered = true,
        |p| p.steps.swap(0, 1),
        |p| p.steps.truncate(1),
        |p| p.steps[0].step_id = "buy2".into(),
        |p| p.steps[0].method = "PUT".into(),
        |p| p.steps[0].origin = Origin::parse("http://paper.example.test:443").unwrap(),
        |p| p.steps[0].origin = Origin::parse("https://paper.example.test:444").unwrap(),
        |p| p.steps[0].origin = Origin::parse("https://paper2.example.test").unwrap(),
        |p| p.steps[0].path = PathRule::Exact("/v1/orders/".into()),
        |p| {
            p.steps[0].path = PathRule::Under {
                prefix: "/v1/orders/".into(),
                max_segments: 1,
            }
        },
        |p| {
            p.steps[0].path = PathRule::Under {
                prefix: "/v1/orders/".into(),
                max_segments: 2,
            }
        },
        |p| field(p, "side", Bound::Exact("buy".into())),
        |p| field(p, "side", Bound::OneOf(vec!["BUY".into()])),
        |p| field(p, "qty", Bound::IntRange { min: 0, max: 10 }),
        |p| field(p, "qty", Bound::IntRange { min: 1, max: 9 }),
        |p| field(p, "symbol", Bound::OneOf(vec!["ALPHA".into()])),
        |p| field(p, "symbol", Bound::OneOf(vec!["ALPHA\", \"BETA".into()])),
        |p| field(p, "note", Bound::Exact(String::new())),
        |p| p.steps[0].fixed_digest = Some([0; 32]),
        |p| p.steps[0].fixed_digest = Some([1; 32]),
        |p| p.steps[0].amount_field = None,
        |p| p.steps[0].amount_field = Some("qty".into()),
        |p| p.steps[0].amount_per_unit = true,
        |p| p.steps[0].qty_field = None,
        |p| p.steps[0].qty_field = Some("spare".into()),
        |p| p.steps[0].max_uses -= 1,
    ];
    let mut base = plan();
    field(&mut base, "spare", Bound::IntRange { min: 1, max: 2 });
    base.steps.push(StepTemplate {
        step_id: "cancel".into(),
        ..buy()
    });
    let approval = approve(&base);
    let mut texts = BTreeSet::from([base.human_text().unwrap()]);
    let mut digests = BTreeSet::from([base.digest(toy_hash)]);
    for (i, change) in changes.iter().enumerate() {
        let mut p = base.clone();
        change(&mut p);
        assert!(texts.insert(p.human_text().unwrap()), "text, change {i}");
        assert!(digests.insert(p.digest(toy_hash)), "digest, change {i}");
        let mut used = UsedRuns::new(toy_hash);
        let c = open_code(&p, &approval, T0 + 1, &mut used);
        assert_eq!(c, "GRANT_PLAN_MISMATCH", "change {i}");
        let relabelled = Approval {
            plan_digest: p.digest(toy_hash),
            run_id: p.run_id.clone(),
            ..approval.clone()
        };
        let c = open_code(&p, &relabelled, T0 + 1, &mut used);
        assert_eq!(c, "GRANT_BAD_SIGNATURE", "change {i}");
    }
}

// ---------------------------------------------------------------- threads

#[test]
fn a_hundred_threads_get_exactly_ten() {
    for (amount, max_steps) in [("800", 100), ("1", 10)] {
        let mut p = plan();
        p.max_steps = max_steps;
        let g = Arc::new(SharedGrant::new(open(&p)));
        let gate = Arc::new(std::sync::Barrier::new(100));
        let threads: Vec<_> = (0..100)
            .map(|_| {
                let (g, gate) = (g.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    code(g.release(&req(amount, "1"), T0)) == "RELEASED"
                })
            })
            .collect();
        let wins = threads
            .into_iter()
            .filter_map(|t| t.join().ok())
            .filter(|w| *w)
            .count();
        assert_eq!(wins, 10);
        assert_eq!(g.with(|g| g.spent().count).unwrap(), 10);
    }
}

#[test]
fn a_poisoned_lock_refuses_but_can_be_revoked() {
    let g = Arc::new(SharedGrant::new(open(&plan())));
    let h = g.clone();
    let _ = std::thread::spawn(move || h.with(|_| panic!("on purpose"))).join();
    assert_eq!(code(g.release(&req("1", "1"), T0)), "GRANT_LOCK");
    assert_eq!(g.with(|_| ()).unwrap_err().code, "GRANT_LOCK");
    assert!(g.revoke(T0).is_some());
    assert!(g.revoke(T0).is_none());
}

// --------------------------------------------------------------- property

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

#[test]
fn released_totals_never_pass_a_cap() {
    let (mut released, mut held) = (0u32, 0u32);
    for seed in 0..300 {
        let mut r = Lcg(seed);
        let mut p = plan();
        p.caps = Caps {
            amount_paise: 5_000 + r.below(20_000),
            qty: 10 + r.below(60),
            count: 1 + r.below(30),
        };
        p.max_steps = 1 + r.below(30);
        p.steps[0].max_uses = 1 + r.below(30);
        p.steps[0].amount_per_unit = r.below(2) == 0;
        let approval = approve(&p);
        let mut used = UsedRuns::new(toy_hash);
        let mut g = RunGrant::open(p.clone(), &approval, &FakeHuman, T0, &mut used).unwrap();
        // Counted here on its own, from the requests that were let through.
        let mut sum = Caps::default();
        for i in 0..80 {
            let (amount, qty) = (r.below(6_000), r.below(12));
            let before = g.spent();
            match g.release(&req(&amount.to_string(), &qty.to_string()), T0 + i) {
                Decision::Released { seq, .. } => {
                    released += 1;
                    sum.count += 1;
                    sum.qty += qty;
                    sum.amount_paise += if p.steps[0].amount_per_unit {
                        amount * qty
                    } else {
                        amount
                    };
                    if r.below(3) == 0 {
                        g.settle(seq, r.below(2) == 0, T0).unwrap();
                    }
                }
                Decision::Held { .. } => {
                    held += 1;
                    assert_eq!(g.spent(), before);
                }
            }
            if r.below(20) == 0 {
                used = UsedRuns::from_record(&used.to_record(), toy_hash).unwrap();
                let text = g.to_record();
                g = RunGrant::resume(p.clone(), &approval, &FakeHuman, &text, T0, &mut used)
                    .unwrap();
            }
            assert_eq!(g.spent(), sum);
            assert!(sum.amount_paise <= p.caps.amount_paise && sum.qty <= p.caps.qty);
            assert!(sum.count <= p.caps.count.min(p.max_steps).min(p.steps[0].max_uses));
        }
        verify_audit(&p.digest(toy_hash), g.audit(), Some(&g.head()), toy_hash).unwrap();
    }
    assert!(released > 1_000 && held > 1_000, "{released} {held}");
}
