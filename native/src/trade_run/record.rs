//! Records a live day as it arrives, and plays that same day again.
//!
//! Each row keeps the engine's own clock at the moment the tick was used, so a
//! replay gives the engine the same ticks at the same times, late ones included.
//! Losing the recording never stops a trade: it ends with a note instead.
//!
//! The rows are the person's own market data, for private use only. They stay
//! in the state directory and never belong in a repository.

use super::input::{Speed, TickInput};
use super::text;
use crate::feed::FeedTick;
use crate::tradecore::exec::session::ist;
use crate::tradecore::types::{Instrument, Tick};
use crate::upstox_live::candles::Candle;
use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const HEADER: &str = "nexus-day,1";
pub const DIR: &str = "recordings";
pub const EXT: &str = "nxday";
const MAX_FILE: u64 = 512 * 1024 * 1024;
/// The trade journals need room more than the recording does.
const KEEP_FREE: u64 = 256 * 1024 * 1024;
const CHECK_EVERY: u32 = 512;
const DAY_MS: i128 = 86_400_000;

// --------------------------------------------------------------- writing

struct DayFile {
    file: File,
    day: u64,
    size: u64,
    rows: u32,
}

/// The newline comes last, so a row without one was cut off by a crash.
fn cut_torn_tail(file: &mut File, size: u64) -> std::io::Result<u64> {
    let mut end = size;
    let mut buf = [0u8; 4096];
    while end > 0 {
        let from = end.saturating_sub(buf.len() as u64);
        let part = &mut buf[..(end - from) as usize];
        file.seek(SeekFrom::Start(from))?;
        file.read_exact(part)?;
        if let Some(i) = part.iter().rposition(|b| *b == b'\n') {
            end = from + i as u64 + 1;
            break;
        }
        end = from;
    }
    if end < size {
        file.set_len(end)?;
    }
    Ok(end)
}

fn free_bytes(file: &File) -> Option<u64> {
    let mut s = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: the descriptor is open and `s` is valid for the kernel to fill.
    let ok = unsafe { libc::fstatvfs(file.as_raw_fd(), s.as_mut_ptr()) } == 0;
    // SAFETY: zeroed is a valid statvfs, and on success the kernel filled it.
    let s = unsafe { s.assume_init() };
    ok.then(|| s.f_bavail * s.f_frsize)
}

impl DayFile {
    fn open(dir: &Path, day: u64, list: &[Instrument], at: u64) -> Result<Self, String> {
        let io = |_| "file nahi khuli".to_string();
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(io)?;
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join(format!("{}.{EXT}", text::iso(day))))
            .map_err(io)?;
        let md = file.metadata().map_err(io)?;
        if !md.is_file() || md.mode() & 0o077 != 0 {
            return Err("file sirf tumhari honi chahiye (mode 0600)".into());
        }
        let size = cut_torn_tail(&mut file, md.len()).map_err(io)?;
        let mut out = Self {
            file,
            day,
            size,
            rows: 0,
        };
        let mut head = String::new();
        if size == 0 {
            head += &format!("{HEADER}\n");
        }
        head += &format!("S,{at}\n");
        for i in list {
            head += &format!(
                "I,{},{},{},{},{}\n",
                i.symbol, i.tick_paise, i.lot, i.lower_circuit_paise, i.upper_circuit_paise
            );
        }
        out.write(&head)?;
        Ok(out)
    }

    fn write(&mut self, rows: &str) -> Result<(), String> {
        if self.rows.is_multiple_of(CHECK_EVERY) {
            if self.size > MAX_FILE {
                return Err("aaj ki file 512 MB ki ho gayi".into());
            }
            if free_bytes(&self.file).is_some_and(|b| b < KEEP_FREE) {
                return Err("disk mein 256 MB se kam jagah hai".into());
            }
        }
        self.rows = self.rows.wrapping_add(1);
        self.file
            .write_all(rows.as_bytes())
            .map_err(|_| "file mein likha nahi gaya".to_string())?;
        self.size += rows.len() as u64;
        Ok(())
    }
}

/// Passes a source through unchanged and keeps what it said.
pub struct Recording {
    inner: Box<dyn TickInput>,
    dir: PathBuf,
    file: Option<DayFile>,
    /// Off for good once writing has failed.
    off: bool,
    /// The clock reading that was written with the last row; the engine gets
    /// this very number, not a later one.
    held: Option<u64>,
    fault: String,
    notes: VecDeque<String>,
}

impl Recording {
    pub fn new(inner: Box<dyn TickInput>, state_dir: &Path) -> Self {
        Self {
            inner,
            dir: state_dir.join(DIR),
            file: None,
            off: false,
            held: None,
            fault: String::new(),
            notes: VecDeque::new(),
        }
    }

    fn check(&mut self, done: Result<(), String>) {
        if let Err(why) = done {
            self.off = true;
            self.file = None;
            self.notes.push_back(format!(
                "RECORDING RUK GAYI: {why}. Trading par asar nahi, par aage ka din save nahi hoga."
            ));
        }
    }

    fn keep(&mut self, at: u64, got: &Result<FeedTick, String>) -> Result<(), String> {
        let row = match got {
            Ok(t) => {
                self.fault.clear();
                format!(
                    "T,{at},{},{},{},{}\n",
                    t.symbol, t.price_minor, t.volume, t.exchange_ts_ms
                )
            }
            // A dead source repeats its reason on every call; once is enough.
            Err(why) if *why == self.fault => return Ok(()),
            Err(why) => {
                self.fault.clone_from(why);
                let plain = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
                let code = if !why.is_empty() && why.len() <= 64 && why.bytes().all(plain) {
                    why
                } else {
                    "FAULT"
                };
                format!("E,{at},{code}\n")
            }
        };
        self.write(at, &row)
    }

    fn write(&mut self, at: u64, row: &str) -> Result<(), String> {
        let day = ist(at).ok_or("samay galat hai")?.0;
        if self.file.as_ref().is_none_or(|f| f.day != day) {
            let list = self.inner.instruments();
            self.file = Some(DayFile::open(&self.dir, day, &list, at)?);
            self.notes.push_back(format!(
                "Recording chalu: {}",
                self.dir.join(format!("{}.{EXT}", text::iso(day))).display()
            ));
        }
        self.file.as_mut().map_or(Ok(()), |f| f.write(row))
    }
}

impl TickInput for Recording {
    fn poll(&mut self, wait_ms: u64) -> Option<Result<FeedTick, String>> {
        let got = self.inner.poll(wait_ms)?;
        let at = self.inner.now_ms();
        self.held = Some(at);
        if !self.off {
            let done = self.keep(at, &got);
            self.check(done);
        }
        Some(got)
    }
    fn candles(&mut self) -> Vec<Candle> {
        let list = self.inner.candles();
        if list.is_empty() {
            return list;
        }
        let at = self.inner.now_ms();
        self.held = Some(at);
        let mut rows = String::new();
        for c in &list {
            let kind = if c.daily { 'D' } else { 'M' };
            rows += &format!(
                "C,{at},{},{kind},{},{},{},{},{},{}\n",
                c.symbol, c.start_ms, c.open, c.high, c.low, c.close, c.volume
            );
        }
        if !self.off {
            let done = self.write(at, &rows);
            self.check(done);
        }
        list
    }
    fn instruments(&self) -> Vec<Instrument> {
        self.inner.instruments()
    }
    fn now_ms(&mut self) -> u64 {
        self.held.take().unwrap_or_else(|| self.inner.now_ms())
    }
    fn ended(&self) -> bool {
        self.inner.ended()
    }
    fn history(&mut self) -> Vec<Tick> {
        self.inner.history()
    }
    fn note(&mut self) -> Option<String> {
        self.notes.pop_front().or_else(|| self.inner.note())
    }
}

// --------------------------------------------------------------- reading

enum Item {
    Feed(Result<FeedTick, String>),
    Candle(Candle),
}

struct Event {
    at: u64,
    item: Item,
}

struct DayData {
    day: u64,
    starts: usize,
    list: BTreeMap<String, Instrument>,
    events: Vec<Event>,
}

/// True when the file starts like a recording and not like a CSV of ticks.
pub fn is_recording(path: &Path) -> bool {
    let mut head = vec![0u8; HEADER.len() + 1];
    File::open(path).is_ok_and(|mut f| f.read_exact(&mut head).is_ok())
        && head == format!("{HEADER}\n").as_bytes()
}

fn parse_row(line: &str, out: &mut DayData) -> Option<()> {
    let n = |s: &str| -> Option<u64> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let name = |s: &str| -> Option<String> {
        let ok = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'&' || b == b'-';
        ((1..=20).contains(&s.len()) && s.bytes().all(ok)).then(|| s.to_string())
    };
    let f: Vec<&str> = line.split(',').collect();
    match f[..] {
        ["S", at] => {
            n(at)?;
            out.starts += 1;
        }
        ["I", symbol, tick, lot, lower, upper] => {
            let i = Instrument {
                symbol: name(symbol)?,
                tick_paise: n(tick).filter(|t| *t > 0)?,
                lot: n(lot).filter(|l| *l > 0)?,
                lower_circuit_paise: n(lower)?,
                upper_circuit_paise: n(upper)?,
            };
            if i.lower_circuit_paise >= i.upper_circuit_paise {
                return None;
            }
            out.list.insert(i.symbol.clone(), i);
        }
        ["T", at, symbol, price, volume, ts] => {
            let symbol = name(symbol).filter(|s| out.list.contains_key(s))?;
            out.events.push(Event {
                at: n(at)?,
                item: Item::Feed(Ok(FeedTick {
                    symbol,
                    price_minor: n(price)?,
                    volume: n(volume)?,
                    exchange_ts_ms: n(ts)?,
                })),
            });
        }
        ["C", at, symbol, kind @ ("D" | "M"), start, open, high, low, close, volume] => {
            let c = Candle {
                symbol: name(symbol).filter(|s| out.list.contains_key(s))?,
                daily: kind == "D",
                start_ms: n(start)?,
                open: n(open)?,
                high: n(high)?,
                low: n(low)?,
                close: n(close)?,
                volume: n(volume)?,
            };
            out.events.push(Event {
                at: n(at)?,
                item: Item::Candle(c),
            });
        }
        ["E", at, code] => out.events.push(Event {
            at: n(at)?,
            item: Item::Feed(Err(code.to_string())),
        }),
        _ => return None,
    }
    Some(())
}

fn read_day(path: &Path) -> Result<DayData, String> {
    let io = |_| "TRADE_SOURCE: cannot read the recording".to_string();
    let file = File::open(path).map_err(io)?;
    // A little over the writer's own limit, which is not checked on every row.
    if file.metadata().map_err(io)?.len() > MAX_FILE + 1024 * 1024 {
        return Err("RECORDING_TOO_BIG: over 512 MB".into());
    }
    let mut out = DayData {
        day: 0,
        starts: 0,
        list: BTreeMap::new(),
        events: Vec::new(),
    };
    let mut lines = BufReader::new(file);
    let mut line = String::new();
    let mut no = 0u64;
    loop {
        line.clear();
        if lines.read_line(&mut line).map_err(io)? == 0 {
            break;
        }
        no += 1;
        let Some(row) = line.strip_suffix('\n') else {
            break; // cut off by a crash
        };
        let ok = if no == 1 {
            row == HEADER
        } else {
            parse_row(row, &mut out).is_some()
        };
        if !ok {
            return Err(format!("RECORDING_CORRUPT: line {no}"));
        }
    }
    let first = out.events.first().ok_or("TRADE_SOURCE_EMPTY")?.at;
    out.day = ist(first).ok_or("TRADE_SOURCE_DAYS")?.0;
    let mut last = 0;
    for e in &mut out.events {
        // The laptop's clock can be set back between two starts.
        e.at = e.at.max(last);
        last = e.at;
        if ist(e.at).map(|d| d.0) != Some(out.day) {
            return Err("TRADE_SOURCE_DAYS: one file must hold one day".into());
        }
    }
    Ok(out)
}

/// A recorded day as a source. Its clock never runs past a tick that has not
/// been handed out yet, so a fast replay takes the same steps as a slow one.
pub struct Recorded {
    events: std::iter::Peekable<std::vec::IntoIter<Event>>,
    list: Vec<Instrument>,
    before: Vec<Tick>,
    /// Candles from before a restart point, handed out first.
    early: Vec<Candle>,
    speed: Speed,
    start_ms: u64,
    started: Instant,
    now: u64,
}

impl Recorded {
    /// Moves the whole day to `day`; times of day stay as they were. Rows up to
    /// `after_ms` were handled before a restart.
    pub fn open(
        path: &Path,
        only: &[String],
        day: u64,
        speed: Speed,
        after_ms: u64,
    ) -> Result<Self, String> {
        let data = read_day(path)?;
        let shift = (i128::from(day) - i128::from(data.day)) * DAY_MS;
        let moved = |t: u64| u64::try_from(i128::from(t) + shift).unwrap_or(0);
        let wanted = |s: &String| only.is_empty() || only.contains(s);
        let list: Vec<_> = data.list.into_values().collect();
        let list: Vec<_> = list.into_iter().filter(|i| wanted(&i.symbol)).collect();
        if list.is_empty() {
            return Err("TRADE_SOURCE_EMPTY".into());
        }
        let (mut before, mut early) = (Vec::new(), Vec::new());
        let mut rest = Vec::new();
        for mut e in data.events {
            e.at = moved(e.at);
            let keep = match &mut e.item {
                Item::Feed(Ok(t)) => {
                    t.exchange_ts_ms = moved(t.exchange_ts_ms);
                    wanted(&t.symbol)
                }
                Item::Feed(Err(_)) => true,
                Item::Candle(c) => {
                    c.start_ms = moved(c.start_ms);
                    wanted(&c.symbol)
                }
            };
            if !keep {
                continue;
            }
            if e.at > after_ms {
                rest.push(e);
                continue;
            }
            match e.item {
                Item::Feed(Ok(t)) => before.push(Tick {
                    symbol: t.symbol,
                    price_paise: t.price_minor,
                    volume: t.volume,
                    ts_ms: t.exchange_ts_ms,
                }),
                Item::Feed(Err(_)) => {}
                Item::Candle(c) => early.push(c),
            }
        }
        let start_ms = after_ms.max(rest.first().map_or(0, |e| e.at));
        Ok(Self {
            events: rest.into_iter().peekable(),
            list,
            before,
            early,
            speed,
            start_ms,
            started: Instant::now(),
            now: start_ms,
        })
    }
}

impl TickInput for Recorded {
    fn poll(&mut self, wait_ms: u64) -> Option<Result<FeedTick, String>> {
        let due = self.events.peek()?.at;
        if let Speed::Times(n) = self.speed {
            let gone = self.started.elapsed().as_millis() as u64;
            let wall = self.start_ms.saturating_add(gone.saturating_mul(n));
            if wall < due {
                self.now = self.now.max(wall);
                let left = (due - wall).div_ceil(n.max(1));
                std::thread::sleep(Duration::from_millis(left.min(wait_ms)));
                return None;
            }
        }
        self.now = self.now.max(due);
        // `candles` takes these, at the clock just set.
        self.events
            .next_if(|e| matches!(e.item, Item::Feed(_)))
            .and_then(|e| match e.item {
                Item::Feed(got) => Some(got),
                Item::Candle(_) => None,
            })
    }
    fn candles(&mut self) -> Vec<Candle> {
        let mut out = std::mem::take(&mut self.early);
        let now = self.now;
        while let Some(e) = self
            .events
            .next_if(|e| e.at <= now && matches!(e.item, Item::Candle(_)))
        {
            if let Item::Candle(c) = e.item {
                out.push(c);
            }
        }
        out
    }
    fn instruments(&self) -> Vec<Instrument> {
        self.list.clone()
    }
    fn now_ms(&mut self) -> u64 {
        self.now
    }
    fn ended(&self) -> bool {
        self.events.len() == 0
    }
    fn history(&mut self) -> Vec<Tick> {
        std::mem::take(&mut self.before)
    }
}

// --------------------------------------------------------------- the list

/// What each recorded day holds, for a person to read.
pub fn summary(state_dir: &Path) -> String {
    let dir = state_dir.join(DIR);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == EXT))
        .collect();
    files.sort();
    if files.is_empty() {
        return format!("Abhi koi din record nahi hua. Jagah: {}\n", dir.display());
    }
    let mut out = String::new();
    for path in files {
        let day = match read_day(&path) {
            Ok(day) => day,
            Err(why) => {
                out += &format!("{}: padhi nahi gayi ({why})\n", path.display());
                continue;
            }
        };
        let mut per: BTreeMap<&str, u64> = day.list.keys().map(|s| (s.as_str(), 0)).collect();
        let (mut faults, mut last, mut quiet) = (0u64, None::<u64>, 0u64);
        for e in &day.events {
            match &e.item {
                Item::Candle(_) => {}
                Item::Feed(Ok(t)) => {
                    *per.entry(t.symbol.as_str()).or_default() += 1;
                    quiet = quiet.max(last.map_or(0, |l| e.at - l));
                    last = Some(e.at);
                }
                Item::Feed(Err(_)) => faults += 1,
            }
        }
        let at = |e: Option<&Event>| e.map_or("?".into(), |e| text::clock(e.at));
        out += &format!(
            "{}\n  {} tick, {} se {} tak. Engine {} baar shuru hua, data mein {} baar gadbad.\n  \
             Sabse lamba khaali waqt: {} second.\n  {}\n  Dobara chalao: nexus-paper-run replay {}\n",
            text::date(day.day),
            per.values().sum::<u64>(),
            at(day.events.first()),
            at(day.events.last()),
            day.starts,
            faults,
            quiet / 1_000,
            (per.iter().map(|(s, n)| format!("{s} {n}")))
                .collect::<Vec<_>>()
                .join(", "),
            path.display()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 20_810; // 23 Dec 2026
    const NINE_THIRTY: u64 = 1_797_998_400_000;

    fn instrument(symbol: &str) -> Instrument {
        Instrument {
            symbol: symbol.into(),
            tick_paise: 1,
            lot: 1,
            lower_circuit_paise: 900,
            upper_circuit_paise: 1_300,
        }
    }

    /// Hands out what it is told, at the times it is told.
    struct Script {
        items: VecDeque<(u64, Option<Result<FeedTick, String>>)>,
        now: u64,
    }

    impl TickInput for Script {
        fn poll(&mut self, _: u64) -> Option<Result<FeedTick, String>> {
            let (at, item) = self.items.pop_front()?;
            self.now = at;
            item
        }
        fn instruments(&self) -> Vec<Instrument> {
            vec![instrument("IDEA"), instrument("YESBANK")]
        }
        fn now_ms(&mut self) -> u64 {
            // Every look costs time, like a real clock.
            self.now += 1;
            self.now
        }
        fn ended(&self) -> bool {
            self.items.is_empty()
        }
    }

    fn tick(symbol: &str, price: u64, ts: u64) -> Option<Result<FeedTick, String>> {
        Some(Ok(FeedTick {
            symbol: symbol.into(),
            price_minor: price,
            volume: 7,
            exchange_ts_ms: ts,
        }))
    }

    fn script(items: Vec<(u64, Option<Result<FeedTick, String>>)>) -> Box<Script> {
        Box::new(Script {
            items: items.into(),
            now: 0,
        })
    }

    type Seen = Vec<(u64, Result<FeedTick, String>)>;

    /// Items with the clock the engine is given, as `server::drive` asks for it.
    fn drain(s: &mut dyn TickInput) -> Seen {
        let mut out = Vec::new();
        while !s.ended() {
            if let Some(item) = s.poll(0) {
                out.push((s.now_ms(), item));
            } else {
                s.now_ms();
            }
        }
        out
    }

    fn file(dir: &Path) -> PathBuf {
        dir.join(DIR).join("2026-12-23.nxday")
    }

    #[test]
    fn a_recorded_day_gives_the_same_ticks_at_the_same_clock() {
        let dir = tempfile::tempdir().unwrap();
        let t = NINE_THIRTY;
        let mut live = Recording::new(
            script(vec![
                (t, tick("IDEA", 1_080, t - 40)),
                (t + 10, None),
                (t + 900, tick("YESBANK", 1_199, t + 100)),
                (t + 901, tick("IDEA", 1_081, t - 60)), // late: older than the first
                (t + 950, Some(Err("UPSTOX_STALE".into()))),
                (t + 960, Some(Err("UPSTOX_STALE".into()))), // said once is enough
                (t + 5_000, tick("IDEA", 1_079, t + 4_900)),
            ]),
            dir.path(),
        );
        let mut seen = drain(&mut live);
        assert_eq!(seen.len(), 6);
        assert!(seen.remove(4).1.is_err());
        assert!(live.note().unwrap().starts_with("Recording chalu"));
        assert_eq!(live.note(), None);

        let path = file(dir.path());
        assert!(is_recording(&path));
        for speed in [Speed::Max, Speed::Times(1_000)] {
            let mut again = Recorded::open(&path, &[], DAY, speed, 0).unwrap();
            assert_eq!(again.instruments(), live.instruments());
            assert_eq!(drain(&mut again), seen, "{speed:?}");
        }
        // On another day only the date changes.
        let mut moved = Recorded::open(&path, &[], DAY + 2, Speed::Max, 0).unwrap();
        let moved = drain(&mut moved);
        assert!(moved
            .iter()
            .zip(&seen)
            .all(|(m, s)| m.0 == s.0 + 2 * 86_400_000));
        // Only one stock, and only what came after a restart point.
        let only = ["IDEA".to_string()];
        let mut part = Recorded::open(&path, &only, DAY, Speed::Max, seen[2].0).unwrap();
        assert_eq!(part.history().len(), 2);
        assert_eq!(drain(&mut part).len(), 2);
    }

    #[test]
    fn a_cut_row_is_dropped_and_a_second_start_goes_on_in_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let t = NINE_THIRTY;
        drain(&mut Recording::new(
            script(vec![(t, tick("IDEA", 1_080, t))]),
            dir.path(),
        ));
        let path = file(dir.path());
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"T,17979984").unwrap();
        assert_eq!(read_day(&path).unwrap().events.len(), 1);
        drain(&mut Recording::new(
            script(vec![(t + 500, tick("IDEA", 1_085, t + 500))]),
            dir.path(),
        ));
        let day = read_day(&path).unwrap();
        assert_eq!((day.events.len(), day.starts), (2, 2));
        let words = summary(dir.path());
        assert!(
            words.contains("23 Dec 2026\n  2 tick, 23 Dec 2026 09:30:00 IST"),
            "{words}"
        );
        assert!(words.contains("IDEA 2, YESBANK 0"), "{words}");
    }

    #[test]
    fn a_damaged_file_is_refused_with_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.nxday");
        let good = format!("{HEADER}\nS,{NINE_THIRTY}\nI,IDEA,1,1,900,1300\n");
        for (row, line) in [
            ("T,1797998400001,IDEA,10x,5,1797998400001", 4),
            ("T,1797998400001,OTHER,1080,5,1797998400001", 4),
            ("T,1797998400001,IDEA,1080,5", 4),
            ("I,IDEA,0,1,900,1300", 4),
            ("X,1", 4),
        ] {
            std::fs::write(&path, format!("{good}{row}\n")).unwrap();
            assert_eq!(
                read_day(&path).err().unwrap(),
                format!("RECORDING_CORRUPT: line {line}")
            );
        }
        let two = format!("{good}T,1797998400001,IDEA,1080,5,1\nT,1798084800001,IDEA,1080,5,1\n");
        std::fs::write(&path, two).unwrap();
        assert!(read_day(&path)
            .err()
            .unwrap()
            .starts_with("TRADE_SOURCE_DAYS"));
        std::fs::write(&path, good).unwrap();
        assert_eq!(read_day(&path).err().unwrap(), "TRADE_SOURCE_EMPTY");
    }

    #[test]
    fn when_the_recording_fails_the_ticks_still_come() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the directory should be.
        std::fs::write(dir.path().join(DIR), "x").unwrap();
        let t = NINE_THIRTY;
        let mut live = Recording::new(
            script(vec![
                (t, tick("IDEA", 1_080, t)),
                (t + 5, tick("IDEA", 1_081, t + 5)),
            ]),
            dir.path(),
        );
        assert_eq!(drain(&mut live).len(), 2);
        assert!(live.note().unwrap().starts_with("RECORDING RUK GAYI"));
        assert_eq!(live.note(), None);
    }

    #[test]
    fn a_new_date_starts_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let t = NINE_THIRTY;
        drain(&mut Recording::new(
            script(vec![
                (t, tick("IDEA", 1_080, t)),
                (t + 86_400_000, tick("IDEA", 1_081, t + 86_400_000)),
            ]),
            dir.path(),
        ));
        assert!(file(dir.path()).exists());
        let next = dir.path().join(DIR).join("2026-12-24.nxday");
        assert_eq!(read_day(&next).unwrap().events.len(), 1);
    }
}
