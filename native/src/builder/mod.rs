//! `nexus build`: click a part of a running React app, say the change, see it
//! on a separate copy, then keep it or drop it.
//!
//! - `compile`: JSX and TypeScript to plain JavaScript, without Node
//! - `project`: what may be read and changed, and where an import leads
//! - `edit`: one checked change to one source file
//! - `draft`: the separate copy, its history, accept and take back
//! - `serve`: the page, the two views of the app, on this machine only
//! - `agent`: what the person's own AI may do; it has no command to accept
//!
//! docs/BUILDER.md has the design and what it does not protect against.

mod agent;
mod compile;
mod draft;
mod edit;
mod project;
mod serve;
#[cfg(test)]
mod tests;

use serde_json::{json, Value};
use std::io::Read;
use std::process::ExitCode;

#[derive(Debug, Clone)]
pub struct Fail {
    pub code: &'static str,
    pub message: String,
}

impl Fail {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn json(&self) -> Value {
        let mut e = json!({"code": self.code, "message": self.message, "retryable": false});
        if let Some(c) = crate::errcontract::error_contract_for(self.code) {
            e["nextStep"] = json!({"kind": c.next_step_kind, "message": c.next_step_message});
        }
        json!({ "error": e })
    }
}

fn io_fail(e: std::io::Error) -> Fail {
    Fail::new(
        "FILE_FAILED",
        format!("File ka kaam nahi hua: {}", e.kind()),
    )
}

fn random_hex() -> Result<String, Fail> {
    let mut b = [0u8; 24];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(io_fail)?;
    Ok(b.iter().map(|b| format!("{b:02x}")).collect())
}

fn same_secret(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

pub const USAGE: &str = "nexus build <project-folder> [--port N] [--no-open]\n\
nexus build mcp <project-folder>   (for the person's own AI agent)";

pub fn run_cli(args: &[String]) -> ExitCode {
    let done = match args {
        [first, dir] if first == "mcp" => agent::run_mcp(dir.as_ref()),
        [dir, rest @ ..] if !dir.starts_with('-') && dir != "mcp" => {
            options(rest).and_then(|(port, open)| serve::run(dir.as_ref(), port, open))
        }
        _ => Err(Fail::new("MALFORMED_INPUT", USAGE)),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(f) => {
            eprintln!("{}: {}", f.code, f.message);
            ExitCode::from(crate::errcontract::exit_code_for(f.code))
        }
    }
}

fn options(rest: &[String]) -> Result<(u16, bool), Fail> {
    let (mut port, mut open) = (0, true);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--no-open" => open = false,
            "--port" => {
                port = it
                    .next()
                    .and_then(|p| p.parse().ok())
                    .ok_or_else(|| Fail::new("MALFORMED_INPUT", USAGE))?;
            }
            _ => return Err(Fail::new("MALFORMED_INPUT", USAGE)),
        }
    }
    Ok((port, open))
}
