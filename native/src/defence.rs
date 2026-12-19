//! DEFENCE-01 native: read-only machine health audit (layer 0).
//!
//! Defence scope: sirf raksha, marammat, majbooti — hamla
//! kabhi nahi. Ye module uski pehli parat hai: pehle dekho, saboot do,
//! kuch badlo mat. Repair/hardening baad ki paratein hain aur har fix
//! se pehle user ki haan + rollback lagega; firmware/BIOS sabse aakhir
//! mein, sabse sakht gates ke saath — yahan sirf UEFI hai-ya-nahi ki
//! read-only jaanch hai, firmware kabhi chhua nahi jaata.
//!
//! Zero writes, zero network — code se enforce: ye module sirf read
//! APIs use karta hai (File::open/read, metadata, statvfs) aur ek hi
//! subprocess chalata hai, fixed argv wala `systemctl --failed`
//! (read-only query, shell kabhi nahi). Ek test is file ke source ko
//! scan karke write/network APIs ki ghair-maujoodgi sabit karta hai.
//! Audit sirf report karta hai; permission bina kuch nahi badalta.

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Har finding ki gambhirta. `Ok`/`Info` = sab theek ya sirf jaankari,
/// `Warn` = dhyaan do, `Critical` = turant dhyaan do. Audit khud kuch
/// theek nahi karta — theek karna permission-gated agli parat hai.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Ok,
    Info,
    Warn,
    Critical,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub check: String,
    pub severity: Severity,
    pub summary: String,
    /// Saboot: naapi hui asal values, taaki finding bina bharose ke
    /// dobara jaanchi ja sake.
    pub evidence: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditReport {
    /// Defence parat 0 = read-only audit. Repair (1), hardening (2),
    /// firmware (3) abhi bane nahi — report mein saaf likha hai.
    pub layer: u8,
    pub read_only: bool,
    pub writes_made: u64,
    pub network_calls: u64,
    pub audit_ms: f64,
    pub findings: Vec<Finding>,
    pub summary: Value,
    pub layers: Vec<&'static str>,
}

/// Jaanch ke saare raaste ek jagah — live machine par asal raaste,
/// tests mein fixture raaste. Isi se audit bina asli machine chhue
/// poori tarah test hota hai.
pub struct AuditPaths {
    pub proc_dir: PathBuf,
    pub sys_efi_dir: PathBuf,
    pub home_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub root_mount: PathBuf,
    pub path_dirs: Vec<PathBuf>,
    pub systemctl: Option<PathBuf>,
    pub cores: usize,
}

impl AuditPaths {
    pub fn live() -> Self {
        let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let systemctl = find_in_dirs(&path_dirs, "systemctl");
        AuditPaths {
            proc_dir: PathBuf::from("/proc"),
            sys_efi_dir: PathBuf::from("/sys/firmware/efi"),
            home_dir: std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/")),
            tmp_dir: PathBuf::from("/tmp"),
            root_mount: PathBuf::from("/"),
            path_dirs,
            systemctl,
            cores: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
        }
    }
}

const MAX_PROC_BYTES: u64 = 4 * 1024 * 1024;
const MAX_HOME_ENTRIES: usize = 512;
const MAX_RUNTIME_ENTRIES: usize = 256;
const MAX_EVIDENCE_ITEMS: usize = 20;
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_millis(2000);

fn find_in_dirs(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| is_executable(p))
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Bounded read-only file read. File na mile / padhi na jaaye to None —
/// audit rukta nahi, finding mein "unavailable" saboot ban jaata hai.
fn read_bounded(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_PROC_BYTES).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn mode_of(path: &Path) -> Option<u32> {
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o7777)
}

fn is_loopback_addr(addr_hex: &str) -> bool {
    // /proc/net mein IPv4 ulta byte order mein hai: 0100007F = 127.0.0.1.
    // 127.0.0.0/8 ka aakhri byte 7F hota hai. IPv6 ::1 ka roop fixed hai.
    if addr_hex.len() == 8 {
        addr_hex[6..8].eq_ignore_ascii_case("7F")
    } else {
        addr_hex.eq_ignore_ascii_case("00000000000000000000000001000000")
    }
}

fn parse_port_table(
    text: &str,
    listen_state: &str,
    ports: &mut BTreeSet<u16>,
    exposed: &mut BTreeSet<u16>,
) {
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 || fields[3] != listen_state {
            continue;
        }
        let Some((addr, port_hex)) = fields[1].rsplit_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        ports.insert(port);
        if !is_loopback_addr(addr) {
            exposed.insert(port);
        }
    }
}

pub fn parse_listening_ports(
    tcp: &str,
    tcp6: &str,
    udp: &str,
    udp6: &str,
) -> (BTreeSet<u16>, BTreeSet<u16>, BTreeSet<u16>) {
    let (mut tcp_ports, mut udp_ports, mut exposed) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    parse_port_table(tcp, "0A", &mut tcp_ports, &mut exposed);
    parse_port_table(tcp6, "0A", &mut tcp_ports, &mut exposed);
    parse_port_table(udp, "07", &mut udp_ports, &mut exposed);
    parse_port_table(udp6, "07", &mut udp_ports, &mut exposed);
    (tcp_ports, udp_ports, exposed)
}

pub fn parse_load1(loadavg: &str) -> Option<f64> {
    loadavg.split_whitespace().next()?.parse().ok()
}

pub fn disk_severity(used_pct: f64) -> Severity {
    if used_pct >= 97.0 {
        Severity::Critical
    } else if used_pct > 90.0 {
        Severity::Warn
    } else {
        Severity::Ok
    }
}

pub fn load_severity(load1: f64, cores: usize) -> Severity {
    let cores = cores.max(1) as f64;
    if load1 > cores * 4.0 {
        Severity::Critical
    } else if load1 > cores * 2.0 {
        Severity::Warn
    } else {
        Severity::Ok
    }
}

pub fn ssh_dir_severity(mode: u32) -> Severity {
    if mode & 0o002 != 0 {
        Severity::Critical
    } else if mode & 0o077 != 0 {
        Severity::Warn
    } else {
        Severity::Ok
    }
}

pub fn parse_failed_units(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|unit| unit.contains('.'))
        .map(str::to_string)
        .collect()
}

pub fn percentile(sorted_ms: &[f64], p: f64) -> f64 {
    if sorted_ms.is_empty() {
        return 0.0;
    }
    let rank = (p / 100.0 * sorted_ms.len() as f64).ceil() as usize;
    sorted_ms[rank.clamp(1, sorted_ms.len()) - 1]
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn capped(items: &[String]) -> Value {
    json!(items.iter().take(MAX_EVIDENCE_ITEMS).collect::<Vec<_>>())
}

fn finding(check: &str, severity: Severity, summary: String, evidence: Value) -> Finding {
    Finding {
        check: check.to_string(),
        severity,
        summary,
        evidence,
    }
}

fn check_kernel(paths: &AuditPaths) -> Finding {
    let os = read_bounded(&paths.proc_dir.join("sys/kernel/ostype"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let release = read_bounded(&paths.proc_dir.join("sys/kernel/osrelease"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    finding(
        "kernel",
        Severity::Info,
        format!(
            "{} {} {}",
            os.as_deref().unwrap_or("unknown-os"),
            release.as_deref().unwrap_or("unknown-release"),
            std::env::consts::ARCH
        ),
        json!({"os": os, "release": release, "arch": std::env::consts::ARCH}),
    )
}

fn check_ports(paths: &AuditPaths) -> Finding {
    let read =
        |name: &str| read_bounded(&paths.proc_dir.join("net").join(name)).unwrap_or_default();
    let (tcp, udp, exposed) =
        parse_listening_ports(&read("tcp"), &read("tcp6"), &read("udp"), &read("udp6"));
    let total = tcp.len() + udp.len();
    let severity = if total > 20 || exposed.len() > 20 {
        Severity::Warn
    } else {
        Severity::Ok
    };
    let tcp_list: Vec<String> = tcp.iter().map(u16::to_string).collect();
    let udp_list: Vec<String> = udp.iter().map(u16::to_string).collect();
    let exposed_list: Vec<String> = exposed.iter().map(u16::to_string).collect();
    finding(
        "listening_ports",
        severity,
        format!(
            "{} listening (tcp {}, udp {}), {} loopback se bahar",
            total,
            tcp.len(),
            udp.len(),
            exposed.len()
        ),
        json!({
            "tcpCount": tcp.len(), "udpCount": udp.len(),
            "exposedCount": exposed.len(),
            "tcpPorts": capped(&tcp_list), "udpPorts": capped(&udp_list),
            "exposedPorts": capped(&exposed_list),
            "source": "/proc/net/{tcp,tcp6,udp,udp6}"
        }),
    )
}

fn check_disk(paths: &AuditPaths) -> Finding {
    let c_path = std::ffi::CString::new(paths.root_mount.as_os_str().as_bytes()).ok();
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let ok = c_path
        .as_ref()
        .map(|p| unsafe { libc::statvfs(p.as_ptr(), &mut stat) } == 0)
        .unwrap_or(false);
    if !ok || stat.f_blocks == 0 {
        return finding(
            "disk_root",
            Severity::Info,
            "disk jaanch unavailable".into(),
            json!({"mount": paths.root_mount.to_string_lossy()}),
        );
    }
    let total = stat.f_blocks as f64 * stat.f_frsize as f64;
    let avail = stat.f_bavail as f64 * stat.f_frsize as f64;
    let used_pct = (total - avail) / total * 100.0;
    finding(
        "disk_root",
        disk_severity(used_pct),
        format!(
            "{:.1}% used, {:.1} GiB free",
            used_pct,
            avail / 1_073_741_824.0
        ),
        json!({
            "mount": paths.root_mount.to_string_lossy(),
            "usedPct": round3(used_pct),
            "totalGiB": round3(total / 1_073_741_824.0),
            "freeGiB": round3(avail / 1_073_741_824.0)
        }),
    )
}

fn check_load(paths: &AuditPaths) -> Finding {
    let load1 = read_bounded(&paths.proc_dir.join("loadavg")).and_then(|s| parse_load1(&s));
    match load1 {
        Some(load1) => finding(
            "load",
            load_severity(load1, paths.cores),
            format!("load1 {load1:.2} on {} cores", paths.cores),
            json!({"load1": load1, "cores": paths.cores}),
        ),
        None => finding(
            "load",
            Severity::Info,
            "load jaanch unavailable".into(),
            json!({"cores": paths.cores}),
        ),
    }
}

/// Ek directory ki top-level world-writable entries (bounded, sorted,
/// symlink follow nahi — lstat). `prefix` evidence naam ke liye.
fn world_writable_in(dir: &Path, prefix: &str, max: usize, out: &mut Vec<String>) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let scanned = names.len().min(max);
    for name in names.into_iter().take(max) {
        if let Ok(meta) = std::fs::symlink_metadata(dir.join(&name)) {
            if meta.permissions().mode() & 0o002 != 0 {
                out.push(format!("{prefix}{name}"));
            }
        }
    }
    scanned
}

fn check_world_writable(paths: &AuditPaths) -> Finding {
    let mut files = Vec::new();
    let mut scanned = world_writable_in(&paths.home_dir, "", MAX_HOME_ENTRIES, &mut files);
    // Nexus runtime state bhi jaancho — wahi asli runtime files hain.
    scanned += world_writable_in(
        &paths.home_dir.join(".nexus"),
        ".nexus/",
        MAX_RUNTIME_ENTRIES,
        &mut files,
    );
    let severity = if files.is_empty() {
        Severity::Ok
    } else {
        Severity::Warn
    };
    finding(
        "world_writable_files",
        severity,
        format!(
            "{} world-writable ({} entries jaanchi)",
            files.len(),
            scanned
        ),
        json!({"count": files.len(), "files": capped(&files), "scanned": scanned}),
    )
}

fn check_home_perms(paths: &AuditPaths) -> Finding {
    match mode_of(&paths.home_dir) {
        Some(mode) => {
            let severity = if mode & 0o002 != 0 {
                Severity::Critical
            } else if mode & 0o007 != 0 {
                Severity::Warn
            } else {
                Severity::Ok
            };
            finding(
                "home_dir_perms",
                severity,
                format!("home mode {:04o}", mode & 0o777),
                json!({"mode": format!("{:04o}", mode & 0o777)}),
            )
        }
        None => finding(
            "home_dir_perms",
            Severity::Info,
            "home jaanch unavailable".into(),
            json!({}),
        ),
    }
}

fn check_ssh(paths: &AuditPaths) -> (Finding, Finding) {
    let ssh = paths.home_dir.join(".ssh");
    let Some(mode) = mode_of(&ssh) else {
        let absent = |check: &str| {
            finding(
                check,
                Severity::Info,
                ".ssh maujood nahi".into(),
                json!({"present": false}),
            )
        };
        return (absent("ssh_dir_perms"), absent("ssh_private_keys"));
    };
    let dir_finding = finding(
        "ssh_dir_perms",
        ssh_dir_severity(mode),
        format!(".ssh mode {:04o} (sahi 0700)", mode & 0o777),
        json!({"present": true, "mode": format!("{:04o}", mode & 0o777)}),
    );
    // Private keys: id_* jo .pub nahi. Duniya padh sake to critical.
    let mut bad: Vec<String> = Vec::new();
    let mut worst = Severity::Ok;
    let mut keys = 0usize;
    if let Ok(entries) = std::fs::read_dir(&ssh) {
        let mut names: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("id_") && !n.ends_with(".pub"))
            .collect();
        names.sort();
        for name in names.into_iter().take(MAX_RUNTIME_ENTRIES) {
            keys += 1;
            if let Some(key_mode) = mode_of(&ssh.join(&name)) {
                if key_mode & 0o004 != 0 {
                    worst = Severity::Critical;
                    bad.push(format!("{name} {:04o}", key_mode & 0o777));
                } else if key_mode & 0o077 != 0 {
                    if worst == Severity::Ok {
                        worst = Severity::Warn;
                    }
                    bad.push(format!("{name} {:04o}", key_mode & 0o777));
                }
            }
        }
    }
    let key_finding = finding(
        "ssh_private_keys",
        worst,
        format!("{keys} private keys, {} khuli permission wali", bad.len()),
        json!({"keys": keys, "exposed": capped(&bad)}),
    );
    (dir_finding, key_finding)
}

fn check_firewall(paths: &AuditPaths) -> Finding {
    let found: Vec<&str> = ["ufw", "nft", "iptables"]
        .into_iter()
        .filter(|tool| find_in_dirs(&paths.path_dirs, tool).is_some())
        .collect();
    if found.is_empty() {
        finding(
            "firewall_tools",
            Severity::Warn,
            "koi firewall tool nahi mila (ufw/nft/iptables)".into(),
            json!({"tools": found}),
        )
    } else {
        // Rules padhna aam taur par root maangta hai — audit sirf tool
        // ki maujoodgi sabit karta hai, rules ka daava nahi karta.
        finding(
            "firewall_tools",
            Severity::Info,
            format!(
                "firewall tools maujood: {} (rules nahi padhe — root chahiye)",
                found.join(", ")
            ),
            json!({"tools": found, "rulesRead": false}),
        )
    }
}

fn check_uefi(paths: &AuditPaths) -> Finding {
    let present = paths.sys_efi_dir.is_dir();
    finding(
        "uefi_firmware",
        Severity::Info,
        format!(
            "UEFI {} (sirf read-only probe; firmware chhuna sabse aakhri parat, sakht gates)",
            if present {
                "maujood"
            } else {
                "nahi mila (VM/container mein aam)"
            }
        ),
        json!({"present": present, "probe": paths.sys_efi_dir.to_string_lossy()}),
    )
}

fn check_tmp(paths: &AuditPaths) -> Finding {
    match mode_of(&paths.tmp_dir) {
        Some(mode) => {
            let sticky = mode & 0o1000 != 0;
            let world_writable = mode & 0o002 != 0;
            let severity = if world_writable && !sticky {
                Severity::Warn
            } else {
                Severity::Ok
            };
            finding(
                "tmp_sticky",
                severity,
                format!(
                    "{} mode {:04o} (sticky {})",
                    paths.tmp_dir.to_string_lossy(),
                    mode,
                    if sticky { "hai" } else { "nahi" }
                ),
                json!({"mode": format!("{:04o}", mode), "sticky": sticky}),
            )
        }
        None => finding(
            "tmp_sticky",
            Severity::Info,
            "tmp jaanch unavailable".into(),
            json!({}),
        ),
    }
}

/// Ek hi subprocess, fixed argv, shell kabhi nahi, timeout ke saath:
/// `systemctl --failed` sirf padhta hai, kuch badalta nahi.
fn check_failed_units(paths: &AuditPaths) -> Finding {
    let unavailable = |why: &str, extra: Value| {
        let mut evidence = json!({"available": false, "reason": why});
        if let (Some(obj), Some(extra_obj)) = (evidence.as_object_mut(), extra.as_object()) {
            obj.extend(extra_obj.clone());
        }
        finding(
            "failed_units",
            Severity::Info,
            format!("failed units jaanch unavailable ({why})"),
            evidence,
        )
    };
    let Some(systemctl) = &paths.systemctl else {
        return unavailable("systemctl nahi mila", json!({}));
    };
    let child = Command::new(systemctl)
        .args(["--failed", "--no-legend", "--plain"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return unavailable(
                "systemctl chala nahi",
                json!({"error": e.kind().to_string()}),
            )
        }
    };
    let mut stdout_pipe = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe.take(256 * 1024).read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let deadline = Instant::now() + SYSTEMCTL_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let output = reader.join().unwrap_or_default();
    match status {
        None => unavailable("systemctl timeout", json!({"timeoutMs": 2000})),
        Some(status) if !status.success() => unavailable(
            "systemd jawab nahi de raha",
            json!({"exitCode": status.code()}),
        ),
        Some(_) => {
            let units = parse_failed_units(&output);
            let severity = if units.len() >= 10 {
                Severity::Critical
            } else if units.is_empty() {
                Severity::Ok
            } else {
                Severity::Warn
            };
            finding(
                "failed_units",
                severity,
                format!("{} failed units", units.len()),
                json!({"available": true, "count": units.len(), "units": capped(&units)}),
            )
        }
    }
}

pub fn audit(paths: &AuditPaths) -> AuditReport {
    let started = Instant::now();
    let (ssh_dir, ssh_keys) = check_ssh(paths);
    let findings = vec![
        check_kernel(paths),
        check_ports(paths),
        check_disk(paths),
        check_load(paths),
        check_home_perms(paths),
        check_world_writable(paths),
        ssh_dir,
        ssh_keys,
        check_firewall(paths),
        check_uefi(paths),
        check_tmp(paths),
        check_failed_units(paths),
    ];
    let count = |sev: Severity| findings.iter().filter(|f| f.severity == sev).count();
    let worst = if count(Severity::Critical) > 0 {
        "critical"
    } else if count(Severity::Warn) > 0 {
        "warn"
    } else {
        "ok"
    };
    AuditReport {
        layer: 0,
        read_only: true,
        writes_made: 0,
        network_calls: 0,
        audit_ms: round3(started.elapsed().as_secs_f64() * 1000.0),
        summary: json!({
            "ok": count(Severity::Ok),
            "info": count(Severity::Info),
            "warn": count(Severity::Warn),
            "critical": count(Severity::Critical),
            "worst": worst
        }),
        findings,
        layers: vec![
            "0 read-only audit (ye)",
            "1 permission-gated repair: config/process/malware pehchaan (abhi nahi)",
            "2 OS hardening rollback ke saath (abhi nahi)",
            "3 firmware/BIOS: sabse aakhir, sakht gates, sirf signed+verified (abhi nahi)",
        ],
    }
}

pub fn parse_runs(args: &[String]) -> Result<usize, String> {
    match args {
        [] => Ok(20),
        [flag, value] if flag == "--runs" => {
            let runs: usize = value
                .parse()
                .map_err(|_| "usage: nexus defence audit [--runs N]".to_string())?;
            if (1..=1000).contains(&runs) {
                Ok(runs)
            } else {
                Err("usage: nexus defence audit [--runs 1..1000]".into())
            }
        }
        _ => Err("usage: nexus defence audit [--runs N]".into()),
    }
}

pub fn run_defence_mode(args: &[String]) -> std::process::ExitCode {
    if args.first().map(String::as_str) != Some("audit") {
        eprintln!("usage: nexus defence audit [--runs N]");
        return std::process::ExitCode::from(2);
    }
    let runs = match parse_runs(&args[1..]) {
        Ok(runs) => runs,
        Err(msg) => {
            eprintln!("{msg}");
            return std::process::ExitCode::from(2);
        }
    };
    let paths = AuditPaths::live();
    let mut times_ms: Vec<f64> = Vec::with_capacity(runs);
    let mut report = audit(&paths);
    times_ms.push(report.audit_ms);
    for _ in 1..runs {
        report = audit(&paths);
        times_ms.push(report.audit_ms);
    }
    times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
    if let Some(obj) = out.as_object_mut() {
        obj.insert("runs".into(), json!(runs));
        obj.insert(
            "auditMsP50".into(),
            json!(round3(percentile(&times_ms, 50.0))),
        );
        obj.insert(
            "auditMsP99".into(),
            json!(round3(percentile(&times_ms, 99.0))),
        );
        obj.insert("auditMsMin".into(), json!(round3(times_ms[0])));
        obj.insert(
            "auditMsMax".into(),
            json!(round3(times_ms[times_ms.len() - 1])),
        );
    }
    println!("{out}");
    // Audit poora hua = success. Findings ki gambhirta JSON mein hai;
    // report-only tool khud koi fix nahi karta, isliye exit code se
    // machine ki haalat ka daava bhi nahi karta.
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    const TCP_FIXTURE: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 111 1 0000000000000000 100 0 0 10 0
   1: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 112 1 0000000000000000 100 0 0 10 0
   2: 0100007F:C350 0200007F:0016 01 00000000:00000000 00:00000000 00000000  1000        0 113 1 0000000000000000 100 0 0 10 0
";
    const UDP_FIXTURE: &str = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000:0035 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 114 2 0000000000000000 0
   1: 0100007F:14E9 0200007F:0035 01 00000000:00000000 00:00000000 00000000  1000        0 115 2 0000000000000000 0
";

    #[test]
    fn ports_parse_listen_only_and_exposed() {
        let (tcp, udp, exposed) = parse_listening_ports(TCP_FIXTURE, "", UDP_FIXTURE, "");
        assert_eq!(tcp, BTreeSet::from([22, 8080]));
        assert_eq!(udp, BTreeSet::from([53]));
        // 22 (tcp) aur 53 (udp) sab interfaces par; 8080 sirf loopback.
        assert_eq!(exposed, BTreeSet::from([22, 53]));
    }

    #[test]
    fn loadavg_and_severity_thresholds() {
        assert_eq!(parse_load1("0.33 0.51 0.46 10/460 24099"), Some(0.33));
        assert_eq!(parse_load1("garbage"), None);
        assert_eq!(disk_severity(50.0), Severity::Ok);
        assert_eq!(disk_severity(91.0), Severity::Warn);
        assert_eq!(disk_severity(98.0), Severity::Critical);
        assert_eq!(load_severity(1.0, 4), Severity::Ok);
        assert_eq!(load_severity(9.0, 4), Severity::Warn);
        assert_eq!(load_severity(17.0, 4), Severity::Critical);
        assert_eq!(ssh_dir_severity(0o700), Severity::Ok);
        assert_eq!(ssh_dir_severity(0o750), Severity::Warn);
        assert_eq!(ssh_dir_severity(0o777), Severity::Critical);
    }

    #[test]
    fn failed_units_parse_and_percentile() {
        let out = "foo.service loaded failed failed Foo\nbar.service loaded failed failed Bar\n";
        assert_eq!(parse_failed_units(out), vec!["foo.service", "bar.service"]);
        assert!(parse_failed_units("").is_empty());
        let sorted: Vec<f64> = (1..=100).map(|n| n as f64).collect();
        assert_eq!(percentile(&sorted, 50.0), 50.0);
        assert_eq!(percentile(&sorted, 99.0), 99.0);
        assert_eq!(percentile(&[], 50.0), 0.0);
    }

    /// Fixture machine: nakli /proc, ghar, .ssh — asli machine chhue
    /// bina poora audit. `dirty` = jaan-boojh kar kharab permissions.
    fn fixture(dirty: bool) -> (tempfile::TempDir, AuditPaths) {
        let dir = tempfile::tempdir().unwrap();
        let proc_dir = dir.path().join("proc");
        std::fs::create_dir_all(proc_dir.join("net")).unwrap();
        std::fs::create_dir_all(proc_dir.join("sys/kernel")).unwrap();
        std::fs::write(proc_dir.join("net/tcp"), TCP_FIXTURE).unwrap();
        std::fs::write(proc_dir.join("net/udp"), UDP_FIXTURE).unwrap();
        std::fs::write(proc_dir.join("loadavg"), "0.10 0.20 0.30 1/100 999\n").unwrap();
        std::fs::write(proc_dir.join("sys/kernel/ostype"), "Linux\n").unwrap();
        std::fs::write(proc_dir.join("sys/kernel/osrelease"), "6.8.0-fixture\n").unwrap();
        let home = dir.path().join("home");
        let ssh = home.join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("id_ed25519"), "fixture-not-a-key").unwrap();
        std::fs::write(ssh.join("id_ed25519.pub"), "fixture").unwrap();
        let tmp = dir.path().join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        set_mode(&tmp, 0o1777);
        if dirty {
            set_mode(&home, 0o755);
            set_mode(&ssh, 0o755);
            set_mode(&ssh.join("id_ed25519"), 0o644);
            let ww = home.join("world-writable.txt");
            std::fs::write(&ww, "x").unwrap();
            set_mode(&ww, 0o666);
            let nexus = home.join(".nexus");
            std::fs::create_dir_all(&nexus).unwrap();
            let runtime = nexus.join("runtime-state");
            std::fs::write(&runtime, "x").unwrap();
            set_mode(&runtime, 0o666);
        } else {
            set_mode(&home, 0o750);
            set_mode(&ssh, 0o700);
            set_mode(&ssh.join("id_ed25519"), 0o600);
        }
        let paths = AuditPaths {
            proc_dir,
            sys_efi_dir: dir.path().join("no-efi"),
            home_dir: home,
            tmp_dir: tmp,
            root_mount: dir.path().to_path_buf(),
            path_dirs: vec![dir.path().join("empty-bin")],
            systemctl: None,
            cores: 4,
        };
        (dir, paths)
    }

    fn find<'a>(report: &'a AuditReport, check: &str) -> &'a Finding {
        report
            .findings
            .iter()
            .find(|f| f.check == check)
            .unwrap_or_else(|| panic!("finding {check} missing"))
    }

    #[test]
    fn dirty_fixture_reports_warns_with_evidence_and_zero_writes() {
        let (_dir, paths) = fixture(true);
        let before: BTreeSet<String> = std::fs::read_dir(&paths.home_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let report = audit(&paths);
        assert_eq!(report.writes_made, 0);
        assert_eq!(report.network_calls, 0);
        assert!(report.read_only);
        assert_eq!(find(&report, "kernel").severity, Severity::Info);
        assert_eq!(
            find(&report, "kernel").evidence["release"],
            json!("6.8.0-fixture")
        );
        assert_eq!(find(&report, "ssh_dir_perms").severity, Severity::Warn);
        assert_eq!(
            find(&report, "ssh_private_keys").severity,
            Severity::Critical
        );
        let ww = find(&report, "world_writable_files");
        assert_eq!(ww.severity, Severity::Warn);
        let names = ww.evidence["files"].to_string();
        assert!(names.contains("world-writable.txt"), "{names}");
        assert!(names.contains(".nexus/runtime-state"), "{names}");
        // Firewall tool nahi mila -> warn; UEFI nahi -> sirf info.
        assert_eq!(find(&report, "firewall_tools").severity, Severity::Warn);
        assert_eq!(find(&report, "uefi_firmware").severity, Severity::Info);
        assert_eq!(find(&report, "failed_units").severity, Severity::Info);
        assert_eq!(find(&report, "tmp_sticky").severity, Severity::Ok);
        // Zero-write saboot: ghar mein koi nayi file nahi bani.
        let after: BTreeSet<String> = std::fs::read_dir(&paths.home_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn clean_fixture_is_ok_where_it_should_be() {
        let (_dir, paths) = fixture(false);
        let report = audit(&paths);
        assert_eq!(find(&report, "ssh_dir_perms").severity, Severity::Ok);
        assert_eq!(find(&report, "ssh_private_keys").severity, Severity::Ok);
        assert_eq!(find(&report, "world_writable_files").severity, Severity::Ok);
        assert_eq!(find(&report, "home_dir_perms").severity, Severity::Ok);
        assert_eq!(find(&report, "load").severity, Severity::Ok);
        assert_eq!(find(&report, "listening_ports").severity, Severity::Ok);
        let ports = &find(&report, "listening_ports").evidence;
        assert_eq!(ports["tcpCount"], json!(2));
        assert_eq!(ports["udpCount"], json!(1));
        assert_eq!(ports["exposedCount"], json!(2));
    }

    #[test]
    fn source_has_no_write_or_network_apis() {
        // Code-enforced zero-write/zero-network: module ka non-test
        // source scan karo. Ek hi subprocess allowed hai — fixed argv
        // systemctl --failed (read-only query).
        let src = include_str!("defence.rs");
        let code = src.split("#[cfg(test)]").next().unwrap();
        for forbidden in [
            "File::create",
            "OpenOptions",
            "fs::write",
            "create_dir",
            "remove_file",
            "remove_dir",
            "set_permissions",
            "TcpStream",
            "TcpListener",
            "UdpSocket",
            "std::net",
        ] {
            assert!(
                !code.contains(forbidden),
                "defence module mein forbidden API mila: {forbidden}"
            );
        }
        assert_eq!(code.matches("Command::new").count(), 1);
        assert!(code.contains("\"--failed\""));
    }

    #[test]
    fn runs_arg_parsing() {
        assert_eq!(parse_runs(&[]).unwrap(), 20);
        assert_eq!(parse_runs(&["--runs".into(), "5".into()]).unwrap(), 5);
        assert!(parse_runs(&["--runs".into(), "0".into()]).is_err());
        assert!(parse_runs(&["--runs".into(), "1001".into()]).is_err());
        assert!(parse_runs(&["--bogus".into()]).is_err());
        assert!(parse_runs(&["audit".into()]).is_err());
    }
}
