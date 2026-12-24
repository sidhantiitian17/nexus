//! Moli as the light engine: a separate program that speaks the same protocol
//! as Chrome, in about a quarter of the memory (docs/MOLI.md).
//!
//! Off unless `NEXUS_ENGINE=moli`. It runs only as the exact pinned file,
//! only inside `jail`, and it says what it is. When any of that cannot be had,
//! Chrome is used and `ping` tells why.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

pub const VERSION: &str = "1.1.35";

/// SHA-256 of the released `moli` program file for this machine.
pub const PINNED: Option<&str> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("c0fedbceed811a0424c8835df358cae2bba6d563e5c05ab07656dec30a800945")
} else {
    None
};

pub fn wanted() -> bool {
    std::env::var("NEXUS_ENGINE").is_ok_and(|v| v.trim().eq_ignore_ascii_case("moli"))
}

fn path() -> Option<PathBuf> {
    match std::env::var_os("NEXUS_MOLI_PATH") {
        Some(p) if !p.is_empty() => Some(p.into()),
        _ => Some(crate::bundle::bundles_path().with_file_name("engine/moli")),
    }
}

/// The program file, opened and checked. The same open file is started later,
/// so nobody can swap it in between.
pub fn open_pinned() -> Result<File, String> {
    let want = PINNED.ok_or("ENGINE_NOT_FOR_THIS_MACHINE")?;
    let mut f = path()
        .and_then(|p| File::open(p).ok())
        .ok_or("ENGINE_NOT_FOUND")?;
    let mut h = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|_| "ENGINE_NOT_FOUND")?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let got: String = h
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if got != want {
        return Err("ENGINE_FILE_NOT_PINNED".into());
    }
    let _ = f.seek(SeekFrom::Start(0));
    Ok(f)
}

/// Real layout, because without it buttons are reported where they are not.
pub fn args(gate: Option<u16>, bridge: Option<u16>, bypass: &str) -> Vec<String> {
    let mut a: Vec<String> = [
        "serve",
        "--remote-debugging-pipe",
        "--realtime",
        "--log-level",
        "fatal",
    ]
    .map(String::from)
    .into();
    a.push(format!("--user-agent={}", user_agent()));
    if let Some(p) = gate {
        // The gate looks names up itself and sees every address, this
        // machine's own included.
        a.push(format!("--http-proxy=socks5h://127.0.0.1:{p}"));
    } else if let Some(p) = bridge {
        a.push(format!("--http-proxy=http://127.0.0.1:{p}"));
        let list = bypass.replace(';', ",");
        if !list.is_empty() {
            a.push(format!("--http-no-proxy={list}"));
        }
    }
    a
}

pub fn user_agent() -> String {
    format!("Mozilla/5.0 (X11; Linux x86_64) Nexus/0.1 Moli/{VERSION}")
}

/// Moli presents itself as Chrome on Windows with no automation. Nexus does
/// not: name, system and automation are stated as they are.
pub fn identity() -> [(&'static str, serde_json::Value); 2] {
    use serde_json::json;
    [
        (
            "Emulation.setUserAgentOverride",
            json!({
                "userAgent": user_agent(),
                "platform": "Linux x86_64",
                "userAgentMetadata": {
                    "brands": [{ "brand": "Moli", "version": VERSION }],
                    "platform": "Linux", "platformVersion": "",
                    "architecture": "x86", "model": "", "mobile": false
                }
            }),
        ),
        (
            "Emulation.setAutomationOverride",
            json!({ "enabled": true }),
        ),
    ]
}

/// Memory of the engine process above which a page belongs in Chrome.
/// Chrome needs more than this for any page, so the limit is for pages that
/// run away, not for saving memory.
pub fn limit_mb() -> u64 {
    std::env::var("NEXUS_MOLI_LIMIT_MB")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(300)
}

pub fn pss_mb(pid: u64) -> Option<u64> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    let l = s.lines().find(|l| l.starts_with("Pss:"))?;
    l.split_whitespace()
        .nth(1)?
        .parse::<u64>()
        .ok()
        .map(|k| k / 1024)
}
