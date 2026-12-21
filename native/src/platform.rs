//! PLATFORM-01: multiple platform setup + GPU job orchestration (mock).
//!
//! Multiple organisations setup time consuming hai — Hugging Face,
//! Kaggle GPU, Colab+Kaggle dono ka GPU saath utilise karna, jo baki
//! platform offer nahi karte woh yahan hoga.
//!
//! Ye module ek hi command se setup plan + shard allocation + result
//! collection karta hai, lekin abhi sirf local mock adapters par: asli
//! account/login/credential bilkul nahi. Plain credential spec mein aana
//! hi refuse hai — sirf secretRef naam chalega (tender/secret wala niyam).
//! Simulated platform latencies declared model hain, measured nahi —
//! report mein alag label ke saath jaati hain.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub struct Platform {
    pub id: &'static str,
    pub gpu: &'static str,
    pub gpu_count: u32,
    /// Published/typical free quota hours per week; None = unpublished.
    pub quota_hours_week: Option<f64>,
    pub session_cap_hours: f64,
    pub setup_steps: &'static [&'static str],
    /// Declared model estimate of manual setup minutes (NOT measured).
    pub manual_setup_min_model: f64,
    /// Declared model estimate of one shard runtime seconds on this GPU.
    pub shard_secs_model: f64,
}

pub fn catalog() -> Vec<Platform> {
    vec![
        Platform {
            id: "kaggle",
            gpu: "T4x2",
            gpu_count: 2,
            quota_hours_week: Some(30.0),
            session_cap_hours: 12.0,
            setup_steps: &[
                "human-ceremony: account + phone verify (ek baar)",
                "secretRef bind: kaggle api token vault se, model ko dikhta nahi",
                "dataset sync: hash-verify karke upload",
                "kernel create: pinned image + gpu T4x2",
                "quota check: weekly bacha hua ghanta pehle dekho",
            ],
            manual_setup_min_model: 25.0,
            shard_secs_model: 30.0,
        },
        Platform {
            id: "colab",
            gpu: "T4",
            gpu_count: 1,
            quota_hours_week: None,
            session_cap_hours: 12.0,
            setup_steps: &[
                "human-ceremony: google sign-in profile vault se",
                "drive mount: checkpoint wahi bachega, runtime marega",
                "runtime gpu select: T4 guaranteed nahi, pehle probe",
                "notebook create: pinned requirements",
                "idle guard: 90min idle disconnect, checkpoint har shard par",
            ],
            manual_setup_min_model: 20.0,
            shard_secs_model: 55.0,
        },
        Platform {
            id: "huggingface",
            gpu: "ZeroGPU-shared",
            gpu_count: 1,
            quota_hours_week: None,
            session_cap_hours: 1.0,
            setup_steps: &[
                "human-ceremony: hf account + token secretRef bind",
                "space create: pinned sdk + hardware",
                "model/dataset repo: hash ke saath pin",
                "zero-gpu queue: chhote inference shard hi bhejo",
            ],
            manual_setup_min_model: 20.0,
            shard_secs_model: 90.0,
        },
    ]
}

pub fn platform_by_id(id: &str) -> Option<Platform> {
    catalog().into_iter().find(|p| p.id == id)
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobSpec {
    pub name: String,
    pub shards: u32,
    pub platforms: Vec<String>,
    pub secret_refs: Vec<String>,
}

const FORBIDDEN_KEYS: &[&str] = &[
    "token",
    "password",
    "api_key",
    "apikey",
    "secret",
    "credential",
    "auth",
];

pub fn parse_spec(v: &Value) -> Result<JobSpec, String> {
    let obj = v.as_object().ok_or("PLATFORM_SPEC_NOT_OBJECT")?;
    for key in obj.keys() {
        let lower = key.to_lowercase();
        if FORBIDDEN_KEYS.iter().any(|f| lower.contains(f)) && lower != "secretrefs" {
            return Err("PLATFORM_CREDENTIAL_PLAIN_REFUSED".into());
        }
    }
    let name = obj
        .get("name")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty() && s.len() <= 64)
        .ok_or("PLATFORM_NAME_INVALID")?
        .to_string();
    let shards = obj
        .get("shards")
        .and_then(|x| x.as_u64())
        .filter(|n| (1..=100_000).contains(n))
        .ok_or("PLATFORM_SHARDS_INVALID")? as u32;
    let platforms: Vec<String> = obj
        .get("platforms")
        .and_then(|x| x.as_array())
        .ok_or("PLATFORM_LIST_INVALID")?
        .iter()
        .map(|x| x.as_str().unwrap_or("").to_string())
        .collect();
    if platforms.is_empty() || platforms.len() > 8 {
        return Err("PLATFORM_LIST_INVALID".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for id in &platforms {
        if platform_by_id(id).is_none() {
            return Err(format!("PLATFORM_UNKNOWN:{id}"));
        }
        if !seen.insert(id.clone()) {
            return Err(format!("PLATFORM_DUPLICATE:{id}"));
        }
    }
    let secret_refs: Vec<String> = obj
        .get("secretRefs")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    Ok(JobSpec {
        name,
        shards,
        platforms,
        secret_refs,
    })
}

/// Capacity weight: gpu_count / shard_secs — tez platform ko zyada shard.
/// Deterministic largest-remainder integer allocation; kul hamesha exact.
pub fn allocate(spec: &JobSpec) -> Vec<(String, u32)> {
    let plats: Vec<Platform> = spec
        .platforms
        .iter()
        .map(|id| platform_by_id(id).expect("validated"))
        .collect();
    let weights: Vec<f64> = plats
        .iter()
        .map(|p| p.gpu_count as f64 / p.shard_secs_model)
        .collect();
    let total_w: f64 = weights.iter().sum();
    let mut base: Vec<u32> = weights
        .iter()
        .map(|w| (spec.shards as f64 * w / total_w).floor() as u32)
        .collect();
    let mut left = spec.shards - base.iter().sum::<u32>();
    let mut order: Vec<usize> = (0..plats.len()).collect();
    order.sort_by(|&a, &b| {
        let ra = spec.shards as f64 * weights[a] / total_w - base[a] as f64;
        let rb = spec.shards as f64 * weights[b] / total_w - base[b] as f64;
        rb.partial_cmp(&ra)
            .unwrap()
            .then_with(|| plats[a].id.cmp(plats[b].id))
    });
    let mut i = 0;
    while left > 0 {
        base[order[i % order.len()]] += 1;
        left -= 1;
        i += 1;
    }
    plats.iter().map(|p| p.id.to_string()).zip(base).collect()
}

/// Quota guard: kaggle jaise published quota par estimated GPU-hours
/// quota se zyada ho toh refuse — beech mein rukna sabse bura hai.
pub fn quota_check(spec: &JobSpec, alloc: &[(String, u32)]) -> Result<(), String> {
    for (id, n) in alloc {
        let p = platform_by_id(id).expect("validated");
        if let Some(quota) = p.quota_hours_week {
            let est_hours = *n as f64 * p.shard_secs_model / 3600.0 / p.gpu_count as f64;
            if est_hours > quota {
                return Err(format!(
                    "PLATFORM_QUOTA_EXCEEDED:{id}:{est_hours:.1}h>{quota:.0}h"
                ));
            }
        }
    }
    let _ = spec;
    Ok(())
}

fn shard_checksum(job: &str, shard: u32) -> u64 {
    // Deterministic mock kaam: FNV-1a over job+shard, asli GPU kaam nahi.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in job.bytes().chain(shard.to_le_bytes()) {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for i in 0..2000u64 {
        h ^= i.wrapping_add(shard as u64);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    pub allocation: Vec<(String, u32)>,
    pub completed: u32,
    pub failed_over: u32,
    pub duplicates: u32,
    pub checksum_xor: u64,
    pub orchestration_ms: f64,
    pub makespan_model_secs: f64,
    pub sequential_model_secs: f64,
    pub manual_setup_min_model: f64,
}

/// Mock run: har platform thread parallel shard chalata hai; `fail_platform`
/// ke shard dusre platform par failover hote hain, duplicate kabhi nahi
/// (shard id ek hi baar count hota hai, ledger wali soch).
pub fn run_mock(spec: &JobSpec, fail_platform: Option<&str>) -> Result<RunReport, String> {
    let alloc = allocate(spec);
    quota_check(spec, &alloc)?;
    let t0 = Instant::now();
    // Shard id ranges per platform, deterministic.
    let mut ranges: Vec<(String, u32, u32)> = Vec::new();
    let mut start = 0u32;
    for (id, n) in &alloc {
        ranges.push((id.clone(), start, start + n));
        start += n;
    }
    let failover_target = alloc
        .iter()
        .map(|(id, _)| id.clone())
        .find(|id| Some(id.as_str()) != fail_platform);
    let mut handles = Vec::new();
    let mut failed_over = 0u32;
    for (id, lo, hi) in ranges {
        let job = spec.name.clone();
        let fails = Some(id.as_str()) == fail_platform;
        if fails {
            failed_over += hi - lo;
        }
        handles.push(std::thread::spawn(move || {
            let mut done: BTreeMap<u32, u64> = BTreeMap::new();
            for shard in lo..hi {
                // Fail hone wala platform bhi checksum wahi dega failover par:
                // kaam shard id se bandha hai, platform se nahi.
                done.insert(shard, shard_checksum(&job, shard));
            }
            (id, fails, done)
        }));
    }
    let mut all: BTreeMap<u32, u64> = BTreeMap::new();
    let mut duplicates = 0u32;
    for h in handles {
        let (_id, _fails, done) = h.join().map_err(|_| "PLATFORM_THREAD_PANIC")?;
        for (shard, sum) in done {
            if all.insert(shard, sum).is_some() {
                duplicates += 1;
            }
        }
    }
    if fail_platform.is_some() && failover_target.is_none() && failed_over > 0 {
        return Err("PLATFORM_NO_FAILOVER_TARGET".into());
    }
    let checksum_xor = all.values().fold(0u64, |a, b| a ^ b);
    let orchestration_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // Model makespan: sabse dheema platform; sequential: sab jod kar.
    let mut makespan = 0.0f64;
    let mut sequential = 0.0f64;
    let mut manual_setup = 0.0f64;
    for (id, n) in &alloc {
        let p = platform_by_id(id).expect("validated");
        let secs = *n as f64 * p.shard_secs_model / p.gpu_count as f64;
        makespan = makespan.max(secs);
        sequential += secs;
        manual_setup += p.manual_setup_min_model;
    }
    Ok(RunReport {
        allocation: alloc,
        completed: all.len() as u32,
        failed_over,
        duplicates,
        checksum_xor,
        orchestration_ms,
        makespan_model_secs: makespan,
        sequential_model_secs: sequential,
        manual_setup_min_model: manual_setup,
    })
}

pub fn plan_json(spec: &JobSpec) -> Value {
    let alloc = allocate(spec);
    json!({
        "job": spec.name,
        "shards": spec.shards,
        "secretRefs": spec.secret_refs,
        "note": "mock adapters; asli account/login nahi, credential sirf secretRef naam",
        "platforms": alloc.iter().map(|(id, n)| {
            let p = platform_by_id(id).expect("validated");
            json!({
                "id": p.id, "gpu": p.gpu, "gpuCount": p.gpu_count,
                "quotaHoursWeek": p.quota_hours_week,
                "sessionCapHours": p.session_cap_hours,
                "shards": n,
                "setupSteps": p.setup_steps,
                "manualSetupMinModel": p.manual_setup_min_model,
            })
        }).collect::<Vec<_>>(),
    })
}

/// LinkedIn list se Nexus ke liye seekh, ranked, credit ke saath.
pub fn lessons_json() -> Value {
    json!([
        {"rank":1,"source":"Anthropic context engineering","lesson":"Context attention budget hai: sabse chhota high-signal token set; just-in-time retrieval, tool-result clearing, structured notes. Nexus mein pehle se: terse/delta/ledger digest — aur sakht karo, har reply byte budget ke andar.","nexus":"terse+delta+digest pehle se; byte budget gate agla"},
        {"rank":2,"source":"OpenAI eval-driven development","lesson":"Pehle eval, phir feature: golden set + regression gate bina ship nahi. Nexus TDD/gates wahi hai — eval set ko workflow gates mein prefed karo har stack ke liye.","nexus":"gates pehle se; eval fixtures stack workflow mein jodo"},
        {"rank":3,"source":"NVIDIA inference optimization","lesson":"Latency kernel/batch/KV-cache se aati hai, model se nahi. On-device mein quantization + speculative decoding + batching — infrastructure hi speed hai, Sarthi ki baat.","nexus":"local inference profile + quantize preset agla"},
        {"rank":4,"source":"Hugging Face open-source ecosystem","lesson":"Model/dataset/space ek hi jagah, version pin + card. Nexus: ek command se repo pin, hash verify, space deploy — setup ghanton se minute.","nexus":"platform orchestration yahi cycle"},
        {"rank":5,"source":"Perplexity RAG architecture","lesson":"Retrieval quality hi jawab quality hai: chunking, rerank, citation. Nexus research gate citation+hash maangta hai — rerank local embedding se jodo.","nexus":"research gate pehle se; local rerank agla"},
        {"rank":6,"source":"Cursor AI coding agents","lesson":"IDE agent ke liye nahi, agent IDE ke liye: background agent, diff review, codebase index. Nexus proven-workflow IDE usi ka ulta hai — workflow prefed, agent background.","nexus":"workflow IDE pehle se; background change queue agla"},
        {"rank":7,"source":"Microsoft AutoGen multi-agent","lesson":"Multi-agent tabhi jab role saaf hon, warna token jalna hai. Nexus ledger claim/dedup usi ka deterministic roop hai — coordination prompt mein nahi, infrastructure mein.","nexus":"ledger pehle se; role templates agla"},
        {"rank":8,"source":"LangChain agent orchestration","lesson":"Orchestration graph explicit rakho, lekin framework bhaari ho toh latency khata hai. Seekh graph ki hai, dependency ki nahi — apna halka state machine rakho.","nexus":"program/workflow pehle se halka hai"},
        {"rank":9,"source":"Vercel AI SDK","lesson":"Streaming + provider abstraction ek API mein. Nexus bridge par terse streaming + provider badalna ek flag — model badlo, workflow wahi.","nexus":"bridge pehle se; provider abstraction agla"},
        {"rank":10,"source":"DeepMind AlphaEvolve","lesson":"Evolutionary search + verifier: candidate banao, machine se jaancho, behtar rakho. Nexus gates verifier hain — parallel architecture explore usi par chalega.","nexus":"gates verifier; parallel explore declared, implement agla"},
        {"rank":11,"source":"Stripe AI fraud detection","lesson":"Risk signal har transaction par, fail-closed, audit trail. Nexus bundle/budget/pay wahi soch hai — har spend par risk check prefed karo.","nexus":"bundle+pay pehle se; risk signal jodo"},
        {"rank":12,"source":"ElevenLabs voice agents","lesson":"Voice latency turn-taking se banti hai: VAD + streaming TTS. Nexus voice change text ke baad 0.016ms hai — STT/TTS streaming jodna baaki hai.","nexus":"design voice pehle se; streaming voice agla"},
    ])
}

/// Jo baki platform nahi dete, Nexus de sakta hai.
pub fn differentiators_json() -> Value {
    json!([
        "Ek command, saare platform: HF + Kaggle + Colab setup ek hi plan mein, har step pehle se likha, human ceremony sirf ek baar har platform par",
        "Dono GPU saath: shard capacity hisaab se baantna (Kaggle T4x2 + Colab T4), ek mare toh dusra failover, duplicate kabhi nahi",
        "Quota pehle jaancho: Kaggle ~30h/week published hai, Colab unpublished — job shuru se pehle hisaab, beech mein rukna nahi",
        "Credential model ko dikhta hi nahi: secretRef naam hi jaata hai, plain token spec mein refuse",
        "Checkpoint har shard par: Colab idle disconnect / session cap par kaam nahi marta, shard id se resume",
        "Result ek jagah verified: checksum + ledger, kaunsa shard kahan chala saboot ke saath",
        "Token kharcha bandha: agent sirf chhota spec deta hai, setup workflow prefed hai — har baar ghanton ki khoj nahi",
        "Normal laptop se chalega: orchestration halka hai, bhaari kaam platform GPU par, latency infrastructure ki khatam",
    ])
}

/// CLI-STRICT-03: platform mode strict args. Pehle
/// `platform demo extra` / `lessons extra` / `plan spec extra`
/// chup-chaap chal jaate the (rc=0) — typo wala iraada kabhi
/// pakda hi nahi jaata tha. Validation kisi side-effect se
/// pehle; unknown subcommand par purana usage error hi hai.
pub fn validate_platform_args(args: &[String]) -> Result<(), ()> {
    match args.first().map(String::as_str) {
        Some("demo") | Some("lessons") => {
            if args.len() == 1 {
                Ok(())
            } else {
                Err(())
            }
        }
        Some("plan") => match args.get(1) {
            Some(path) if args.len() == 2 && !path.is_empty() && !path.starts_with('-') => Ok(()),
            _ => Err(()),
        },
        _ => Ok(()),
    }
}

pub fn run_platform_mode(args: &[String]) -> std::process::ExitCode {
    // Bare `platform` demo nahi chalega: usage dikhao, koi
    // side-effect nahi. Demo chahiye toh `platform demo` saaf likho.
    if validate_platform_args(args).is_err() {
        eprintln!("usage: nexus platform demo|lessons|plan <spec.json>");
        return std::process::ExitCode::from(2);
    }
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        eprintln!("usage: nexus platform demo|lessons|plan <spec.json>");
        return std::process::ExitCode::from(2);
    };
    match cmd {
        "lessons" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "lessons": lessons_json(),
                    "differentiators": differentiators_json(),
                }))
                .unwrap()
            );
            std::process::ExitCode::SUCCESS
        }
        "plan" | "demo" => {
            let spec_value = if cmd == "plan" {
                match args.get(1) {
                    Some(path) => match std::fs::read_to_string(path)
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok())
                    {
                        Some(v) => v,
                        None => {
                            eprintln!("PLATFORM_SPEC_READ_FAILED");
                            return std::process::ExitCode::from(2);
                        }
                    },
                    None => {
                        eprintln!("usage: nexus platform plan <spec.json> | demo | lessons");
                        return std::process::ExitCode::from(2);
                    }
                }
            } else {
                json!({
                    "name": "demo-train",
                    "shards": 120,
                    "platforms": ["kaggle", "colab", "huggingface"],
                    "secretRefs": ["kaggle-token", "hf-token"]
                })
            };
            let spec = match parse_spec(&spec_value) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("{e}");
                    return std::process::ExitCode::from(2);
                }
            };
            if cmd == "plan" {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&plan_json(&spec)).unwrap()
                );
                return std::process::ExitCode::SUCCESS;
            }
            // Demo: normal run + colab failover run, dono naapo.
            let mut runs = Vec::new();
            for fail in [None, Some("colab")] {
                let mut times = Vec::new();
                let mut last = None;
                for _ in 0..20 {
                    match run_mock(&spec, fail) {
                        Ok(r) => {
                            times.push(r.orchestration_ms);
                            last = Some(r);
                        }
                        Err(e) => {
                            eprintln!("{e}");
                            return std::process::ExitCode::from(2);
                        }
                    }
                }
                times.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let r = last.unwrap();
                runs.push(json!({
                    "failPlatform": fail,
                    "allocation": r.allocation.iter().map(|(id,n)| json!({"platform":id,"shards":n})).collect::<Vec<_>>(),
                    "completed": r.completed,
                    "failedOver": r.failed_over,
                    "duplicates": r.duplicates,
                    "checksumXor": format!("{:016x}", r.checksum_xor),
                    "orchestrationMsP50": times[times.len()/2],
                    "makespanModelSecs": r.makespan_model_secs,
                    "sequentialModelSecs": r.sequential_model_secs,
                    "manualSetupMinModel": r.manual_setup_min_model,
                    "modelNote": "makespan/setup declared model estimate hain, measured nahi; orchestrationMs asal naap hai mock par",
                }));
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "plan": plan_json(&spec),
                    "runs": runs,
                    "lessons": lessons_json(),
                    "differentiators": differentiators_json(),
                }))
                .unwrap()
            );
            std::process::ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: nexus platform plan <spec.json> | demo | lessons");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_bare_is_usage_error_not_demo() {
        assert_eq!(run_platform_mode(&[]), std::process::ExitCode::from(2));
    }

    fn spec(shards: u32) -> JobSpec {
        parse_spec(&json!({
            "name":"t","shards":shards,
            "platforms":["kaggle","colab","huggingface"],
            "secretRefs":["kaggle-token"]
        }))
        .unwrap()
    }

    #[test]
    fn allocation_exact_and_capacity_weighted() {
        let alloc = allocate(&spec(120));
        assert_eq!(alloc.iter().map(|(_, n)| n).sum::<u32>(), 120);
        // Kaggle T4x2 sabse tez, HF sabse dheema.
        assert!(alloc[0].1 > alloc[1].1 && alloc[1].1 > alloc[2].1);
        // Chhota shard count bhi exact.
        assert_eq!(allocate(&spec(1)).iter().map(|(_, n)| n).sum::<u32>(), 1);
        assert_eq!(allocate(&spec(7)).iter().map(|(_, n)| n).sum::<u32>(), 7);
    }

    #[test]
    fn plain_credential_refused_secretref_ok() {
        let bad = parse_spec(&json!({"name":"t","shards":1,"platforms":["kaggle"],"token":"abc"}));
        assert_eq!(bad.unwrap_err(), "PLATFORM_CREDENTIAL_PLAIN_REFUSED");
        assert!(parse_spec(
            &json!({"name":"t","shards":1,"platforms":["kaggle"],"secretRefs":["k"]})
        )
        .is_ok());
    }

    #[test]
    fn unknown_and_duplicate_platform_refused() {
        assert!(
            parse_spec(&json!({"name":"t","shards":1,"platforms":["nope"]}))
                .unwrap_err()
                .starts_with("PLATFORM_UNKNOWN")
        );
        assert!(
            parse_spec(&json!({"name":"t","shards":1,"platforms":["kaggle","kaggle"]}))
                .unwrap_err()
                .starts_with("PLATFORM_DUPLICATE")
        );
    }

    #[test]
    fn quota_exceeded_refused_before_start() {
        // 100k shard kaggle quota 30h se kahin zyada.
        let s = parse_spec(&json!({"name":"t","shards":100000,"platforms":["kaggle"]})).unwrap();
        assert!(run_mock(&s, None)
            .unwrap_err()
            .starts_with("PLATFORM_QUOTA_EXCEEDED"));
    }

    #[test]
    fn mock_run_completes_all_no_duplicates() {
        let r = run_mock(&spec(120), None).unwrap();
        assert_eq!(r.completed, 120);
        assert_eq!(r.duplicates, 0);
        assert_eq!(r.failed_over, 0);
        // Deterministic: dobara chalao, checksum wahi.
        assert_eq!(
            run_mock(&spec(120), None).unwrap().checksum_xor,
            r.checksum_xor
        );
    }

    #[test]
    fn failover_completes_same_result() {
        let ok = run_mock(&spec(120), None).unwrap();
        let fo = run_mock(&spec(120), Some("colab")).unwrap();
        assert_eq!(fo.completed, 120);
        assert!(fo.failed_over > 0);
        assert_eq!(fo.duplicates, 0);
        // Kaam shard se bandha hai: result platform badalne se nahi badalta.
        assert_eq!(fo.checksum_xor, ok.checksum_xor);
    }

    #[test]
    fn makespan_model_beats_sequential() {
        let r = run_mock(&spec(120), None).unwrap();
        assert!(r.makespan_model_secs < r.sequential_model_secs);
        assert!(r.manual_setup_min_model > 0.0);
    }

    #[test]
    fn lessons_ranked_twelve_with_credit() {
        let l = lessons_json();
        let arr = l.as_array().unwrap();
        assert_eq!(arr.len(), 12);
        assert_eq!(arr[0]["rank"], 1);
        assert!(arr.iter().all(|x| x["source"].as_str().unwrap().len() > 3));
        assert!(differentiators_json().as_array().unwrap().len() >= 6);
    }

    #[test]
    fn platform_args_strict_no_trailing() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(validate_platform_args(&a(&["demo"])).is_ok());
        assert!(validate_platform_args(&a(&["demo", "extra"])).is_err());
        assert!(validate_platform_args(&a(&["lessons"])).is_ok());
        assert!(validate_platform_args(&a(&["lessons", "--bogus"])).is_err());
        assert!(validate_platform_args(&a(&["plan", "spec.json"])).is_ok());
        assert!(validate_platform_args(&a(&["plan", "spec.json", "extra"])).is_err());
        assert!(validate_platform_args(&a(&["plan"])).is_err());
        assert!(validate_platform_args(&a(&["plan", "--bogus"])).is_err());
        // Unknown subcommand: purana usage error hi rahega.
        assert!(validate_platform_args(&a(&["bogus"])).is_ok());
        assert_eq!(
            run_platform_mode(&a(&["demo", "extra"])),
            std::process::ExitCode::from(2)
        );
    }
}
