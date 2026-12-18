use serde::Serialize;
use serde_json::{json, Value};
use std::hint::black_box;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

const WARMUP_ITERS: usize = 1_000;
const SAMPLES: usize = 10_000;
const IPC_FRAME_BYTES: usize = 64;
const IPC_TIMEOUT_SECS: u64 = 5;

const REPRESENTATIVE_CMD_JSON: &str =
    r#"{"id":"req-1","op":"click","target":"e1","timeoutMs":5000}"#;
const EXPECTED_STUB_RESULT: u64 = 5007;

#[derive(Serialize)]
struct PercentilesUs {
    n: usize,
    p50: f64,
    p95: f64,
    p99: f64,
    p999: f64,
}

#[derive(Serialize)]
struct CostReport {
    synthetic: bool,
    unit: &'static str,
    method: &'static str,
    warmup: usize,
    json_parse_dispatch_stub: PercentilesUs,
    json_serialize_safe_response: PercentilesUs,
    af_unix_socketpair_echo_rtt: PercentilesUs,
}

#[inline(never)]
fn dispatch_stub(cmd: &Value) -> Result<u64, &'static str> {
    let obj = cmd.as_object().ok_or("expected JSON object")?;
    let id = obj.get("id").and_then(Value::as_str).ok_or("missing id")?;
    let op = obj.get("op").and_then(Value::as_str).ok_or("missing op")?;
    match op {
        "ping" => Ok(1),
        "navigate" => {
            let url = obj
                .get("url")
                .and_then(Value::as_str)
                .ok_or("missing url")?;
            Ok((id.len() + url.len()) as u64)
        }
        "discover" => Ok(id.len() as u64 + 2),
        "click" => {
            let target = obj
                .get("target")
                .and_then(Value::as_str)
                .ok_or("missing target")?;
            let timeout_ms = obj
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .unwrap_or(5000);
            Ok(timeout_ms + target.len() as u64 + id.len() as u64)
        }
        "fill" => {
            let target = obj
                .get("target")
                .and_then(Value::as_str)
                .ok_or("missing target")?;
            let value = obj
                .get("value")
                .and_then(Value::as_str)
                .ok_or("missing value")?;
            Ok((id.len() + target.len() + value.len()) as u64)
        }
        "extract" => {
            let target = obj
                .get("target")
                .and_then(Value::as_str)
                .ok_or("missing target")?;
            Ok((id.len() + target.len()) as u64)
        }
        _ => Err("unsupported op"),
    }
}

fn nearest_rank(sorted_ns: &[u64], num: usize, den: usize) -> f64 {
    let n = sorted_ns.len();
    assert!(n > 0, "cannot compute percentile of empty slice");
    let rank_1based = (n * num + den - 1) / den;
    let idx = rank_1based.saturating_sub(1).min(n - 1);
    (sorted_ns[idx] as f64) / 1_000.0
}

fn summarize_us(mut samples_ns: Vec<u64>) -> PercentilesUs {
    assert_eq!(samples_ns.len(), SAMPLES, "unexpected sample count");
    samples_ns.sort_unstable();
    PercentilesUs {
        n: samples_ns.len(),
        p50: nearest_rank(&samples_ns, 50, 100),
        p95: nearest_rank(&samples_ns, 95, 100),
        p99: nearest_rank(&samples_ns, 99, 100),
        p999: nearest_rank(&samples_ns, 999, 1000),
    }
}

fn bench_json_parse_dispatch() -> PercentilesUs {
    let total_iters = WARMUP_ITERS + SAMPLES;
    let mut samples_ns = Vec::with_capacity(SAMPLES);

    for i in 0..total_iters {
        let t0 = Instant::now();
        let parsed: Value =
            serde_json::from_str(black_box(REPRESENTATIVE_CMD_JSON)).expect("parse command");
        let stub_out = dispatch_stub(black_box(&parsed)).expect("dispatch command");
        black_box(stub_out);
        let dt = t0.elapsed();

        assert_eq!(stub_out, EXPECTED_STUB_RESULT, "stub dispatch mismatch");
        if i >= WARMUP_ITERS {
            samples_ns.push(dt.as_nanos().min(u64::MAX as u128) as u64);
        }
    }

    summarize_us(samples_ns)
}

fn bench_json_serialize_safe_response() -> PercentilesUs {
    let resp = json!({
        "ok": true,
        "id": "req-1",
        "op": "click",
        "modelCalls": 0,
        "result": {
            "clicked": true,
            "stillConnected": true
        }
    });
    let expected = serde_json::to_string(&resp).expect("baseline serialize");
    let total_iters = WARMUP_ITERS + SAMPLES;
    let mut samples_ns = Vec::with_capacity(SAMPLES);

    for i in 0..total_iters {
        let t0 = Instant::now();
        let serialized = serde_json::to_string(black_box(&resp)).expect("serialize response");
        black_box(&serialized);
        let dt = t0.elapsed();

        assert_eq!(serialized, expected, "serialized response mismatch");
        if i >= WARMUP_ITERS {
            samples_ns.push(dt.as_nanos().min(u64::MAX as u128) as u64);
        }
    }

    summarize_us(samples_ns)
}

fn bench_af_unix_socketpair_echo_rtt() -> PercentilesUs {
    let (mut client, mut server) =
        UnixStream::pair().expect("create independent private AF_UNIX socketpair");
    let timeout = Duration::from_secs(IPC_TIMEOUT_SECS);
    client
        .set_read_timeout(Some(timeout))
        .expect("set client read timeout");
    client
        .set_write_timeout(Some(timeout))
        .expect("set client write timeout");
    server
        .set_read_timeout(Some(timeout))
        .expect("set server read timeout");
    server
        .set_write_timeout(Some(timeout))
        .expect("set server write timeout");

    let total_iters = WARMUP_ITERS + SAMPLES;
    let server_handle = thread::spawn(move || -> Result<(), String> {
        let mut buf = [0u8; IPC_FRAME_BYTES];
        for _ in 0..total_iters {
            server
                .read_exact(&mut buf)
                .map_err(|e| format!("server read_exact failed: {e}"))?;
            server
                .write_all(&buf)
                .map_err(|e| format!("server write_all failed: {e}"))?;
        }
        Ok(())
    });

    let mut samples_ns = Vec::with_capacity(SAMPLES);
    let mut req = [0xA5u8; IPC_FRAME_BYTES];
    let mut resp = [0u8; IPC_FRAME_BYTES];

    for i in 0..total_iters {
        req[..8].copy_from_slice(&(i as u64).to_le_bytes());
        let t0 = Instant::now();
        client
            .write_all(black_box(&req))
            .expect("client write_all failed");
        client
            .read_exact(&mut resp)
            .expect("client read_exact failed");
        let dt = t0.elapsed();

        assert_eq!(black_box(&resp), &req, "AF_UNIX echo payload mismatch");
        if i >= WARMUP_ITERS {
            samples_ns.push(dt.as_nanos().min(u64::MAX as u128) as u64);
        }
    }

    let _ = client.shutdown(Shutdown::Both);
    drop(client);
    server_handle
        .join()
        .expect("echo server thread panicked")
        .expect("echo server thread failed");

    summarize_us(samples_ns)
}

fn main() {
    let report = CostReport {
        synthetic: true,
        unit: "us",
        method: "nearest-rank",
        warmup: WARMUP_ITERS,
        json_parse_dispatch_stub: bench_json_parse_dispatch(),
        json_serialize_safe_response: bench_json_serialize_safe_response(),
        af_unix_socketpair_echo_rtt: bench_af_unix_socketpair_echo_rtt(),
    };

    let output = serde_json::to_string(&report).expect("serialize cost report");
    println!("{output}");
}
