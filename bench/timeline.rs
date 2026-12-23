// Test builds only. No method arguments, URLs, page text or raw traces are retained.
use super::*;
use std::cell::RefCell;
use std::time::Duration;
thread_local! {static LOG: RefCell<Option<Vec<Value>>> = const {RefCell::new(None)};}
fn us() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) },
        0
    );
    (t.tv_sec * 1000000 + t.tv_nsec / 1000) as u64
}
fn record(f: impl FnOnce() -> Value) {
    LOG.with(|l| {
        if let Some(v) = l.borrow_mut().as_mut() {
            assert!(v.len() < 500000);
            v.push(f())
        }
    });
}
pub fn dispatch() {
    record(|| json!(["send", us(), 0]));
}
pub struct Span(&'static str, u64);
impl Drop for Span {
    fn drop(&mut self) {
        let end = us();
        record(|| json!([self.0, self.1, end - self.1]));
    }
}
pub fn span(label: &'static str) -> Span {
    Span(label, us())
}
pub fn command(method: &str, params: &Value) -> Span {
    span(match method {
        "Input.dispatchMouseEvent" => match params["type"].as_str() {
            Some("mouseMoved") => "move",
            Some("mousePressed") => "press",
            _ => "release",
        },
        "Input.insertText" => "insert",
        "Runtime.callFunctionOn" => match params["functionDeclaration"].as_str() {
            Some(s) if s == crate::browse::PREPARE || s == JS_PREPARE_FILL => "prepareFill",
            Some(s) if s == JS_PREPARE_CLICK => "prepareClick",
            Some(s) if s == JS_CONFIRM_FILL => "confirmFill",
            Some(s) if s == JS_WAIT_TEXT => "waitText",
            _ => "jsCall",
        },
        "Runtime.getProperties" => "properties",
        "Runtime.releaseObject" => "free",
        _ => "otherCdp",
    })
}
pub fn events(rows: &Value) {
    for row in rows.as_array().unwrap() {
        let name = row["name"].as_str().unwrap_or("");
        if name == "thread_name" && row["args"]["name"] == "CrRendererMain" {
            record(|| json!(["renderer", row["tid"], row["pid"]]));
            continue;
        }
        let name = match name {
            "ThreadControllerImpl::RunTask" | "ThreadPool_RunTask" => "RunTask",
            "ThreadControllerImpl::DoWork" => "DoWork",
            "ThreadController active" => "ControllerActive",
            other => other,
        };
        if matches!(
            name,
            "EventDispatch"
                | "Layout"
                | "UpdateLayoutTree"
                | "RunTask"
                | "DoWork"
                | "ControllerActive"
                | "FunctionCall"
                | "Paint"
                | "BeginFrame"
                | "FireAnimationFrame"
                | "TimerFire"
                | "RunMicrotasks"
                | "EvaluateScript"
                | "nxReady"
                | "nxSubmit"
                | "nxMutation"
                | "nxInput"
                | "nxRaf"
                | "nxClick"
                | "nxMove"
                | "nxDown"
                | "nxUp"
                | "nxReceipt"
                | "nxScroll"
                | "nxScrolled"
        ) {
            record(|| {
                json!([
                    name,
                    row["ts"],
                    row["dur"].as_u64().unwrap_or(0),
                    row["tid"],
                    row["pid"]
                ])
            });
        }
    }
}
fn trace(e: &mut Engine, start: bool, cats: &str) {
    let chrome = e.chrome.as_mut().unwrap();
    if start {
        chrome
            .browser_call(
                "Tracing.start",
                json!({"categories":cats,"transferMode":"ReportEvents"}),
                5000,
            )
            .unwrap();
    } else {
        chrome.browser_call("Tracing.end", json!({}), 5000).unwrap();
        chrome.wait_event("Tracing.tracingComplete", 15000).unwrap();
    }
}
fn run(e: &mut Engine, v: &Value) -> Value {
    let r = e.execute(v);
    assert_eq!(r["ok"], true);
    let _span = span("serialize");
    std::hint::black_box(serde_json::to_vec(&r).unwrap());
    r
}
#[test]
#[ignore]
fn profile() {
    let server = crate::worker::local_fixture();
    let mut e = Engine::new();
    e.eager = std::env::var_os("NEXUS_TEST_TIMER_CONTROL").is_some();
    e.sandbox().unwrap();
    let commands = [
        json!({"op":"fill","target":"#query-input","value":"sample","browse":true}),
        json!({"op":"click","target":"#submit-btn"}),
        json!({"op":"wait","event":"text","target":"#result-status","text":"ready"}),
        json!({"op":"extract","target":"#result-value"}),
    ];
    for delay in [0, 20] {
        run(
            &mut e,
            &json!({"op":"navigate","url":format!("{}?delay={}",server.base_url(),delay)}),
        );
        e.call_in_world(r#"function(){
     for(const [ev,key] of Object.entries({input:'nxInput',mousemove:'nxMove',mousedown:'nxDown',mouseup:'nxUp',submit:'nxSubmit',click:'nxClick'}))document.addEventListener(ev,()=>performance.mark(key),true);
     const s=document.querySelector('#result-status');
     new MutationObserver(()=>performance.mark(s.textContent==='ready'?'nxReady':'nxMutation')).observe(s,{childList:true});
     function frame(){performance.mark('nxRaf');requestAnimationFrame(frame)} requestAnimationFrame(frame);
    }"#,vec![],true,false,None,3000).unwrap();
        for cmd in commands.iter().take(3) {
            run(&mut e, cmd);
        }
        e.call_in_world(r#"function(){
      const h=globalThis.__nxPage, orig=h.scrollIntoView;
      h.scrollIntoView=async function(el){performance.mark('nxScroll');await orig.call(this,el);performance.mark('nxScrolled')};
    }"#,vec![],true,false,None,3000).unwrap();
        LOG.with(|l| l.replace(Some(Vec::new())));
        trace(&mut e,true,"devtools.timeline,blink.user_timing,toplevel,disabled-by-default-devtools.timeline.frame");
        for _ in 0..100 {
            let _whole = span("workflow");
            for (i, cmd) in commands.iter().enumerate() {
                let _part = span(["fill", "click", "wait", "extract"][i]);
                let res = run(&mut e, cmd);
                if i == 3 {
                    assert_eq!(res["result"]["text"], "RESULT:sample");
                }
            }
        }
        trace(&mut e, false, "");
        let rows = LOG.with(|l| l.replace(None).unwrap());
        println!("PROFILE{} {}", delay, serde_json::to_string(&rows).unwrap());
    }
}

#[test]
#[ignore]
fn scheduler() {
    use crate::program::{mono_ns, until};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let mut e = Engine::new();
    e.sandbox().unwrap();
    let js = "function(){performance.mark('nxReceipt');return true}";
    e.call_in_world(js, vec![], true, false, None, 3000)
        .unwrap();
    let cpu = unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        let size = std::mem::size_of_val(&set);
        assert_eq!(libc::sched_getaffinity(0, size, &mut set), 0);
        let cpu = (0..libc::CPU_SETSIZE as usize)
            .find(|i| libc::CPU_ISSET(*i, &set))
            .unwrap();
        libc::CPU_ZERO(&mut set);
        libc::CPU_SET(cpu, &mut set);
        assert_eq!(libc::sched_setaffinity(0, size, &set), 0);
        cpu
    };
    fn cpu_us() -> u64 {
        let mut t = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        assert_eq!(
            unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) },
            0
        );
        (t.tv_sec * 1000000 + t.tv_nsec / 1000) as u64
    }
    fn sensors(cpu: usize) -> Value {
        let read = |p: &str| {
            std::fs::read_to_string(p)
                .ok()
                .and_then(|s| s.trim().parse::<i64>().ok())
        };
        let idle: Vec<_> = (0..4)
            .map(|n| {
                read(&format!(
                    "/sys/devices/system/cpu/cpu{cpu}/cpuidle/state{n}/time"
                ))
            })
            .collect();
        json!({"idleUs":idle,"tempMilliC":read("/sys/class/thermal/thermal_zone0/temp"),"batteryUw":read("/sys/class/power_supply/BAT0/power_now")})
    }
    let original = unsafe { libc::prctl(libc::PR_GET_TIMERSLACK) };
    assert!(original > 0);
    let scoped = std::env::var_os("NEXUS_TEST_SCOPED").is_some();
    let split = std::env::var_os("NEXUS_TEST_SPLIT").is_some();
    let mut resolution = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(
        unsafe { libc::clock_getres(libc::CLOCK_MONOTONIC, &mut resolution) },
        0
    );
    for (slack, spin) in [(original, 0u64), (1, 0), (1, 250000)] {
        if split && slack != 1 {
            continue;
        }
        if scoped && spin != 0 {
            continue;
        }
        let persistent = if scoped { original } else { slack };
        assert_eq!(
            unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, persistent as libc::c_ulong) },
            0
        );
        for loaded in [false, true] {
            let stop = Arc::new(AtomicBool::new(false));
            let flag = stop.clone();
            let burner = loaded.then(|| {
                std::thread::spawn(move || {
                    let end = Instant::now() + Duration::from_secs(30);
                    while !flag.load(Ordering::Relaxed) && Instant::now() < end {
                        std::hint::spin_loop()
                    }
                })
            });
            LOG.with(|l| l.replace(Some(Vec::new())));
            trace(&mut e, true, "blink.user_timing");
            let before = sensors(cpu);
            let cpu_start = cpu_us();
            let base = mono_ns();
            let mut samples = Vec::with_capacity(1000);
            for i in 1..=1000 {
                let deadline = base + i * 6_000_000;
                if split {
                    assert!(crate::program::scheduled(deadline - 1_500_000, &stop, true));
                }
                if scoped {
                    assert!(crate::program::scheduled(deadline, &stop, slack == 1));
                } else {
                    assert!(until(deadline - spin, &stop));
                }
                while mono_ns() < deadline {
                    std::hint::spin_loop();
                }
                let wake = us();
                e.call_in_world(js, vec![], true, false, None, 3000)
                    .unwrap();
                samples.push((deadline / 1000, wake, us()));
            }
            let used = cpu_us() - cpu_start;
            let after = sensors(cpu);
            stop.store(true, Ordering::Relaxed);
            if let Some(b) = burner {
                b.join().unwrap();
            }
            trace(&mut e, false, "");
            let rows = LOG.with(|l| l.take().unwrap());
            let marks = |key: &str| {
                rows.iter()
                    .filter(|v| v[0] == key)
                    .map(|v| v[1].as_u64().unwrap())
                    .collect::<Vec<_>>()
            };
            let mut receipt = marks("nxReceipt");
            receipt.sort_unstable();
            let dispatch = marks("send");
            assert_eq!((dispatch.len(), receipt.len()), (1000, 1000));
            let mut result = json!({"cpu":cpu,"loaded":loaded,"periodUs":6000,"split":split,"scoped":scoped,"resolutionNs":resolution.tv_nsec,"slackNs":slack,"spinNs":spin,"threadCpuUs":used,"before":before,"after":after});
            for (key, mut list) in ["wake", "dispatch", "executionMark", "completion"]
                .into_iter()
                .map(|k| (k, Vec::new()))
            {
                for (i, &(d, w, c)) in samples.iter().enumerate() {
                    assert!(w <= dispatch[i] && dispatch[i] <= receipt[i] && receipt[i] <= c);
                    list.push(
                        match key {
                            "wake" => w,
                            "dispatch" => dispatch[i],
                            "executionMark" => receipt[i],
                            _ => c,
                        } - d,
                    );
                }
                list.sort_unstable();
                result[key] = json!({"p50":list[499],"p95":list[949],"p99":list[989],"p999":list[998],"max":list[999],"late":list.iter().filter(|&&x|x>0).count(),"over1ms":list.iter().filter(|&&x|x>1000).count(),"overPeriod":list.iter().filter(|&&x|x>6000).count()});
            }
            println!("SCHED {}", result);
        }
    }
    assert_eq!(
        unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, original as libc::c_ulong) },
        0
    );
}
