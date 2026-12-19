//! OUTBOX-01 synthetic receiver: a stand-in for an external
//! effect endpoint (email/API) with its own SQLite store.
//!
//! Modes:
//! - `idempotent`: SEND honours the Idempotency-Key -- a repeat
//!   SEND with the same key returns the original receipt and
//!   applies no second effect.
//! - `probe`: SEND always applies; PROBE <fingerprint> looks up
//!   an applied effect by fingerprint. With
//!   `--visibility-lag-ms N`, an applied effect becomes
//!   probe-visible only N ms after it was applied (models
//!   receiver-side visibility lag, e.g. read-replica delay).
//! - `blind`: SEND always applies; PROBE is unsupported. The
//!   receiver offers neither idempotency nor lookup.
//!
//! `--drop-first-send-response`: the first SEND applies its
//! effect, then the connection is closed without a reply
//! (response lost on the wire).
//!
//! Protocol (localhost TCP, one request per line):
//! - `CAPABILITY` -> `CAP idempotent [<window>|durable]` |
//!   `CAP probe <lag-ms> [fence]` | `CAP blind`
//! - `SEND <idempotency-key> <fingerprint> <payload-hex> [token]`
//!   -> `RECEIPT <receipt-id>` | `REJECTED` (stale fence token)
//! - `FENCE <fingerprint>` -> `APPLIED <receipt-id>` |
//!   `FENCED <token>` | `UNSUPPORTED`
//! - `PROBE <fingerprint>` -> `FOUND <receipt-id>` |
//!   `NOTFOUND` | `UNSUPPORTED`
//!
//! OUTBOX-03 faults: `--no-fence` (probe-only receiver),
//! `--dedupe-undeclared` / `--dedupe-durable` (contract
//! declaration shape), `--hold-first-send-until-file <path>`
//! (park the first SEND per fingerprint until the file
//! appears; writes `<path>.held` while parked).
//!
//! Prints `LISTENING <port>` on stdout once bound.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Idempotent,
    Probe,
    Blind,
}

struct Receiver {
    conn: Mutex<rusqlite::Connection>,
    mode: Mode,
    visibility_lag_ms: i64,
    dedupe_window_secs: i64,
    drop_first_send_response: AtomicBool,
    /// OUTBOX-03: probe-mode fence support (receiver-side
    /// monotonic invalidation of earlier attempts).
    fence_supported: bool,
    fences: Mutex<HashMap<String, u64>>,
    /// Dedupe contract declaration shape for CAP replies.
    dedupe_undeclared: bool,
    dedupe_durable: bool,
    /// Hold the first SEND per fingerprint until this file
    /// exists (Dot's delayed old request). Writes
    /// `<path>.held` when a send is parked.
    hold_until_file: Option<PathBuf>,
    held_done: Mutex<HashSet<String>>,
}

enum SendReply {
    Receipt(String),
    /// Effect applied, reply dropped (fault).
    Dropped,
    /// Fence token stale: provably not applied.
    Rejected,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn hex_decode(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

impl Receiver {
    #[allow(clippy::too_many_arguments)]
    fn open(
        db_path: &str,
        mode: Mode,
        visibility_lag_ms: i64,
        dedupe_window_secs: i64,
        drop_first: bool,
        fence_supported: bool,
        dedupe_undeclared: bool,
        dedupe_durable: bool,
        hold_until_file: Option<PathBuf>,
    ) -> Self {
        let conn = rusqlite::Connection::open(db_path).expect("receiver db open");
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;
             CREATE TABLE IF NOT EXISTS effects (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 idempotency_key TEXT NOT NULL,
                 fingerprint TEXT NOT NULL,
                 payload TEXT NOT NULL,
                 receipt TEXT NOT NULL,
                 applied_ms INTEGER NOT NULL,
                 visible_ms INTEGER NOT NULL
             );",
        )
        .expect("receiver schema");
        if mode == Mode::Idempotent {
            conn.execute_batch(
                "CREATE UNIQUE INDEX IF NOT EXISTS effects_idem_key
                 ON effects (idempotency_key);",
            )
            .expect("receiver idempotency index");
        }
        Receiver {
            conn: Mutex::new(conn),
            mode,
            visibility_lag_ms,
            dedupe_window_secs,
            drop_first_send_response: AtomicBool::new(drop_first),
            fence_supported,
            fences: Mutex::new(HashMap::new()),
            dedupe_undeclared,
            dedupe_durable,
            hold_until_file,
            held_done: Mutex::new(HashSet::new()),
        }
    }

    /// Park the first SEND for a fingerprint until the release
    /// file appears. No locks are held while parked, so probes
    /// and fences proceed — exactly Dot's delayed old request.
    fn maybe_hold(&self, fingerprint: &str) {
        let Some(release) = &self.hold_until_file else {
            return;
        };
        {
            let mut held = self.held_done.lock().unwrap();
            if !held.insert(fingerprint.to_string()) {
                return;
            }
        }
        let marker = PathBuf::from(format!("{}.held", release.display()));
        std::fs::write(&marker, fingerprint).ok();
        while !release.exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Fence a fingerprint: bump its token (invalidating every
    /// earlier attempt) and report an already-applied effect.
    /// The applied check ignores visibility lag: fence
    /// atomicity is about application, not probe visibility.
    fn fence(&self, fingerprint: &str) -> String {
        if self.mode != Mode::Probe || !self.fence_supported {
            return "UNSUPPORTED".to_string();
        }
        let mut fences = self.fences.lock().unwrap();
        let token = fences.entry(fingerprint.to_string()).or_insert(0);
        *token += 1;
        let token = *token;
        let conn = self.conn.lock().unwrap();
        let found: Option<String> = conn
            .query_row(
                "SELECT receipt FROM effects WHERE fingerprint = ?1 ORDER BY seq ASC LIMIT 1",
                rusqlite::params![fingerprint],
                |r| r.get(0),
            )
            .map(Some)
            .unwrap_or(None);
        match found {
            Some(receipt) => format!("APPLIED {receipt}"),
            None => format!("FENCED {token}"),
        }
    }

    /// Apply one SEND. `token` is the fence token the attempt
    /// carries (0 = tokenless). A probe-mode attempt whose
    /// token is no longer current is rejected without applying
    /// — including a held old attempt released after a fence.
    fn send(&self, key: &str, fingerprint: &str, payload_hex: &str, token: u64) -> SendReply {
        self.maybe_hold(fingerprint);
        // Hold the fences lock across the token check and the
        // apply: a fence must not slip between them, or a stale
        // attempt could insert after the fence reported Fenced.
        let fences_guard = if self.mode == Mode::Probe {
            let fences = self.fences.lock().unwrap();
            let current = fences.get(fingerprint).copied().unwrap_or(0);
            if token != current {
                return SendReply::Rejected;
            }
            Some(fences)
        } else {
            None
        };
        let payload = String::from_utf8_lossy(&hex_decode(payload_hex)).into_owned();
        let receipt = {
            let conn = self.conn.lock().unwrap();
            let applied = now_ms();
            let visible = applied + self.visibility_lag_ms;
            if self.mode == Mode::Idempotent {
                // Dedupe records expire after the declared
                // window: an expired key re-applies on retry,
                // exactly like a real receiver that prunes.
                conn.execute(
                    "DELETE FROM effects WHERE idempotency_key = ?1 AND applied_ms < ?2",
                    rusqlite::params![key, applied - self.dedupe_window_secs * 1000],
                )
                .expect("receiver dedupe expiry");
                // First writer wins; a repeat key inserts nothing
                // and reads back the original receipt.
                conn.execute(
                    "INSERT OR IGNORE INTO effects
                     (idempotency_key, fingerprint, payload, receipt, applied_ms, visible_ms)
                     VALUES (?1, ?2, ?3, '', ?4, ?5)",
                    rusqlite::params![key, fingerprint, payload, applied, visible],
                )
                .expect("receiver insert");
                let seq: i64 = conn
                    .query_row(
                        "SELECT seq FROM effects WHERE idempotency_key = ?1",
                        rusqlite::params![key],
                        |r| r.get(0),
                    )
                    .expect("receiver select by key");
                let receipt = format!("rcpt-{seq}");
                conn.execute(
                    "UPDATE effects SET receipt = ?1 WHERE seq = ?2 AND receipt = ''",
                    rusqlite::params![receipt, seq],
                )
                .expect("receiver receipt update");
                receipt
            } else {
                conn.execute(
                    "INSERT INTO effects
                     (idempotency_key, fingerprint, payload, receipt, applied_ms, visible_ms)
                     VALUES (?1, ?2, ?3, '', ?4, ?5)",
                    rusqlite::params![key, fingerprint, payload, applied, visible],
                )
                .expect("receiver insert");
                let seq = conn.last_insert_rowid();
                let receipt = format!("rcpt-{seq}");
                conn.execute(
                    "UPDATE effects SET receipt = ?1 WHERE seq = ?2",
                    rusqlite::params![receipt, seq],
                )
                .expect("receiver receipt update");
                receipt
            }
        };
        drop(fences_guard);
        if self.drop_first_send_response.swap(false, Ordering::SeqCst) {
            // Effect is durable; the reply never leaves.
            return SendReply::Dropped;
        }
        SendReply::Receipt(receipt)
    }

    fn probe(&self, fingerprint: &str) -> String {
        match self.mode {
            Mode::Blind => "UNSUPPORTED".to_string(),
            Mode::Idempotent => {
                // An idempotent receiver is resolved by retry, not
                // probe; report unsupported so callers do not treat
                // a probe miss as evidence.
                "UNSUPPORTED".to_string()
            }
            Mode::Probe => {
                let conn = self.conn.lock().unwrap();
                let found: Option<String> = conn
                    .query_row(
                        "SELECT receipt FROM effects
                         WHERE fingerprint = ?1 AND visible_ms <= ?2
                         ORDER BY seq ASC LIMIT 1",
                        rusqlite::params![fingerprint, now_ms()],
                        |r| r.get(0),
                    )
                    .map(Some)
                    .unwrap_or(None);
                match found {
                    Some(receipt) => format!("FOUND {receipt}"),
                    None => "NOTFOUND".to_string(),
                }
            }
        }
    }
}

fn handle(stream: TcpStream, receiver: Arc<Receiver>) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut writer = stream;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        let reply = match parts.as_slice() {
            ["CAPABILITY"] => Some(match receiver.mode {
                Mode::Idempotent => {
                    if receiver.dedupe_undeclared {
                        "CAP idempotent".to_string()
                    } else if receiver.dedupe_durable {
                        "CAP idempotent durable".to_string()
                    } else {
                        format!("CAP idempotent {}", receiver.dedupe_window_secs)
                    }
                }
                // The synthetic receiver's lookup lag is exactly
                // its configured visibility lag, so it can
                // declare that as its bound.
                Mode::Probe => {
                    if receiver.fence_supported {
                        format!("CAP probe {} fence", receiver.visibility_lag_ms)
                    } else {
                        format!("CAP probe {}", receiver.visibility_lag_ms)
                    }
                }
                Mode::Blind => "CAP blind".to_string(),
            }),
            ["SEND", key, fingerprint, payload_hex] => {
                match receiver.send(key, fingerprint, payload_hex, 0) {
                    SendReply::Receipt(receipt) => Some(format!("RECEIPT {receipt}")),
                    SendReply::Rejected => Some("REJECTED".to_string()),
                    SendReply::Dropped => None,
                }
            }
            ["SEND", key, fingerprint, payload_hex, token] => {
                let token = token.parse::<u64>().unwrap_or(u64::MAX);
                match receiver.send(key, fingerprint, payload_hex, token) {
                    SendReply::Receipt(receipt) => Some(format!("RECEIPT {receipt}")),
                    SendReply::Rejected => Some("REJECTED".to_string()),
                    SendReply::Dropped => None,
                }
            }
            ["FENCE", fingerprint] => Some(receiver.fence(fingerprint)),
            ["PROBE", fingerprint] => Some(receiver.probe(fingerprint)),
            _ => Some("ERROR bad-request".to_string()),
        };
        match reply {
            Some(text) => {
                if writeln!(writer, "{text}").is_err() {
                    return;
                }
                writer.flush().ok();
            }
            // Drop-response fault: close without replying.
            None => return,
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut db = String::new();
    let mut mode = Mode::Blind;
    let mut lag_ms: i64 = 0;
    let mut dedupe_window_secs: i64 = 86_400;
    let mut drop_first = false;
    let mut fence_supported = true;
    let mut dedupe_undeclared = false;
    let mut dedupe_durable = false;
    let mut hold_until_file: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--db" => {
                db = args[i + 1].clone();
                i += 2;
            }
            "--mode" => {
                mode = match args[i + 1].as_str() {
                    "idempotent" => Mode::Idempotent,
                    "probe" => Mode::Probe,
                    "blind" => Mode::Blind,
                    other => panic!("unknown mode {other}"),
                };
                i += 2;
            }
            "--visibility-lag-ms" => {
                lag_ms = args[i + 1].parse().expect("lag ms");
                i += 2;
            }
            "--dedupe-window-secs" => {
                dedupe_window_secs = args[i + 1].parse().expect("dedupe window secs");
                i += 2;
            }
            "--drop-first-send-response" => {
                drop_first = true;
                i += 1;
            }
            "--no-fence" => {
                fence_supported = false;
                i += 1;
            }
            "--dedupe-undeclared" => {
                dedupe_undeclared = true;
                i += 1;
            }
            "--dedupe-durable" => {
                dedupe_durable = true;
                i += 1;
            }
            "--hold-first-send-until-file" => {
                hold_until_file = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            other => panic!("unknown arg {other}"),
        }
    }
    assert!(!db.is_empty(), "--db required");
    let receiver = Arc::new(Receiver::open(
        &db,
        mode,
        lag_ms,
        dedupe_window_secs,
        drop_first,
        fence_supported,
        dedupe_undeclared,
        dedupe_durable,
        hold_until_file,
    ));
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    println!("LISTENING {}", listener.local_addr().unwrap().port());
    std::io::stdout().flush().ok();
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                let receiver = Arc::clone(&receiver);
                std::thread::spawn(move || handle(s, receiver));
            }
            Err(_) => break,
        }
    }
}
