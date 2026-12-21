//! OUTBOX-01 RED harness: a naive dispatcher.
//!
//! The naive design keeps a `sent` flag per queued effect and,
//! on every run, blindly resends every row whose flag is not
//! set -- with a fresh idempotency key per attempt. If the
//! process dies after the receiver applied the effect but
//! before the flag was written, the restart resends and the
//! receiver applies the effect a second time. This binary
//! exists to demonstrate that duplicate under SIGKILL; the real
//! outbox (`native/src/outbox.rs`) replaces it.
//!
//! Modes:
//! - `enqueue <db> <id> <payload>`
//! - `dispatch <db> <addr> [fault=after-send]`: send every
//!   unmarked row; with the fault, park after the first SEND
//!   reply arrives but before marking the row, so the parent
//!   can SIGKILL the process in exactly the lost-mark window.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::time::{SystemTime, UNIX_EPOCH};

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn open_db(path: &str) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(path).expect("naive db open");
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;
         CREATE TABLE IF NOT EXISTS naive_outbox (
             id TEXT PRIMARY KEY,
             payload TEXT NOT NULL,
             sent INTEGER NOT NULL DEFAULT 0
         );",
    )
    .expect("naive schema");
    conn
}

fn send_once(addr: &str, key: &str, fingerprint: &str, payload: &str) -> Option<String> {
    let mut stream = TcpStream::connect(addr).ok()?;
    writeln!(
        stream,
        "SEND {} {} {}",
        key,
        fingerprint,
        hex_encode(payload.as_bytes())
    )
    .ok()?;
    stream.flush().ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    line.trim().strip_prefix("RECEIPT ").map(|r| r.to_string())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("enqueue") => {
            let conn = open_db(&args[2]);
            conn.execute(
                "INSERT INTO naive_outbox (id, payload) VALUES (?1, ?2)",
                rusqlite::params![args[3], args[4]],
            )
            .expect("enqueue");
            println!("ENQUEUED {}", args[3]);
        }
        Some("dispatch") => {
            let conn = open_db(&args[2]);
            let addr = &args[3];
            let fault_after_send = args.get(4).map(String::as_str) == Some("fault=after-send");
            let mut stmt = conn
                .prepare("SELECT id, payload FROM naive_outbox WHERE sent = 0 ORDER BY id")
                .unwrap();
            let rows: Vec<(String, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            drop(stmt);
            for (id, payload) in rows {
                // Naive: a brand-new key per attempt, so even an
                // idempotent receiver cannot dedupe the retry.
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let key = format!("naive-{}-{}-{}", id, std::process::id(), nanos);
                let fingerprint = format!("fp-{id}");
                match send_once(addr, &key, &fingerprint, &payload) {
                    Some(receipt) => {
                        if fault_after_send {
                            println!("CRASH_POINT_REACHED after-send-before-mark");
                            std::io::stdout().flush().ok();
                            loop {
                                std::thread::sleep(std::time::Duration::from_secs(60));
                            }
                        }
                        conn.execute(
                            "UPDATE naive_outbox SET sent = 1 WHERE id = ?1",
                            rusqlite::params![id],
                        )
                        .expect("mark sent");
                        println!("SENT {id} {receipt}");
                    }
                    None => println!("LOST {id}"),
                }
            }
        }
        _ => {
            eprintln!("usage: outbox-naive enqueue|dispatch ...");
            std::process::exit(2);
        }
    }
}
