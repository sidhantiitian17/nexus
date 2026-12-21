//! LATENCY-01/02: per-op latency profile.
//!
//! Har operation ka wall time, dispatch aur confirm hissa naapa jaata
//! hai; profile p50/p95/p99 aur kul wall mein share ke saath
//! bottleneck saaf dikhata hai. Chrome/pipe split tab tak
//! `unattributed` hai jab tak clock alignment ka tight bound saboot
//! se na mile — enclosure check sirf sanity hai, pipe latency nahi.
//!
//! LATENCY-02 (Dot review): share sirf is session ke samples ka hai
//! (`shareScope: session_samples_only`), general workload ka nahi;
//! ek cold navigation se cold p95 nahi banta. Same build par
//! off/on paired comparison hota hai — ping ki observed latency
//! overhead ki bound nahi hai. Launch -> ready -> first navigation
//! alag monotonic marks hain; bachi hui wall launch time nahi hai.
//!
//! LATENCY-03 (Dot review 2026-12-19): profiling opt-in hai. Paired
//! naap mein warm delta <=0.1ms unresolved raha, isliye sirf
//! explicit `NEXUS_LATENCY_PROFILE=on` (ya 1/true) chalu karta
//! hai; env absent matlab band, aur band hona summary ke
//! `instrumentationEnabled: false` se dikhta hai.

use std::collections::BTreeMap;

use serde_json::{json, Value};

pub const DEFAULT_SAMPLE_CAP: usize = 100_000;

#[derive(Debug, Clone)]
struct OpSample {
    op: String,
    wall_ms: f64,
    dispatch_ms: Option<f64>,
    confirm_ms: Option<f64>,
    ok: bool,
}

/// Session-bhar ka per-op latency profile. Samples cap par rukte
/// hain (dropped gin liye jaate hain) taaki lamba session memory
/// na khaaye; record ka kharcha ek Vec push hai.
#[derive(Debug)]
pub struct LatencyProfile {
    samples: Vec<OpSample>,
    cap: usize,
    dropped: u64,
    enabled: bool,
}

impl Default for LatencyProfile {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyProfile {
    pub fn new() -> Self {
        Self::with_cap(DEFAULT_SAMPLE_CAP)
    }

    pub fn with_cap(cap: usize) -> Self {
        Self {
            samples: Vec::new(),
            cap,
            dropped: 0,
            enabled: true,
        }
    }

    pub fn with_enabled(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::new()
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn record(
        &mut self,
        op: &str,
        wall_ms: f64,
        dispatch_ms: Option<f64>,
        confirm_ms: Option<f64>,
        ok: bool,
    ) {
        if !self.enabled {
            return;
        }
        if self.samples.len() >= self.cap {
            self.dropped += 1;
            return;
        }
        self.samples.push(OpSample {
            op: op.to_string(),
            wall_ms: sanitize_ms(wall_ms),
            dispatch_ms: dispatch_ms.map(sanitize_ms),
            confirm_ms: confirm_ms.map(sanitize_ms),
            ok,
        });
    }

    pub fn summary_json(&self) -> Value {
        let total_wall: f64 = self.samples.iter().map(|s| s.wall_ms).sum();
        let mut by_op: BTreeMap<&str, Vec<&OpSample>> = BTreeMap::new();
        for s in &self.samples {
            by_op.entry(s.op.as_str()).or_default().push(s);
        }
        let mut ops: Vec<Value> = by_op
            .into_iter()
            .map(|(op, rows)| {
                let wall: Vec<f64> = rows.iter().map(|r| r.wall_ms).collect();
                let dispatch: Vec<f64> = rows.iter().filter_map(|r| r.dispatch_ms).collect();
                let confirm: Vec<f64> = rows.iter().filter_map(|r| r.confirm_ms).collect();
                let op_wall: f64 = wall.iter().sum();
                json!({
                    "op": op,
                    "n": rows.len(),
                    "errors": rows.iter().filter(|r| !r.ok).count(),
                    "wallP50Ms": pct_json(&wall, 50.0),
                    "wallP95Ms": pct_json(&wall, 95.0),
                    "wallP99Ms": pct_json(&wall, 99.0),
                    "wallMaxMs": round3(wall.iter().copied().fold(0.0_f64, f64::max)),
                    "wallTotalMs": round3(op_wall),
                    "shareOfWallPct": if total_wall > 0.0 {
                        json!(round3(op_wall / total_wall * 100.0))
                    } else {
                        json!(0.0)
                    },
                    "dispatchP50Ms": pct_json(&dispatch, 50.0),
                    "dispatchP95Ms": pct_json(&dispatch, 95.0),
                    "confirmP50Ms": pct_json(&confirm, 50.0),
                    "confirmP95Ms": pct_json(&confirm, 95.0),
                })
            })
            .collect();
        // Bottleneck pehle: kul wall share descending, tie par naam.
        ops.sort_by(|a, b| {
            let sa = a["shareOfWallPct"].as_f64().unwrap_or(0.0);
            let sb = b["shareOfWallPct"].as_f64().unwrap_or(0.0);
            sb.partial_cmp(&sa)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    a["op"]
                        .as_str()
                        .unwrap_or("")
                        .cmp(b["op"].as_str().unwrap_or(""))
                })
        });
        json!({
            "instrumentationEnabled": self.enabled,
            // Share is session ke samples ka hai — fixture/session
            // badalte hi share badlega; general workload claim nahi.
            "shareScope": "session_samples_only",
            "totalSamples": self.samples.len(),
            "droppedSamples": self.dropped,
            "totalWallMs": round3(total_wall),
            "bottleneck": ops.first().and_then(|o| o["op"].as_str()).map(|s| json!(s)).unwrap_or(Value::Null),
            // Chrome ke andar ka samay vs pipe ka samay alag karne ka
            // tight clock bound abhi saboot se nahi mila; enclosure
            // check sirf sanity hai. Isliye split imaandaari se
            // unattributed hai, andaza nahi lagaya gaya.
            "chromePipeSplit": "unattributed",
            "ops": ops,
        })
    }
}

/// Launch -> ready -> first navigation ke monotonic marks.
/// Jo stage abhi hua nahi, uska mark/duration null hai — andaza
/// kabhi nahi. Duration sirf tab jab kram sahi ho.
#[derive(Debug, Default, Clone, Copy)]
pub struct LaunchMarks {
    pub engine_start_ns: Option<i64>,
    pub chrome_launch_start_ns: Option<i64>,
    pub chrome_ready_ns: Option<i64>,
    pub first_navigate_start_ns: Option<i64>,
    /// Page.navigate dispatch ka mark (ensure_ready ke baad).
    /// Cold case mein navigate op hi launch trigger karta hai,
    /// isliye ready -> navigate-start negative hota hai aur null
    /// rehta hai; ready -> dispatch hi sahi stage hai.
    pub first_navigate_dispatch_ns: Option<i64>,
    pub first_navigate_end_ns: Option<i64>,
    /// COLD-03: target discovery ka saboot (cdp::TargetStats se).
    /// Event mode mein getTargetsCalls 0 hona chahiye; yahi
    /// poll-hatne ka bahar-se-verify hone wala saboot hai.
    pub target_discovery: Option<&'static str>,
    pub target_wait_ms: Option<f64>,
    pub get_targets_calls: Option<u32>,
    /// COLD-04 named phases (cdp::PhaseStats se): font-seed copy
    /// (spawn mein), attach, pipelined enables, fontcache harvest.
    /// target_wait_ms ke saath ye launchToReady ko partition karte
    /// hain; bacha hua residual hai (fork/proxy/pipe/adoption).
    pub font_seed_ms: Option<f64>,
    pub attach_ms: Option<f64>,
    pub enables_ms: Option<f64>,
    pub harvest_ms: Option<f64>,
}

/// COLD-04 residual gate ka pre-declared epsilon: phase durations
/// Instant se aur total monotonic_ns se aata hai; clock-read order
/// ka shor isse zyada ho toh harness jhooth bol raha hai.
pub const RESIDUAL_EPSILON_MS: f64 = 1.0;

fn stage_ms(from: Option<i64>, to: Option<i64>) -> Value {
    match (from, to) {
        (Some(a), Some(b)) if b >= a => json!(round3((b - a) as f64 / 1_000_000.0)),
        _ => Value::Null,
    }
}

impl LaunchMarks {
    pub fn json(&self) -> Value {
        // COLD-04: residual sirf tab jab total aur saare named
        // phases present hon; warna null — aadhe naap par gate
        // pass bolna jhooth hoga. Negative residual clamp nahi
        // hota, raw dikhta hai aur gate fail hota hai.
        let total_ms = match (self.chrome_launch_start_ns, self.chrome_ready_ns) {
            (Some(a), Some(b)) if b >= a => Some((b - a) as f64 / 1_000_000.0),
            _ => None,
        };
        let phases = [
            self.font_seed_ms,
            self.target_wait_ms,
            self.attach_ms,
            self.enables_ms,
            self.harvest_ms,
        ];
        let phase_sum_ms = if phases.iter().all(Option::is_some) {
            Some(phases.iter().map(|p| p.unwrap()).sum::<f64>())
        } else {
            None
        };
        let residual_ms = match (total_ms, phase_sum_ms) {
            (Some(t), Some(s)) => Some(t - s),
            _ => None,
        };
        let residual_gate = residual_ms.map(|r| {
            if r >= -RESIDUAL_EPSILON_MS {
                "pass"
            } else {
                "fail"
            }
        });
        json!({
            "engineStartMonotonicNs": self.engine_start_ns,
            "chromeLaunchStartMonotonicNs": self.chrome_launch_start_ns,
            "chromeReadyMonotonicNs": self.chrome_ready_ns,
            "firstNavigateStartMonotonicNs": self.first_navigate_start_ns,
            "firstNavigateDispatchMonotonicNs": self.first_navigate_dispatch_ns,
            "firstNavigateEndMonotonicNs": self.first_navigate_end_ns,
            "launchToReadyMs": stage_ms(self.chrome_launch_start_ns, self.chrome_ready_ns),
            "readyToFirstNavigateMs": stage_ms(self.chrome_ready_ns, self.first_navigate_start_ns),
            "readyToFirstNavigateDispatchMs": stage_ms(self.chrome_ready_ns, self.first_navigate_dispatch_ns),
            "firstNavigateDispatchToEndMs": stage_ms(self.first_navigate_dispatch_ns, self.first_navigate_end_ns),
            "firstNavigateWallMs": stage_ms(self.first_navigate_start_ns, self.first_navigate_end_ns),
            "targetDiscovery": self.target_discovery,
            "targetWaitMs": self.target_wait_ms.map(round3),
            "getTargetsCalls": self.get_targets_calls,
            "fontSeedMs": self.font_seed_ms.map(round3),
            "attachMs": self.attach_ms.map(round3),
            "enablesMs": self.enables_ms.map(round3),
            "harvestMs": self.harvest_ms.map(round3),
            "phaseSumMs": phase_sum_ms.map(round3),
            "residualMs": residual_ms.map(round3),
            "residualGate": residual_gate,
        })
    }
}

/// `NEXUS_LATENCY_PROFILE` ka parse: profiling opt-in hai
/// (LATENCY-03, Dot review 2026-12-19). Paired off/on naap mein
/// warm-op delta <=0.1ms noise se resolve nahi hua, isliye
/// default-on ka sambhav kharcha bina maange nahi lagega. Sirf
/// explicit on/1/true chalu karta hai; baaki sab (env absent,
/// off/0/false, ajnabi value) band rakhta hai. Band hona summary
/// ke `instrumentationEnabled: false` se dikhta hai.
pub fn enabled_from_env_value(v: Option<&str>) -> bool {
    matches!(
        v.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("on" | "1" | "true")
    )
}

pub fn enabled_from_env() -> bool {
    enabled_from_env_value(std::env::var("NEXUS_LATENCY_PROFILE").ok().as_deref())
}

fn sanitize_ms(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        0.0
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn pct_json(values: &[f64], pct: f64) -> Value {
    match percentile(values, pct) {
        Some(v) => json!(round3(v)),
        None => Value::Null,
    }
}

/// Nearest-rank percentile; khaali par None. Input copy sort hota
/// hai taaki caller ka kram na bigde.
pub fn percentile(values: &[f64], pct: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.clamp(1, sorted.len()) - 1;
    Some(sorted[idx])
}

/// CDP event timestamp (seconds, double, monotonic TimeTicks) ka
/// enclosure check: send <= event <= receive. Ye sirf alignment
/// sanity hai — interval chauda ho toh bada offset bhi pass ho
/// sakta hai, isliye isse pipe latency kabhi nahi nikali jaati.
// Network event join abhi wired nahi hai (engine Network timestamps
// surface nahi karta); enclosure helper + shifted negative control
// test mein pin hai taaki join aate hi galat claim na bane.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Enclosure {
    pub enclosed: bool,
    pub violation_ns: i64,
}

#[allow(dead_code)]
pub fn check_enclosure(send_ns: i64, event_ts_seconds: f64, receive_ns: i64) -> Enclosure {
    if !event_ts_seconds.is_finite() || receive_ns < send_ns {
        return Enclosure {
            enclosed: false,
            violation_ns: i64::MAX,
        };
    }
    let event_ns = (event_ts_seconds * 1_000_000_000.0).round() as i64;
    if event_ns < send_ns {
        Enclosure {
            enclosed: false,
            violation_ns: send_ns - event_ns,
        }
    } else if event_ns > receive_ns {
        Enclosure {
            enclosed: false,
            violation_ns: event_ns - receive_ns,
        }
    } else {
        Enclosure {
            enclosed: true,
            violation_ns: 0,
        }
    }
}

fn clock_ns(clock: libc::clockid_t) -> Option<i64> {
    // SAFETY: timespec stack par hai, clock_gettime sirf usi mein
    // likhta hai; clock id compile-time constant hai.
    unsafe {
        let mut ts: libc::timespec = std::mem::zeroed();
        if libc::clock_gettime(clock, &mut ts) != 0 {
            return None;
        }
        Some(ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64)
    }
}

/// Raw CLOCK_MONOTONIC nanoseconds — wahi clock jo Linux par
/// Chrome ke TimeTicks/CDP timestamps use karte hain. Rust ka
/// `Instant` raw value expose nahi karta, isliye libc FFI hai
/// (koi nayi dependency nahi; libc pehle se hai).
pub fn monotonic_ns() -> Option<i64> {
    clock_ns(libc::CLOCK_MONOTONIC)
}

/// Is process ka kul CPU samay (user+system), seedha naapa hua —
/// wall se andaza nahi. Instrumentation overhead isse alag hota hai.
pub fn process_cpu_ns() -> Option<i64> {
    clock_ns(libc::CLOCK_PROCESS_CPUTIME_ID)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(|i| i as f64).collect();
        assert_eq!(percentile(&v, 50.0), Some(50.0));
        assert_eq!(percentile(&v, 95.0), Some(95.0));
        assert_eq!(percentile(&v, 99.0), Some(99.0));
        assert_eq!(percentile(&[], 50.0), None);
        assert_eq!(percentile(&[7.0], 95.0), Some(7.0));
    }

    #[test]
    fn profile_ranks_bottleneck_by_total_wall_share() {
        let mut p = LatencyProfile::new();
        for _ in 0..10 {
            p.record("extract", 1.0, Some(0.5), Some(0.2), true);
        }
        for _ in 0..2 {
            p.record("navigate", 100.0, Some(90.0), Some(5.0), true);
        }
        p.record("click", 10.0, None, None, false);
        let s = p.summary_json();
        let ops = s["ops"].as_array().unwrap();
        assert_eq!(ops[0]["op"], "navigate");
        assert_eq!(ops[0]["n"], 2);
        assert_eq!(ops[0]["wallP50Ms"], 100.0);
        // kul wall = 10 + 200 + 10 = 220; navigate share ~90.9%
        let share = ops[0]["shareOfWallPct"].as_f64().unwrap();
        assert!((share - 90.909).abs() < 0.01, "share={share}");
        assert_eq!(s["bottleneck"], "navigate");
        assert_eq!(s["totalSamples"], 13);
        assert_eq!(s["chromePipeSplit"], "unattributed");
        let click = ops.iter().find(|o| o["op"] == "click").unwrap();
        assert_eq!(click["errors"], 1);
        assert!(click["dispatchP50Ms"].is_null());
    }

    #[test]
    fn profile_caps_samples_and_counts_dropped() {
        let mut p = LatencyProfile::with_cap(3);
        for _ in 0..5 {
            p.record("ping", 0.1, Some(0.0), Some(0.0), true);
        }
        let s = p.summary_json();
        assert_eq!(s["totalSamples"], 3);
        assert_eq!(s["droppedSamples"], 2);
    }

    #[test]
    fn enclosure_check_and_shifted_negative_control() {
        // send=1_000_000ns, event ts=0.0015s (=1_500_000ns), recv=2_000_000ns
        let ok = check_enclosure(1_000_000, 0.0015, 2_000_000);
        assert!(ok.enclosed);
        assert_eq!(ok.violation_ns, 0);
        // Deliberately shifted +5ms: enclosure tootna chahiye.
        let shifted = check_enclosure(1_000_000, 0.0065, 2_000_000);
        assert!(!shifted.enclosed);
        assert!(shifted.violation_ns > 1_000_000);
        // Shifted peeche bhi.
        let early = check_enclosure(1_000_000, 0.0005, 2_000_000);
        assert!(!early.enclosed);
        // NaN/inf kabhi enclosed nahi.
        assert!(!check_enclosure(0, f64::NAN, 10).enclosed);
    }

    #[test]
    fn monotonic_and_cpu_clocks_advance() {
        let a = monotonic_ns().expect("CLOCK_MONOTONIC");
        let b = monotonic_ns().expect("CLOCK_MONOTONIC");
        assert!(b >= a);
        let c1 = process_cpu_ns().expect("CLOCK_PROCESS_CPUTIME_ID");
        let mut acc = 0u64;
        for i in 0..200_000u64 {
            acc = acc.wrapping_add(i ^ (i << 1));
        }
        std::hint::black_box(acc);
        let c2 = process_cpu_ns().expect("CLOCK_PROCESS_CPUTIME_ID");
        assert!(c2 >= c1);
    }

    #[test]
    fn disabled_profile_records_nothing_and_scopes_claims() {
        // LATENCY-02 (Dot review): instrumentation off/on same build
        // par compare ho sake; share sirf is session ke samples ka
        // hai, general workload ka nahi — scope output mein hi ho.
        let mut p = LatencyProfile::with_enabled(false);
        p.record("ping", 0.1, Some(0.0), Some(0.0), true);
        let s = p.summary_json();
        assert_eq!(s["instrumentationEnabled"], false);
        assert_eq!(s["totalSamples"], 0);
        assert_eq!(s["shareScope"], "session_samples_only");
        assert!(s["bottleneck"].is_null());
        let mut on = LatencyProfile::with_enabled(true);
        on.record("ping", 0.1, Some(0.0), Some(0.0), true);
        let s = on.summary_json();
        assert_eq!(s["instrumentationEnabled"], true);
        assert_eq!(s["totalSamples"], 1);
    }

    #[test]
    fn launch_marks_report_stage_durations_or_null() {
        // Launch -> ready -> first navigation alag marks; bachi hui
        // wall ko launch time bolna band. Jo mark nahi, woh null.
        let mut m = LaunchMarks::default();
        let empty = m.json();
        assert!(empty["launchToReadyMs"].is_null());
        assert!(empty["readyToFirstNavigateMs"].is_null());
        assert!(empty["firstNavigateWallMs"].is_null());
        m.engine_start_ns = Some(1_000_000_000);
        m.chrome_launch_start_ns = Some(1_100_000_000);
        m.chrome_ready_ns = Some(2_600_000_000);
        m.first_navigate_start_ns = Some(2_650_000_000);
        m.first_navigate_dispatch_ns = Some(2_660_000_000);
        m.first_navigate_end_ns = Some(2_900_000_000);
        let j = m.json();
        assert_eq!(j["launchToReadyMs"], 1500.0);
        assert_eq!(j["readyToFirstNavigateMs"], 50.0);
        assert_eq!(j["firstNavigateWallMs"], 250.0);
        assert_eq!(j["readyToFirstNavigateDispatchMs"], 60.0);
        assert_eq!(j["firstNavigateDispatchToEndMs"], 240.0);
        // Ulta kram (clock gadbad) duration nahi, null.
        m.chrome_ready_ns = Some(500_000_000);
        assert!(m.json()["launchToReadyMs"].is_null());
    }

    #[test]
    fn launch_marks_carry_target_discovery_proof() {
        // COLD-03: discovery saboot marks mein; jo nahi naapa, null.
        let mut m = LaunchMarks::default();
        let empty = m.json();
        assert!(empty["targetDiscovery"].is_null());
        assert!(empty["targetWaitMs"].is_null());
        assert!(empty["getTargetsCalls"].is_null());
        m.target_discovery = Some("event");
        m.target_wait_ms = Some(12.3456);
        m.get_targets_calls = Some(0);
        let j = m.json();
        assert_eq!(j["targetDiscovery"], "event");
        assert_eq!(j["targetWaitMs"], 12.346);
        assert_eq!(j["getTargetsCalls"], 0);
    }

    #[test]
    fn cold04_residual_gate_pass_fail_and_missing() {
        // COLD-04: named phases ka sum launchToReady se zyada nahi
        // hona chahiye; residual = total - sum, clamp kabhi nahi.
        let mut m = LaunchMarks {
            chrome_launch_start_ns: Some(1_000_000_000),
            chrome_ready_ns: Some(2_000_000_000), // total 1000 ms
            ..LaunchMarks::default()
        };
        // Phase missing hai toh gate null, pass ka jhooth nahi.
        let j = m.json();
        assert!(j["phaseSumMs"].is_null());
        assert!(j["residualMs"].is_null());
        assert!(j["residualGate"].is_null());
        m.font_seed_ms = Some(10.0);
        m.target_wait_ms = Some(800.0);
        m.attach_ms = Some(50.0);
        m.enables_ms = Some(30.0);
        m.harvest_ms = Some(0.0);
        let j = m.json();
        assert_eq!(j["fontSeedMs"], 10.0);
        assert_eq!(j["attachMs"], 50.0);
        assert_eq!(j["enablesMs"], 30.0);
        assert_eq!(j["harvestMs"], 0.0);
        assert_eq!(j["phaseSumMs"], 890.0);
        assert_eq!(j["residualMs"], 110.0);
        assert_eq!(j["residualGate"], "pass");
        // Sum total se bada: residual negative raw report, gate fail.
        m.target_wait_ms = Some(950.0);
        let j = m.json();
        assert_eq!(j["residualMs"], -40.0);
        assert_eq!(j["residualGate"], "fail");
        // Epsilon ke andar (-1 ms) clock-read order ka shor hai.
        m.target_wait_ms = Some(910.5);
        let j = m.json();
        assert_eq!(j["residualMs"], -0.5);
        assert_eq!(j["residualGate"], "pass");
    }

    #[test]
    fn latency_env_parse_is_opt_in() {
        // LATENCY-03 (Dot review 2026-12-19): profiling opt-in hai.
        // Paired off/on mein warm delta <=0.1ms unresolved raha, isliye
        // default-on ka kharcha bina maange nahi lagega. Sirf explicit
        // on/1/true chalu karta hai; baaki sab band. Band hona summary
        // mein instrumentationEnabled:false se dikhta hai, chupchaap
        // khaali profile nahi banta.
        assert!(!enabled_from_env_value(None));
        assert!(enabled_from_env_value(Some("on")));
        assert!(enabled_from_env_value(Some("1")));
        assert!(enabled_from_env_value(Some("true")));
        assert!(enabled_from_env_value(Some(" ON ")));
        assert!(!enabled_from_env_value(Some("off")));
        assert!(!enabled_from_env_value(Some("0")));
        assert!(!enabled_from_env_value(Some("false")));
        assert!(!enabled_from_env_value(Some("kuch-bhi")));
        assert!(!enabled_from_env_value(Some("")));
    }
}
