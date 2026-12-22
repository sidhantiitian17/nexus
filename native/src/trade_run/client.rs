//! Talks to a running engine over its socket: one line out, one line back.

use super::api::{human_only, reply, Refused};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub const MAX_REPLY: u64 = 8 * 1024 * 1024;

/// Runs one `trade_*` op against the engine in the default or named state dir.
pub fn execute(cmd: &Value) -> Value {
    match super::state_dir(None) {
        Ok(dir) => execute_in(&dir, cmd),
        Err(why) => reply(cmd.get("id").cloned(), "trade_status", Err(why.into())),
    }
}

pub fn execute_in(dir: &Path, cmd: &Value) -> Value {
    let id = cmd.get("id").cloned();
    let op = cmd.get("op").and_then(Value::as_str).unwrap_or("");
    if op.contains("approv") {
        return reply(id, op, Err(human_only()));
    }
    let answer = send(dir, cmd);
    match answer {
        Ok(v) => v,
        // The goal is needed to know how to start, so it needs no engine.
        Err(_) if op == "trade_goal" => reply(id, op, Ok(super::api::goal())),
        Err(why) => reply(id, op, Err(Refused::from(why))),
    }
}

fn send(dir: &Path, cmd: &Value) -> Result<Value, String> {
    let gone = |_| "TRADE_ENGINE_NOT_RUNNING: no engine answers in the state directory".to_string();
    let mut s = UnixStream::connect(dir.join(super::server::SOCKET)).map_err(gone)?;
    let wait = Some(Duration::from_secs(15));
    s.set_read_timeout(wait).map_err(gone)?;
    s.set_write_timeout(wait).map_err(gone)?;
    s.write_all(format!("{cmd}\n").as_bytes()).map_err(gone)?;
    let mut line = String::new();
    BufReader::new(s.take(MAX_REPLY))
        .read_line(&mut line)
        .map_err(gone)?;
    serde_json::from_str(&line)
        .map_err(|_| "TRADE_ENGINE_NO_REPLY: the engine closed the connection".to_string())
}
