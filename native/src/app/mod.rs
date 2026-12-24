//! `nexus app`: one screen for a person, one set of commands for their AI.
//!
//! The person writes a job on a local page. Their own AI agent does it, and
//! can do so only through the tools in `steps`. Nexus shows the plan, asks
//! the person only where it must, and keeps private values on this device.
//!
//! - `package`, `xml`, `lines`, `blanks`, `sheet`, `office`: Office files
//! - `private`: what the AI may not see
//! - `job`: one job, its files, its state on disk
//! - `steps`: what an agent can do, and which steps need the person
//! - `agent`: starts the person's own agent, and the socket it speaks to
//! - `web`: the page and its small server on this machine
//!
//! docs/APP.md has the design and what it does not protect against.

mod agent;
mod blanks;
mod job;
mod lines;
mod office;
mod package;
mod private;
mod recalc;
mod sheet;
mod steps;
mod web;
mod xml;

use serde_json::{json, Map, Value};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// A refusal. Its words never hold a value from a file or from the person.
#[derive(Debug, Clone, PartialEq)]
pub struct Fail {
    pub code: &'static str,
    pub message: String,
    pub details: Map<String, Value>,
}

impl Fail {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: Map::new(),
        }
    }
    fn with(mut self, details: Value) -> Self {
        if let Value::Object(o) = details {
            self.details.extend(o);
        }
        self
    }
    fn at(self, id: &str) -> Self {
        self.with(json!({"id": id}))
    }
    fn reply(&self) -> Value {
        let details = (!self.details.is_empty()).then(|| Value::Object(self.details.clone()));
        crate::make_error_response(None, None, self.code, &self.message, details)
    }
}

fn io_fail(_: std::io::Error) -> Fail {
    Fail::new(
        "APP_STORAGE",
        "Nexus could not read or write its own folder",
    )
}

fn random_hex() -> Result<String, Fail> {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| Fail::new("APP_STORAGE", "No random numbers from the system"))?;
    Ok(crate::human_approval::hex(&b))
}

fn same_secret(a: &str, b: &str) -> bool {
    let d = |s: &str| ring::digest::digest(&ring::digest::SHA256, s.as_bytes());
    d(a).as_ref() == d(b).as_ref()
}

fn private_dir(path: &Path) -> Result<(), Fail> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(io_fail)
}

/// Whole file or old file, never half of one.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), Fail> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".new-")
        .tempfile_in(dir)
        .map_err(io_fail)?;
    tmp.write_all(bytes).map_err(io_fail)?;
    tmp.persist(path).map_err(|e| io_fail(e.error))?;
    Ok(())
}

/// Never over an existing file.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn usage() -> ExitCode {
    eprintln!("usage: nexus app [--port <n>] [--no-open]");
    ExitCode::from(2)
}

pub fn run_cli(args: &[String]) -> ExitCode {
    if args == ["mcp"] {
        return agent::run_mcp();
    }
    let mut port = 47_700u16;
    let mut open = true;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--no-open" => open = false,
            "--port" => match it.next().and_then(|p| p.parse().ok()) {
                Some(p) => port = p,
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    let root: PathBuf = crate::paybridge::nexus_home().join("app");
    match web::serve(&root, port, open) {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            eprintln!("{}: {}", f.code, f.message);
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests;
