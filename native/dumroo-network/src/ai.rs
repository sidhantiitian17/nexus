//! Outside agents (an LLM, a script, anything) and how they prove who they are.
//!
//! The network sends a plain-text request holding a fresh nonce. The agent answers with
//! plain lines, and its runtime signs them with the agent's own Ed25519 key. The network
//! only ever holds the public key. The model never sees the private key.
use crate::{hex, StopHandle};
use ring::{
    rand::SystemRandom,
    signature::{self, Ed25519KeyPair, KeyPair},
};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// One agent's way of answering: request text in, signed reply text out.
pub type Answer = Box<dyn FnMut(&str) -> Result<String, String>>;

const MAX_REPLY_BYTES: u64 = 64 * 1024;
const SIGNATURE_LINE: &str = "\nSIGNATURE ";
/// Marks a recorded reply whose signature was not good when it arrived.
pub(crate) const NOT_VALID: &str = "NOT-VALID\n";

/// The private half of an agent's identity. It stays with the agent.
pub struct AgentKey {
    pair: Ed25519KeyPair,
    pkcs8: Vec<u8>,
}

impl AgentKey {
    pub fn generate() -> Self {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .expect("operating system random source is required for agent keys");
        Self::from_pkcs8(pkcs8.as_ref().to_vec()).expect("a freshly made key is valid")
    }

    fn from_pkcs8(pkcs8: Vec<u8>) -> Result<Self, String> {
        let pair = Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|_| "not an agent key")?;
        Ok(Self { pair, pkcs8 })
    }

    /// Makes a key and saves it. An existing file is never overwritten.
    pub fn create(path: &Path) -> Result<Self, String> {
        let key = Self::generate();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
            .open(path)
            .and_then(|mut file| file.write_all(hex(&key.pkcs8).as_bytes()))
            .map_err(|e| format!("cannot save key to {}: {e}", path.display()))?;
        Ok(key)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read key {}: {e}", path.display()))?;
        Self::from_pkcs8(unhex(text.trim()).ok_or("not an agent key")?)
    }

    pub fn public_hex(&self) -> String {
        hex(self.pair.public_key().as_ref())
    }

    /// Reply to `request` as `claimed_id`. The signature covers the claimed id and the
    /// request's task and nonce, so it cannot be reused or re-labelled.
    pub fn sign_reply(&self, claimed_id: &str, request: &str, lines: &str) -> String {
        let body = format!("AGENT {claimed_id}\n{}", lines.trim_end());
        self.sign_body(request, &body)
    }

    fn sign_body(&self, request: &str, body: &str) -> String {
        let signature = self.pair.sign(&signed_bytes(request, body));
        format!("{body}{SIGNATURE_LINE}{}", hex(signature.as_ref()))
    }
}

/// The value after `name ` on its own line of the request.
fn field<'a>(request: &'a str, name: &str) -> &'a str {
    request
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or("")
}

fn signed_bytes(request: &str, body: &str) -> Vec<u8> {
    let (nonce, task) = (field(request, "NONCE"), field(request, "TASK"));
    format!("dumroo-reply-v1\n{nonce}\n{task}\n{body}").into_bytes()
}

/// Splits a reply into its signed body and its signature bytes.
pub(crate) fn split_reply(reply: &str) -> Option<(&str, Vec<u8>)> {
    let (body, signature) = reply.trim_end().rsplit_once(SIGNATURE_LINE)?;
    Some((body, unhex(signature.trim())?))
}

pub(crate) fn signed_by(public_key: &str, request: &str, body: &str, signature: &[u8]) -> bool {
    unhex(public_key).is_some_and(|key| {
        signature::UnparsedPublicKey::new(&signature::ED25519, key)
            .verify(&signed_bytes(request, body), signature)
            .is_ok()
    })
}

pub(crate) fn is_public_key(text: &str) -> bool {
    unhex(text).is_some_and(|bytes| bytes.len() == 32)
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// An agent that is a separate program: request on its stdin, signed reply on its stdout.
/// It is killed at the time limit, or as soon as a person stops the network.
pub fn command_agent(argv: Vec<String>, timeout: Duration, stop: StopHandle) -> Answer {
    Box::new(move |request| {
        let program = argv.first().ok_or("the agent has no command")?;
        let mut command = Command::new(program);
        // Its own process group, so stopping it also stops whatever it started.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .args(&argv[1..])
            .env("DUMROO_BIN", std::env::current_exe().unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("agent command did not start: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("no agent stdin")?;
        let stdout = child.stdout.take().ok_or("no agent stdout")?;
        let question = request.to_string();
        std::thread::spawn(move || stdin.write_all(question.as_bytes()));
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reply = String::new();
            let read = stdout.take(MAX_REPLY_BYTES).read_to_string(&mut reply);
            let _ = send.send(read.map(|_| reply));
        });
        let started = Instant::now();
        loop {
            let given_up = if stop.requested() {
                Some("a person stopped the agent")
            } else if started.elapsed() > timeout {
                Some("no answer within the time limit")
            } else {
                None
            };
            if let Some(why) = given_up {
                end(&mut child);
                return Err(why.into());
            }
            if let Ok(reply) = receive.recv_timeout(Duration::from_millis(50)) {
                end(&mut child);
                return reply.map_err(|e| format!("unreadable agent reply: {e}"));
            }
        }
    })
}

/// Ends the agent process and, on Unix, everything in its process group.
fn end(child: &mut std::process::Child) {
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-s", "KILL", "--", &format!("-{}", child.id())])
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

/// Replays what a real agent answered in an earlier run, in the same order. The words are
/// the recorded ones; the signature is made again with a new key, because the old one
/// cannot be reused.
pub fn recorded_agent(recorded_replies: Vec<String>, key: AgentKey) -> Answer {
    let mut replies = recorded_replies.into_iter();
    Box::new(move |request| {
        let reply = replies.next().ok_or("nothing more was recorded")?;
        let reply = reply.replace("\r\n", "\n");
        if let Some(bad) = reply.strip_prefix(NOT_VALID) {
            return Ok(bad.to_string());
        }
        let body = split_reply(&reply).map_or(reply.trim_end(), |(body, _)| body);
        Ok(key.sign_body(request, body))
    })
}
