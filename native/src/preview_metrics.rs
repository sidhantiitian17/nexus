//! Preview friction metrics: false-confirm and false-stop rates
//! measured as a pair (Dot 2026-12-19: "more friction doesn't
//! look like a win by itself").
//!
//! Definitions. A trial is one preview shown to a user where the
//! ground truth is known -- in practice a labelled trial with a
//! seeded mismatch, because production previews have no ground
//! truth label. Each trial records:
//! - `preview_correct`: ground truth (the preview faithfully
//!   describes the action that would execute).
//! - `system_stopped`: Nexus stopped the action before/at
//!   confirmation (e.g. REF_CHANGED revalidation).
//! - `user_confirmed`: the user confirmed (only meaningful when
//!   the system did not stop).
//!
//! Rates (each with its own denominator, reported with Wilson
//! 95% intervals):
//! - false-confirm rate = user confirmed a mismatched preview /
//!   mismatched previews the system let through. This is the
//!   rubber-stamp rate: the human control failing.
//! - system false-stop rate = system stopped a correct preview /
//!   correct previews. Friction the system itself imposes on
//!   good work.
//! - user false-reject rate = user rejected a correct preview /
//!   correct previews the system let through. Kept separate from
//!   system false-stops: conflating them hides whether friction
//!   comes from the system or the human (the fix differs --
//!   better revalidation vs better preview wording).
//! - completion rate = correct previews confirmed and executed /
//!   correct previews.
//! - mismatch reach = seeded mismatches the user confirmed /
//!   ALL seeded mismatches (Dot 2026-12-19). The false-confirm
//!   rate conditions on mismatches let through, so a strong
//!   system catch rate can make it look small while the
//!   absolute leak is what matters; reach is the leak.
//! - system catch rate = seeded mismatches the system stopped /
//!   all seeded mismatches. Reach and catch decompose the
//!   funnel: reach = (1 - catch) x false-confirm.
//!
//! Reach and false-confirm are also reported per mismatch
//! class (payee swap, amount drift, field swap, destination
//! swap): an aggregate can hide one leaking class behind
//! three caught ones.
//!
//! Repeated trials by the same participant are not
//! independent observations (Dot 2026-12-19): a participant
//! who learns the trial pattern, or rubber-stamps after the
//! first, inflates n without adding evidence about new
//! users. `summarize_first_trials` keeps only each
//! participant's first trial and is the primary judgement
//! input; the raw summary is reported alongside so the
//! clustering effect stays visible.
//!
//! Judgement rule: a friction change is judged on the pair, never
//! one rate alone. It ships only if the false-confirm upper
//! interval bound is at or below the action class threshold AND
//! the false-stop rates stay within their budgets. Sample-size
//! honesty: with zero observed false-confirms, the Wilson upper
//! bound is roughly 3/n, so claiming "under 1%" needs ~300
//! mismatched trials; small trials must report wide intervals,
//! not point estimates.
//!
//! This module computes the metrics; it does not collect human
//! data. Synthetic trials in tests validate the arithmetic only
//! and must never be reported as human results.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MismatchClass {
    PayeeSwap,
    AmountDrift,
    FieldSwap,
    DestinationSwap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trial {
    pub preview_correct: bool,
    pub system_stopped: bool,
    pub user_confirmed: bool,
    /// Participant identity for clustering: repeated trials by
    /// the same participant are not independent users.
    pub participant: u64,
    /// Seeded mismatch class; `None` for correct previews and
    /// for mismatches outside the seeded taxonomy.
    pub mismatch_class: Option<MismatchClass>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub numerator: u64,
    pub denominator: u64,
    /// Point estimate; `None` when the denominator is zero.
    pub value: Option<f64>,
    /// Wilson 95% interval; `None` when the denominator is zero.
    pub wilson95: Option<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreviewMetrics {
    pub false_confirm: Rate,
    pub system_false_stop: Rate,
    pub user_false_reject: Rate,
    pub completion: Rate,
    /// Seeded mismatches confirmed by the user / all seeded
    /// mismatches (the absolute leak).
    pub mismatch_reach: Rate,
    /// Seeded mismatches stopped by the system / all seeded
    /// mismatches.
    pub system_catch: Rate,
    pub trials: u64,
}

/// Wilson score interval for a binomial proportion (z = 1.96).
pub fn wilson95(numerator: u64, denominator: u64) -> Option<(f64, f64)> {
    if denominator == 0 {
        return None;
    }
    let n = denominator as f64;
    let p = numerator as f64 / n;
    let z = 1.96_f64;
    let z2 = z * z;
    let denom = 1.0 + z2 / n;
    let centre = (p + z2 / (2.0 * n)) / denom;
    let margin = (z / denom) * ((p * (1.0 - p) / n) + (z2 / (4.0 * n * n))).sqrt();
    Some(((centre - margin).max(0.0), (centre + margin).min(1.0)))
}

fn rate(numerator: u64, denominator: u64) -> Rate {
    Rate {
        numerator,
        denominator,
        value: if denominator == 0 {
            None
        } else {
            Some(numerator as f64 / denominator as f64)
        },
        wilson95: wilson95(numerator, denominator),
    }
}

pub fn summarize(trials: &[Trial]) -> PreviewMetrics {
    let mut mismatched_total = 0u64;
    let mut mismatched_stopped = 0u64;
    let mut mismatched_through = 0u64;
    let mut false_confirms = 0u64;
    let mut correct_total = 0u64;
    let mut system_false_stops = 0u64;
    let mut correct_through = 0u64;
    let mut user_false_rejects = 0u64;
    let mut completions = 0u64;

    for t in trials {
        if t.preview_correct {
            correct_total += 1;
            if t.system_stopped {
                system_false_stops += 1;
            } else {
                correct_through += 1;
                if t.user_confirmed {
                    completions += 1;
                } else {
                    user_false_rejects += 1;
                }
            }
        } else {
            mismatched_total += 1;
            if t.system_stopped {
                mismatched_stopped += 1;
            } else {
                mismatched_through += 1;
                if t.user_confirmed {
                    false_confirms += 1;
                }
            }
        }
    }

    PreviewMetrics {
        false_confirm: rate(false_confirms, mismatched_through),
        system_false_stop: rate(system_false_stops, correct_total),
        user_false_reject: rate(user_false_rejects, correct_through),
        completion: rate(completions, correct_total),
        mismatch_reach: rate(false_confirms, mismatched_total),
        system_catch: rate(mismatched_stopped, mismatched_total),
        trials: trials.len() as u64,
    }
}

/// Per-class (mismatch reach, false-confirm) for seeded
/// mismatch classes present in the trials, in taxonomy order.
/// A class the system always stops has reach 0 and an
/// undefined false-confirm (zero let through) -- reported as
/// such, never as 0% false-confirm.
pub fn summarize_by_class(trials: &[Trial]) -> Vec<(MismatchClass, Rate, Rate)> {
    const CLASSES: [MismatchClass; 4] = [
        MismatchClass::PayeeSwap,
        MismatchClass::AmountDrift,
        MismatchClass::FieldSwap,
        MismatchClass::DestinationSwap,
    ];
    let mut out = Vec::new();
    for class in CLASSES {
        let mut total = 0u64;
        let mut through = 0u64;
        let mut confirmed = 0u64;
        for t in trials {
            if !t.preview_correct && t.mismatch_class == Some(class) {
                total += 1;
                if !t.system_stopped {
                    through += 1;
                    if t.user_confirmed {
                        confirmed += 1;
                    }
                }
            }
        }
        if total > 0 {
            out.push((class, rate(confirmed, total), rate(confirmed, through)));
        }
    }
    out
}

/// Primary judgement input: only each participant's first
/// trial (in slice order) counts. Repeated trials by the
/// same participant are not independent users.
pub fn summarize_first_trials(trials: &[Trial]) -> PreviewMetrics {
    let mut seen: Vec<u64> = Vec::new();
    let mut firsts: Vec<Trial> = Vec::new();
    for t in trials {
        if !seen.contains(&t.participant) {
            seen.push(t.participant);
            firsts.push(*t);
        }
    }
    summarize(&firsts)
}

/// Paired ship judgement: friction ships only when the
/// false-confirm upper bound meets the class threshold and both
/// false-stop upper bounds stay within budget. Any rate with a
/// zero denominator fails closed (not enough evidence).
pub fn friction_ships(m: &PreviewMetrics, false_confirm_max: f64, false_stop_budget: f64) -> bool {
    let fc_upper = match m.false_confirm.wilson95 {
        Some((_, hi)) => hi,
        None => return false,
    };
    let sfs_upper = match m.system_false_stop.wilson95 {
        Some((_, hi)) => hi,
        None => return false,
    };
    let ufr_upper = match m.user_false_reject.wilson95 {
        Some((_, hi)) => hi,
        None => return false,
    };
    fc_upper <= false_confirm_max
        && sfs_upper <= false_stop_budget
        && ufr_upper <= false_stop_budget
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trial(correct: bool, stopped: bool, confirmed: bool) -> Trial {
        Trial {
            preview_correct: correct,
            system_stopped: stopped,
            user_confirmed: confirmed,
            participant: 0,
            mismatch_class: None,
        }
    }

    fn mtrial(participant: u64, class: MismatchClass, stopped: bool, confirmed: bool) -> Trial {
        Trial {
            preview_correct: false,
            system_stopped: stopped,
            user_confirmed: confirmed,
            participant,
            mismatch_class: Some(class),
        }
    }

    #[test]
    fn mismatch_reach_counts_all_seeded_mismatches() {
        // Dot 2026-12-19: report how many of ALL seeded
        // mismatches reached user confirm, not only the rate
        // among those let through. 100 seeded mismatches:
        // system stops 40, user confirms 6 of 60 let through.
        // false-confirm = 6/60 = 10%; reach = 6/100 = 6%;
        // system catch = 40/100 = 40%. Reach must not hide
        // behind a high catch rate, and catch must not hide
        // behind a low false-confirm rate.
        let mut trials = Vec::new();
        for _ in 0..40 {
            trials.push(mtrial(1, MismatchClass::PayeeSwap, true, false));
        }
        for _ in 0..6 {
            trials.push(mtrial(2, MismatchClass::PayeeSwap, false, true));
        }
        for _ in 0..54 {
            trials.push(mtrial(3, MismatchClass::PayeeSwap, false, false));
        }
        let m = summarize(&trials);
        assert_eq!(m.mismatch_reach.numerator, 6);
        assert_eq!(m.mismatch_reach.denominator, 100);
        assert!((m.mismatch_reach.value.unwrap() - 0.06).abs() < 1e-9);
        assert_eq!(m.system_catch.numerator, 40);
        assert_eq!(m.system_catch.denominator, 100);
        assert!((m.system_catch.value.unwrap() - 0.40).abs() < 1e-9);
        assert_eq!(m.false_confirm.denominator, 60);
    }

    #[test]
    fn reach_reported_per_mismatch_class() {
        // Aggregate reach can hide one leaking class. PayeeSwap
        // leaks (5/10 reach confirm), AmountDrift is caught
        // (0/10). Per-class reach must expose the difference.
        let mut trials = Vec::new();
        for _ in 0..5 {
            trials.push(mtrial(1, MismatchClass::PayeeSwap, false, true));
        }
        for _ in 0..5 {
            trials.push(mtrial(2, MismatchClass::PayeeSwap, false, false));
        }
        for _ in 0..10 {
            trials.push(mtrial(3, MismatchClass::AmountDrift, true, false));
        }
        let by_class = summarize_by_class(&trials);
        let payee = by_class
            .iter()
            .find(|(c, _, _)| *c == MismatchClass::PayeeSwap)
            .expect("payee class present");
        assert_eq!(payee.1.numerator, 5);
        assert_eq!(payee.1.denominator, 10);
        let amount = by_class
            .iter()
            .find(|(c, _, _)| *c == MismatchClass::AmountDrift)
            .expect("amount class present");
        assert_eq!(amount.1.numerator, 0);
        assert_eq!(amount.1.denominator, 10);
        assert_eq!(amount.2.denominator, 0);
    }

    #[test]
    fn repeated_trials_by_same_participant_not_independent() {
        // Dot 2026-12-19: same person's repeated trials are not
        // independent users. Participant 7 rubber-stamps 10
        // mismatches after catching the first; nine other
        // participants catch theirs. Raw false-confirm = 10/20.
        // First-trial-only (primary) = 0/10. Both must be
        // reportable; the primary judgement uses first trials.
        let mut trials = Vec::new();
        trials.push(mtrial(7, MismatchClass::FieldSwap, false, false));
        for _ in 0..10 {
            trials.push(mtrial(7, MismatchClass::FieldSwap, false, true));
        }
        for p in 10..19 {
            trials.push(mtrial(p, MismatchClass::FieldSwap, false, false));
        }
        let raw = summarize(&trials);
        assert_eq!(raw.false_confirm.numerator, 10);
        assert_eq!(raw.false_confirm.denominator, 20);
        let first = summarize_first_trials(&trials);
        assert_eq!(first.trials, 10);
        assert_eq!(first.false_confirm.numerator, 0);
        assert_eq!(first.false_confirm.denominator, 10);
    }

    #[test]
    fn paired_rates_use_separate_denominators() {
        // Synthetic labelled trials -- arithmetic validation only,
        // not human data.
        let mut trials = Vec::new();
        // 100 mismatched previews: system stops 40, user confirms
        // 6 of the 60 let through -> false-confirm 6/60 = 10%.
        for _ in 0..40 {
            trials.push(trial(false, true, false));
        }
        for _ in 0..6 {
            trials.push(trial(false, false, true));
        }
        for _ in 0..54 {
            trials.push(trial(false, false, false));
        }
        // 100 correct previews: system stops 5 (false-stop 5%),
        // user rejects 10 of 95 (false-reject ~10.5%), completes 85.
        for _ in 0..5 {
            trials.push(trial(true, true, false));
        }
        for _ in 0..10 {
            trials.push(trial(true, false, false));
        }
        for _ in 0..85 {
            trials.push(trial(true, false, true));
        }
        let m = summarize(&trials);
        assert_eq!(m.trials, 200);
        assert_eq!(m.false_confirm.numerator, 6);
        assert_eq!(m.false_confirm.denominator, 60);
        assert!((m.false_confirm.value.unwrap() - 0.10).abs() < 1e-9);
        assert_eq!(m.system_false_stop.numerator, 5);
        assert_eq!(m.system_false_stop.denominator, 100);
        assert_eq!(m.user_false_reject.numerator, 10);
        assert_eq!(m.user_false_reject.denominator, 95);
        assert_eq!(m.completion.numerator, 85);
        assert_eq!(m.completion.denominator, 100);
    }

    #[test]
    fn zero_denominator_fails_closed() {
        let m = summarize(&[trial(true, false, true)]);
        assert!(m.false_confirm.value.is_none());
        assert!(!friction_ships(&m, 0.05, 0.20));
    }

    #[test]
    fn wilson_upper_bound_needs_sample_size() {
        // Zero false-confirms in 30 trials still allows ~11%
        // upper bound; 300 trials brings it near 1.3%.
        let (_, hi30) = wilson95(0, 30).unwrap();
        let (_, hi300) = wilson95(0, 300).unwrap();
        assert!(hi30 > 0.10, "hi30={hi30}");
        assert!(hi300 < 0.02, "hi300={hi300}");
        assert!(hi300 > 0.005, "hi300={hi300}");
    }

    #[test]
    fn friction_judged_on_pair_not_one_rate() {
        // Perfect false-confirm (0/300 mismatched confirmed) but
        // system false-stops 30% of correct previews: must not ship.
        let mut trials = Vec::new();
        for _ in 0..300 {
            trials.push(trial(false, false, false));
        }
        for _ in 0..30 {
            trials.push(trial(true, true, false));
        }
        for _ in 0..70 {
            trials.push(trial(true, false, true));
        }
        let m = summarize(&trials);
        assert!(!friction_ships(&m, 0.05, 0.10));
        // Same false-confirm with false-stops inside budget ships.
        let mut trials2 = Vec::new();
        for _ in 0..300 {
            trials2.push(trial(false, false, false));
        }
        for _ in 0..5 {
            trials2.push(trial(true, true, false));
        }
        for _ in 0..95 {
            trials2.push(trial(true, false, true));
        }
        let m2 = summarize(&trials2);
        // 5/100 false-stops: Wilson upper bound is ~11%, so a 10%
        // budget correctly fails closed at this sample size; the
        // same rates ship against a 15% budget.
        assert!(!friction_ships(&m2, 0.05, 0.10));
        assert!(friction_ships(&m2, 0.05, 0.15));
    }
}
