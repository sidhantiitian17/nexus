//! The engine process: socket threads parse lines, one thread owns the engine.
//! A slow or broken client can never hold up a tick.

use super::engine::Engine;
use super::input::TickInput;
use crate::tradecore::types::Tick;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub const SOCKET: &str = "engine.sock";
const MAX_LINE: usize = 256 * 1024;
const MAX_CLIENTS: usize = 16;
const IDLE: Duration = Duration::from_secs(60);
/// How often the approval directory is looked at.
const APPROVAL_EVERY: Duration = Duration::from_millis(200);

pub type Request = (Value, SyncSender<Value>);

/// Call only while holding the journal lock: then a socket file that is still
/// there belongs to a dead engine.
pub fn listen(dir: &Path) -> Result<Receiver<Request>, String> {
    let path = dir.join(SOCKET);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)
        .map_err(|_| "TRADE_SOCKET: cannot open it; is the state directory path too long?")?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "TRADE_SOCKET: cannot protect it")?;
    // Bounded by MAX_CLIENTS: each client waits for its answer.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || accept(listener, tx));
    Ok(rx)
}

fn accept(listener: UnixListener, tx: Sender<Request>) {
    let count = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if count.load(Ordering::Relaxed) >= MAX_CLIENTS {
            continue; // dropped, which closes it
        }
        count.fetch_add(1, Ordering::Relaxed);
        let (tx, count) = (tx.clone(), count.clone());
        std::thread::spawn(move || {
            let _ = serve(stream, &tx);
            count.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

fn serve(stream: UnixStream, tx: &Sender<Request>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(IDLE))?;
    stream.set_write_timeout(Some(IDLE))?;
    let mut out = stream.try_clone()?;
    let mut lines = BufReader::new(stream);
    loop {
        let mut line = Vec::new();
        (&mut lines)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Ok(());
        }
        let too_long = line.len() > MAX_LINE;
        let cmd = if too_long {
            Value::Null
        } else {
            serde_json::from_slice(&line).unwrap_or(Value::Null)
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let gone = || std::io::Error::other("engine stopped");
        tx.send((cmd, reply_tx)).map_err(|_| gone())?;
        let reply = reply_rx.recv().map_err(|_| gone())?;
        out.write_all(format!("{reply}\n").as_bytes())?;
        if too_long {
            return Ok(()); // the rest of the line cannot be told from a new one
        }
    }
}

/// Until the source ends, a signal comes, or the engine cannot go on.
pub fn drive(
    e: &mut Engine,
    source: &mut dyn TickInput,
    requests: &Receiver<Request>,
    stop: &AtomicBool,
    say: &mut dyn FnMut(&str),
) {
    let mut looked = Instant::now();
    let mut ended = false;
    let mut fault = String::new();
    e.on_clock(source.now_ms());
    while !stop.load(Ordering::Relaxed) && e.failed.is_none() {
        while let Ok((cmd, tx)) = requests.try_recv() {
            let _ = tx.send(e.handle(&cmd));
        }
        if looked.elapsed() >= APPROVAL_EVERY {
            looked = Instant::now();
            e.poll_approval();
        }
        match source.poll(10) {
            Some(Ok(t)) => {
                let tick = Tick {
                    symbol: t.symbol,
                    price_paise: t.price_minor,
                    volume: t.volume,
                    ts_ms: t.exchange_ts_ms,
                };
                let now = source.now_ms();
                e.on_tick(&tick, now);
            }
            Some(Err(why)) => {
                // Time goes on without prices: exits still need their timer. A
                // source that has stopped answers at once each time, so wait.
                e.bad_ticks += 1;
                e.on_clock(source.now_ms());
                if fault != why {
                    say(&format!("Data mein gadbad: {why}"));
                    fault = why;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            None => e.on_clock(source.now_ms()),
        }
        let history = source.candles();
        if !history.is_empty() {
            e.on_clock(source.now_ms());
            e.on_candles(&history);
        }
        e.notes.drain(..).for_each(|n| say(&n));
        while let Some(n) = source.note() {
            say(&n);
        }
        if source.ended() {
            if !ended {
                ended = true;
                // The data is over, so nothing held can be sold any more today.
                e.close_day("data-ended");
                e.notes.drain(..).for_each(|n| say(&n));
                say("Data khatam. Report dekhne ke liye engine chalu hai; band karne ke liye Ctrl-C.");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    e.notes.drain(..).for_each(|n| say(&n));
}
