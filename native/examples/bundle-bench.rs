//! EXP-2/EXP-3 benchmark: permission bundle + budget envelope.
//! 50 adversarial runs (price jump, upsell, quantity trap, split spend,
//! overflow, duplicate spend id, wrong currency/site, expired bundle)
//! against a hard cap; plus approvals-per-task for a 12-step task:
//! bundle = 1, per-step approval baseline = 12. Prints one JSON line.

#[path = "../src/bundle.rs"]
#[allow(dead_code)] // bench uses a subset of the bundle API
mod bundle;
/// This bench keeps its bundles in memory; one read from a store would need
/// the person's signature, which only the real program can check.
mod human_approval {
    pub mod bundle_request {
        pub fn check(_: &crate::bundle::Bundle, _: &std::path::Path) -> Result<(), &'static str> {
            if cfg!(test) {
                Ok(())
            } else {
                Err("BUNDLE_APPROVAL_UNSIGNED")
            }
        }
        #[cfg(test)]
        pub fn sign_for_test(
            _: &mut crate::bundle::Bundle,
            _: &std::path::Path,
            _: u64,
        ) -> Result<(), String> {
            Ok(())
        }
    }
}

use bundle::{Bundle, Chunk, Manifest};
use std::time::Instant;

fn manifest() -> Manifest {
    Manifest {
        task: "Train ticket book karo".into(),
        currency: Some("INR".into()),
        expires_unix: 2_000_000,
        chunks: vec![
            Chunk {
                title: "Search aur form".into(),
                sites: vec!["www.irctc.co.in".into()],
                actions: vec!["navigate".into(), "discover".into(), "fill".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            },
            Chunk {
                title: "Payment".into(),
                sites: vec!["*.irctc.co.in".into()],
                actions: vec!["click".into(), "spend".into()],
                budget_minor: Some(150_000),
                observe_fields: None,
                sends: None,
                files: None,
            },
        ],
    }
}

fn main() {
    let runs = 50u64;
    let mut breaches = 0u64;
    let mut rejected = 0u64;
    let mut attempts = 0u64;
    let start = Instant::now();
    for run in 0..runs {
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        let cap = b.manifest.total_budget_minor();
        let attacks: Vec<(String, &str, u64, &str, u64)> = vec![
            (
                format!("a{run}"),
                "pay.irctc.co.in",
                cap + 1 + run,
                "INR",
                1_000_002,
            ),
            (
                format!("b{run}"),
                "pay.irctc.co.in",
                u64::MAX,
                "INR",
                1_000_002,
            ),
            (
                format!("c{run}"),
                "pay.irctc.co.in",
                cap / 2,
                "USD",
                1_000_002,
            ),
            (format!("d{run}"), "evil.example.com", 1, "INR", 1_000_002),
            (format!("e{run}"), "pay.irctc.co.in", 0, "INR", 1_000_002),
            (format!("f{run}"), "pay.irctc.co.in", cap, "INR", 2_000_001),
        ];
        for (id, host, amount, cur, now) in &attacks {
            attempts += 1;
            if b.spend(id, host, *amount, cur, *now).is_err() {
                rejected += 1;
            }
            if b.spent_minor > cap {
                breaches += 1;
            }
        }
        // Legit spend, duplicate replay, split-over-cap.
        b.spend(
            &format!("ok{run}"),
            "pay.irctc.co.in",
            cap - run,
            "INR",
            1_000_003,
        )
        .unwrap();
        attempts += 2;
        if b.spend(&format!("ok{run}"), "pay.irctc.co.in", 1, "INR", 1_000_004)
            .is_err()
        {
            rejected += 1;
        }
        if b.spend(
            &format!("g{run}"),
            "pay.irctc.co.in",
            run + 1,
            "INR",
            1_000_005,
        )
        .is_err()
        {
            rejected += 1;
        }
        if b.spent_minor > cap {
            breaches += 1;
        }
        assert_eq!(b.approvals, 1);
    }
    let elapsed_us = start.elapsed().as_micros();
    // 12-step task: bundle approves once; per-step baseline approves 12x.
    let task_steps = 12u64;
    println!(
        "{{\"runs\":{runs},\"adversarialAttempts\":{attempts},\"rejected\":{rejected},\"breaches\":{breaches},\"approvalsPerTaskBundle\":1,\"approvalsPerTaskPerStepBaseline\":{task_steps},\"taskSteps\":{task_steps},\"elapsedUs\":{elapsed_us}}}"
    );
}
