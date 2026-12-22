//! Append-only, hash-chained, single-writer file. Each line sets named values;
//! opening it folds the lines, so the newest value of each name wins.
//!
//! `append` returns only after the line is on disk. A torn last line is a crash
//! in the middle of an append: nothing was acted on yet, so it is cut off. Any
//! other damage refuses to open, because a book that cannot prove its history
//! must not trade.

use super::pending::hex;
use crate::human_approval::sha256;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub type Values = BTreeMap<String, Value>;
const HASH_KEY: &str = ",\"hash\":\"";

#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    file: File,
    seq: u64,
    last: String,
    /// After a failed write the tail may be torn: never append again.
    broken: bool,
}

impl Drop for Journal {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn chain(prev: &str, body: &str) -> String {
    hex(&sha256(format!("{prev}:{body}").as_bytes()))
}

fn io<E>(_: E) -> String {
    "TRADE_JOURNAL_IO".into()
}

impl Journal {
    pub fn open(path: &Path) -> Result<(Self, Values), String> {
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| match e.raw_os_error() {
                Some(libc::ELOOP) => "TRADE_JOURNAL_SYMLINK".to_string(),
                _ => "TRADE_JOURNAL_IO".to_string(),
            })?;
        // A forked child can share the lock until its exec, so wait briefly.
        for attempt in 0.. {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if attempt < 20 => {
                    std::thread::sleep(std::time::Duration::from_millis(5))
                }
                Err(TryLockError::WouldBlock) => return Err("TRADE_ENGINE_ALREADY_RUNNING".into()),
                Err(TryLockError::Error(e)) => return Err(io(e)),
            }
        }
        let md = file.metadata().map_err(io)?;
        if !md.is_file() || md.mode() & 0o077 != 0 {
            return Err("TRADE_JOURNAL_PERMS".into());
        }
        let mut text = Vec::new();
        file.read_to_end(&mut text).map_err(io)?;
        let whole = text.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        if whole < text.len() {
            file.set_len(whole as u64).map_err(io)?;
            file.sync_all().map_err(io)?;
            text.truncate(whole);
        }
        let text = String::from_utf8(text).map_err(|_| "TRADE_JOURNAL_CORRUPT")?;
        let mut journal = Self {
            path: path.into(),
            file,
            seq: 0,
            last: "0".repeat(64),
            broken: false,
        };
        let mut values = Values::new();
        for line in text.lines() {
            let set = journal.accept(line).ok_or("TRADE_JOURNAL_CORRUPT")?;
            values.extend(set);
        }
        if let Some(dir) = path.parent() {
            // Without this a new file's name can vanish in a power cut.
            File::open(dir).and_then(|d| d.sync_all()).map_err(io)?;
        }
        Ok((journal, values))
    }

    fn accept(&mut self, line: &str) -> Option<Map<String, Value>> {
        let (head, hash) = line.strip_suffix("\"}")?.rsplit_once(HASH_KEY)?;
        let body = format!("{head}}}");
        if chain(&self.last, &body) != hash {
            return None;
        }
        let mut record: Value = serde_json::from_str(&body).ok()?;
        if record["seq"].as_u64() != Some(self.seq + 1) {
            return None;
        }
        self.seq += 1;
        self.last = hash.into();
        match record["set"].take() {
            Value::Object(set) => Some(set),
            _ => None,
        }
    }

    pub fn append(&mut self, why: &str, at_ms: u64, set: Map<String, Value>) -> Result<(), String> {
        if self.broken {
            return Err(io(()));
        }
        // Refuse if the path now names another file: a restart would read that
        // one, find no trace of this act and could do it again.
        let same = match (std::fs::metadata(&self.path), self.file.metadata()) {
            (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
            _ => false,
        };
        let body = json!({"seq": self.seq + 1, "why": why, "atMs": at_ms, "set": set}).to_string();
        let hash = chain(&self.last, &body);
        let line = format!("{}{HASH_KEY}{hash}\"}}\n", &body[..body.len() - 1]);
        if !same
            || (self.file.write_all(line.as_bytes()))
                .and_then(|()| self.file.sync_data())
                .is_err()
        {
            self.broken = true;
            return Err(io(()));
        }
        self.seq += 1;
        self.last = hash;
        Ok(())
    }

    #[cfg(test)]
    pub fn break_for_test(&mut self) {
        self.broken = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(n: u64) -> Map<String, Value> {
        Map::from_iter([("n".to_string(), json!(n)), (format!("k{n}"), json!("x"))])
    }

    #[test]
    fn newest_value_wins_torn_tail_is_cut_and_damage_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j");
        let (mut j, v) = Journal::open(&path).unwrap();
        assert!(v.is_empty());
        for n in 1..=3 {
            j.append("t", n, set(n)).unwrap();
        }
        let second = Journal::open(&path).unwrap_err();
        assert_eq!(second, "TRADE_ENGINE_ALREADY_RUNNING");
        drop(j);
        let good = std::fs::read(&path).unwrap();

        std::fs::write(&path, [&good[..], b"{\"seq\":4,\"wh"].concat()).unwrap();
        let (mut j, v) = Journal::open(&path).unwrap();
        assert_eq!((v["n"].as_u64(), v.len()), (Some(3), 4));
        j.append("t", 4, set(4)).unwrap();
        drop(j);
        assert_eq!(Journal::open(&path).unwrap().1["n"], 4);

        let text = String::from_utf8(good).unwrap();
        for bad in [
            text.replacen("\"n\":2", "\"n\":9", 1),
            text.lines().skip(1).map(|l| format!("{l}\n")).collect(),
            format!("{text}garbage\n"),
        ] {
            std::fs::write(&path, bad).unwrap();
            assert_eq!(Journal::open(&path).unwrap_err(), "TRADE_JOURNAL_CORRUPT");
        }
    }

    #[test]
    fn a_swapped_file_stops_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j");
        let (mut j, _) = Journal::open(&path).unwrap();
        std::fs::rename(&path, dir.path().join("old")).unwrap();
        std::fs::write(&path, "").unwrap();
        assert!(j.append("t", 1, set(1)).is_err());
        assert!(j.append("t", 2, set(2)).is_err());
    }
}
