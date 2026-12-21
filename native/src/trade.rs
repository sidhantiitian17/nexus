//! TRADE-01/03: deterministic trade-execution core + journal.
//! TRADE-04: paper trading mode — asli jaisa order flow, nakli paisa.
//! Paper ki guarantee flag nahi, API ki banawat hai: `PaperBook::submit`
//! koi executor leta hi nahi, paper venue private hai, isliye paper
//! order ke paas asli venue tak jaane ka raasta hi nahi hai. Upar se
//! journal header + preview + receipt mode-bound hain aur paper journal
//! ka namespace (`*.paper.journal`) alag hai — paper/real confusion
//! har parat par refuse hota hai. Asli paisa/account/credential yahan
//! kahin nahi hai.
//!
//! Neev, asli broker nahi: order preview risk envelope se bandha hai,
//! submit client_order_id par idempotent hai (duplicate kabhi execute
//! nahi hota), UNKNOWN par resubmit kabhi nahi — sirf reconcile, aur
//! kill switch naye submits fail-closed rokta hai. Saara paisa integer
//! minor units (paise), price bhi integer — float kahin nahi, isliye
//! preview id aur notional har machine par byte-identical.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Side {
    Buy,
    Sell,
}

/// Book kis duniya ka hai. Preview, receipt aur journal header teeno
/// par stamp hota hai; cross-mode submit/open refuse hota hai.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TradeMode {
    Real,
    Paper,
    /// Local fixture demo: na asli paisa, na paper khata — sirf
    /// core semantics ka saboot. Demo output par REAL stamp
    /// kabhi nahi aana chahiye.
    Fixture,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub client_order_id: String,
    pub symbol: String,
    pub side: Side,
    pub qty: u64,
    /// Limit price, integer minor units per share. 0 = invalid (no market
    /// orders in v1: unbounded price = unbounded risk).
    pub limit_price_minor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskEnvelope {
    pub allowed_symbols: Vec<String>,
    pub max_notional_minor: u64,
    pub max_qty_per_order: u64,
    pub max_orders: u64,
    /// Max deviation of limit price from reference price, basis points.
    pub price_band_bps: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub mode: TradeMode,
    pub preview_id: String,
    pub order: Order,
    pub notional_minor: u64,
    pub reference_price_minor: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum OrderState {
    Filled,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub mode: TradeMode,
    pub client_order_id: String,
    pub state: OrderState,
    pub notional_minor: u64,
    pub duplicate: bool,
}

/// Paper account ki shuruaat: wahi risk envelope, nakli balance.
/// Journal header mein dono bandhe jaate hain — config badla toh
/// journal khulna refuse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperConfig {
    pub envelope: RiskEnvelope,
    pub starting_balance_minor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperPosition {
    pub symbol: String,
    pub qty: u64,
    /// UNKNOWN sell mein bandhe shares — dobara nahi bik sakte.
    pub reserved_qty: u64,
    pub cost_basis_minor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperAccount {
    pub mode: TradeMode,
    pub real_money: bool,
    pub starting_balance_minor: u64,
    pub cash_minor: u64,
    /// UNKNOWN buy mein bandha cash (limit notional).
    pub reserved_cash_minor: u64,
    pub realised_pnl_minor: i64,
    pub positions: Vec<PaperPosition>,
    pub committed_notional_minor: u64,
    pub killed: bool,
}

/// Har paper output par mode + realMoney stamp, taaki log/receipt
/// dekh kar bhi paper ko asli samajhne ki galti na ho.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperReceipt {
    pub mode: TradeMode,
    pub real_money: bool,
    pub receipt: Receipt,
    pub fill_price_minor: Option<u64>,
    pub reason: Option<String>,
    pub account: PaperAccount,
}

/// Venue abstraction. Local fixture implements this in tests/proofs;
/// a real broker adapter must honour client_order_id idempotency and
/// status query, or UNKNOWN can never reconcile safely.
pub trait Executor {
    fn submit(&mut self, order: &Order) -> OrderState;
    fn status(&mut self, client_order_id: &str) -> Option<OrderState>;
    /// Defence-in-depth pehchan: paper book sirf paper venue, real
    /// book kabhi paper venue nahi. Asli guarantee isse upar hai —
    /// `PaperBook` bahari executor leta hi nahi.
    fn is_paper_venue(&self) -> bool {
        false
    }
}

pub struct TradeBook {
    mode: TradeMode,
    envelope: RiskEnvelope,
    receipts: HashMap<String, Receipt>,
    /// Order + reference price har intent ke liye: paper accounting
    /// aur crash-recovery reconcile isi se banta hai.
    order_details: HashMap<String, (Order, u64)>,
    committed_notional_minor: u64,
    submitted_orders: u64,
    killed: bool,
    journal: Option<Journal>,
    paper: Option<PaperState>,
}

/// Nakli khata. Cash kabhi negative nahi: buy pehle available cash
/// (cash - reserved) se bandha hai, sell position se (short nahi).
struct PaperState {
    starting_balance_minor: u64,
    cash_minor: u64,
    reserved_cash_minor: u64,
    realised_pnl_minor: i64,
    positions: HashMap<String, PaperPositionState>,
}

#[derive(Default)]
struct PaperPositionState {
    qty: u64,
    reserved_qty: u64,
    cost_basis_minor: u64,
}

/// TRADE-03: append-only durable journal. INTENT is fsynced BEFORE
/// dispatch, RESULT after; crash between them recovers as UNKNOWN
/// (notional held, duplicate returns Unknown, reconcile probes —
/// resubmit never). Records are hash-chained; tamper or envelope
/// mismatch refuses to open. A torn (unparseable) final line is a
/// crash mid-append: that dispatch never happened (append precedes
/// it), so the tail is truncated and ignored. File is 0600,
/// symlinks refused.
/// TRADE-06: single-writer — open par exclusive flock (std
/// File::try_lock) replay se PEHLE liya jaata hai aur book ki
/// poori zindagi held rehta hai; dusra writer TRADE_JOURNAL_LOCKED
/// se refuse. Lock OS ke paas hai, file mein nahi: crash par
/// process ke saath lock bhi gaya, stale lock recovery ko kabhi
/// nahi rokta. Append se pehle path ki inode identity lock wali
/// file se milayi jaati hai — path replace ho gaya toh dispatch
/// band, intent ajnabi file mein kabhi nahi.
struct Journal {
    path: std::path::PathBuf,
    /// Held for the lock (and identity); appends reopen by path
    /// after proving the path still names this same file.
    lock_file: std::fs::File,
    seq: u64,
    last_hash: String,
    /// Set on any append failure: a partial write may have torn the
    /// tail, so this process must never append again (reopen to
    /// truncate the torn tail and resume).
    broken: bool,
}

fn journal_hash(prev: &str, record_without_hash: &serde_json::Value) -> String {
    let canonical = serde_json::to_string(record_without_hash).unwrap_or_default();
    let digest = ring::digest::digest(
        &ring::digest::SHA256,
        format!("{prev}:{canonical}").as_bytes(),
    );
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

impl Drop for Journal {
    fn drop(&mut self) {
        // Release the flock on the open file description immediately so a
        // concurrent fork()..exec() in another thread cannot briefly hold
        // the lock alive after lock_file closes. Process crashes still
        // release the lock automatically when the kernel closes all fds.
        let _ = self.lock_file.unlock();
    }
}

impl Journal {
    fn append(&mut self, mut record: serde_json::Value) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::MetadataExt;
        if self.broken {
            return Err("TRADE_JOURNAL_IO".into());
        }
        // Path ab bhi wahi file hai jo lock ki thi? Replace/rename
        // ho gaya toh ruk jao: intent kisi aur file mein gaya toh
        // recovery use dekhegi hi nahi aur duplicate bhej sakti hai.
        let same_file = match (std::fs::metadata(&self.path), self.lock_file.metadata()) {
            (Ok(at_path), Ok(locked)) => {
                at_path.dev() == locked.dev() && at_path.ino() == locked.ino()
            }
            _ => false,
        };
        if !same_file {
            self.broken = true;
            return Err("TRADE_JOURNAL_IO".into());
        }
        self.seq += 1;
        record["seq"] = serde_json::json!(self.seq);
        record["prev"] = serde_json::json!(self.last_hash);
        let hash = journal_hash(&self.last_hash, &record);
        record["hash"] = serde_json::json!(hash);
        let line = serde_json::to_string(&record).map_err(|_| "TRADE_JOURNAL_IO")?;
        let written = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.path)
            .and_then(|mut file| {
                file.write_all(line.as_bytes())
                    .and_then(|_| file.write_all(b"\n"))
                    .and_then(|_| file.sync_all())
            });
        if written.is_err() {
            self.broken = true;
            return Err("TRADE_JOURNAL_IO".into());
        }
        self.last_hash = hash;
        Ok(())
    }
}

impl TradeBook {
    pub fn new(envelope: RiskEnvelope) -> Self {
        Self {
            mode: TradeMode::Real,
            envelope,
            receipts: HashMap::new(),
            order_details: HashMap::new(),
            committed_notional_minor: 0,
            submitted_orders: 0,
            killed: false,
            journal: None,
            paper: None,
        }
    }

    /// Fixture book: `trade demo` ke liye. Receipt/preview par
    /// FIXTURE stamp, aur venue bhi fixture/paper hi chalega —
    /// asli venue par fixture book kabhi dispatch nahi karega.
    pub fn new_fixture(envelope: RiskEnvelope) -> Self {
        let mut book = Self::new(envelope);
        book.mode = TradeMode::Fixture;
        book
    }

    fn new_paper(config: PaperConfig) -> Result<Self, String> {
        // Balance/envelope itne bade nahi ki cash/P&L arithmetic
        // overflow ke paas pahunche; nakli paisa hai, seema saaf hai.
        let cap = (i64::MAX as u64) / 4;
        if config.starting_balance_minor == 0 || config.starting_balance_minor > cap {
            return Err("TRADE_PAPER_BAD_BALANCE".into());
        }
        if config.envelope.max_notional_minor > cap {
            return Err("TRADE_PAPER_BAD_CONFIG".into());
        }
        let mut book = Self::new(config.envelope);
        book.mode = TradeMode::Paper;
        book.paper = Some(PaperState {
            starting_balance_minor: config.starting_balance_minor,
            cash_minor: config.starting_balance_minor,
            reserved_cash_minor: 0,
            realised_pnl_minor: 0,
            positions: HashMap::new(),
        });
        Ok(book)
    }

    /// Open (or create) a journaled book and replay the journal.
    /// Fail-closed: corrupt chain, envelope mismatch, loose
    /// permissions or a symlink all refuse — a book that cannot
    /// prove its history must not trade.
    pub fn open_journaled(envelope: RiskEnvelope, path: &std::path::Path) -> Result<Self, String> {
        // Namespace parat: paper journal real book se khulega hi nahi,
        // header padhne se pehle hi refuse.
        if is_paper_journal_path(path) {
            return Err("TRADE_JOURNAL_MODE_MISMATCH".into());
        }
        Self::open_journaled_inner(Self::new(envelope), path)
    }

    fn open_paper_journaled(config: PaperConfig, path: &std::path::Path) -> Result<Self, String> {
        if !is_paper_journal_path(path) {
            return Err("TRADE_PAPER_JOURNAL_NAMESPACE".into());
        }
        Self::open_journaled_inner(Self::new_paper(config)?, path)
    }

    fn open_journaled_inner(mut book: Self, path: &std::path::Path) -> Result<Self, String> {
        use std::io::{Read, Seek, SeekFrom};
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
        if let Ok(md) = std::fs::symlink_metadata(path) {
            if md.file_type().is_symlink() {
                return Err("TRADE_JOURNAL_SYMLINK".into());
            }
            if md.permissions().mode() & 0o077 != 0 {
                return Err("TRADE_JOURNAL_PERMS".into());
            }
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|_| "TRADE_JOURNAL_IO")?;
            }
        }
        // TRADE-06: ek hi open se create-or-open, phir replay se
        // pehle exclusive lock. O_NOFOLLOW symlink race ko bhi
        // band karta hai (pre-check ke baad swap hua toh ELOOP).
        let mut lock_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| {
                if e.raw_os_error() == Some(libc::ELOOP) {
                    "TRADE_JOURNAL_SYMLINK".to_string()
                } else {
                    "TRADE_JOURNAL_IO".to_string()
                }
            })?;
        // Same bounded wait as strategy.rs: a forked child briefly shares
        // the flock until exec; a live writer is still refused.
        let mut tries = 0u32;
        loop {
            match lock_file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if tries < 20 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err("TRADE_JOURNAL_LOCKED".into());
                }
                Err(std::fs::TryLockError::Error(_)) => {
                    return Err("TRADE_JOURNAL_IO".into());
                }
            }
        }
        // Lock ke baad dobara jaanch: perms loose hue hon ya path
        // kisi aur file ko dikha raha ho toh ye journal hamara
        // nahi hai — fail-closed, kuch likha nahi gaya.
        let locked_md = lock_file.metadata().map_err(|_| "TRADE_JOURNAL_IO")?;
        if !locked_md.is_file() {
            return Err("TRADE_JOURNAL_IO".into());
        }
        if locked_md.permissions().mode() & 0o077 != 0 {
            return Err("TRADE_JOURNAL_PERMS".into());
        }
        match std::fs::metadata(path) {
            Ok(at_path) if at_path.dev() == locked_md.dev() && at_path.ino() == locked_md.ino() => {
            }
            _ => return Err("TRADE_JOURNAL_IO".into()),
        }
        if locked_md.len() == 0 {
            // Naya journal (ya create ke turant baad crash — header
            // kabhi likha hi nahi, koi dispatch ho hi nahi sakta tha).
            lock_file.sync_all().map_err(|_| "TRADE_JOURNAL_IO")?;
            book.journal = Some(Journal {
                path: path.to_path_buf(),
                lock_file,
                seq: 0,
                last_hash: "0".repeat(64),
                broken: false,
            });
            let mut header = serde_json::json!({
                "kind": "header", "version": 1, "mode": book.mode,
                "envelope": serde_json::to_value(&book.envelope).map_err(|_| "TRADE_JOURNAL_IO")?,
            });
            if let Some(paper) = &book.paper {
                header["startingBalanceMinor"] = serde_json::json!(paper.starting_balance_minor);
            }
            book.journal.as_mut().unwrap().append(header)?;
            return Ok(book);
        }
        // Replay lock wali file se hi padho, path se nahi.
        lock_file
            .seek(SeekFrom::Start(0))
            .map_err(|_| "TRADE_JOURNAL_IO")?;
        let mut raw = Vec::new();
        lock_file
            .read_to_end(&mut raw)
            .map_err(|_| "TRADE_JOURNAL_IO")?;
        let text = String::from_utf8(raw).map_err(|_| "TRADE_JOURNAL_CORRUPT")?;
        let mut prev = "0".repeat(64);
        let mut seq = 0u64;
        let mut valid_bytes = 0usize;
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        for (i, chunk) in lines.iter().enumerate() {
            let line = chunk.trim_end_matches('\n');
            if line.is_empty() {
                valid_bytes += chunk.len();
                continue;
            }
            let record: serde_json::Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(_) if i == lines.len() - 1 => break, // torn tail
                Err(_) => return Err("TRADE_JOURNAL_CORRUPT".into()),
            };
            let hash = record["hash"].as_str().ok_or("TRADE_JOURNAL_CORRUPT")?;
            let mut unsigned = record.clone();
            unsigned
                .as_object_mut()
                .ok_or("TRADE_JOURNAL_CORRUPT")?
                .remove("hash");
            if record["prev"].as_str() != Some(prev.as_str())
                || record["seq"].as_u64() != Some(seq + 1)
                || journal_hash(&prev, &unsigned) != hash
            {
                return Err("TRADE_JOURNAL_CORRUPT".into());
            }
            seq += 1;
            prev = hash.to_string();
            valid_bytes += chunk.len();
            book.replay(&record)?;
        }
        if seq == 0 {
            return Err("TRADE_JOURNAL_CORRUPT".into());
        }
        if valid_bytes < text.len() {
            // Drop the torn tail so the next append starts clean.
            lock_file
                .set_len(valid_bytes as u64)
                .and_then(|_| lock_file.sync_all())
                .map_err(|_| "TRADE_JOURNAL_IO")?;
        }
        book.journal = Some(Journal {
            path: path.to_path_buf(),
            lock_file,
            seq,
            last_hash: prev,
            broken: false,
        });
        Ok(book)
    }

    fn replay(&mut self, record: &serde_json::Value) -> Result<(), String> {
        let corrupt = || "TRADE_JOURNAL_CORRUPT".to_string();
        match record["kind"].as_str() {
            Some("header") => {
                if record["seq"].as_u64() != Some(1) {
                    return Err(corrupt());
                }
                // Mode binding: header ka mode book ke mode se alag hai
                // toh refuse, file ka naam kuch bhi ho. Mode absent =
                // TRADE-03 ka purana journal, woh hamesha REAL tha.
                let stored_mode: TradeMode = if record["mode"].is_null() {
                    TradeMode::Real
                } else {
                    serde_json::from_value(record["mode"].clone()).map_err(|_| corrupt())?
                };
                if stored_mode != self.mode {
                    return Err("TRADE_JOURNAL_MODE_MISMATCH".into());
                }
                let stored: RiskEnvelope =
                    serde_json::from_value(record["envelope"].clone()).map_err(|_| corrupt())?;
                if let Some(paper) = &self.paper {
                    let balance = record["startingBalanceMinor"]
                        .as_u64()
                        .ok_or_else(corrupt)?;
                    if stored != self.envelope || balance != paper.starting_balance_minor {
                        return Err("TRADE_PAPER_CONFIG_MISMATCH".into());
                    }
                } else if stored != self.envelope {
                    return Err("TRADE_JOURNAL_ENVELOPE_MISMATCH".into());
                }
            }
            Some("intent") => {
                // Intent par bhi mode stamp: paper journal mein real
                // intent ghus hi nahi sakta (hash chain ke upar ek
                // aur parat). Purane real journal mein stamp absent.
                if !record["mode"].is_null() {
                    let m: TradeMode =
                        serde_json::from_value(record["mode"].clone()).map_err(|_| corrupt())?;
                    if m != self.mode {
                        return Err("TRADE_JOURNAL_MODE_MISMATCH".into());
                    }
                } else if self.mode == TradeMode::Paper {
                    return Err("TRADE_JOURNAL_MODE_MISMATCH".into());
                }
                let order: Order =
                    serde_json::from_value(record["order"].clone()).map_err(|_| corrupt())?;
                let notional = record["notionalMinor"].as_u64().ok_or_else(corrupt)?;
                let reference = record["referencePriceMinor"]
                    .as_u64()
                    .unwrap_or(order.limit_price_minor);
                if self.receipts.contains_key(&order.client_order_id) {
                    return Err(corrupt());
                }
                self.committed_notional_minor = self
                    .committed_notional_minor
                    .checked_add(notional)
                    .ok_or_else(corrupt)?;
                self.submitted_orders += 1;
                self.paper_reserve(&order, notional);
                self.order_details
                    .insert(order.client_order_id.clone(), (order.clone(), reference));
                // No RESULT yet = UNKNOWN until proven otherwise.
                self.receipts.insert(
                    order.client_order_id.clone(),
                    Receipt {
                        mode: self.mode,
                        client_order_id: order.client_order_id,
                        state: OrderState::Unknown,
                        notional_minor: notional,
                        duplicate: false,
                    },
                );
            }
            Some("result") | Some("reconciled") => {
                let id = record["clientOrderId"].as_str().ok_or_else(corrupt)?;
                let state: OrderState =
                    serde_json::from_value(record["state"].clone()).map_err(|_| corrupt())?;
                let (order, reference) = self.order_details.get(id).cloned().ok_or_else(corrupt)?;
                let receipt = self.receipts.get_mut(id).ok_or_else(corrupt)?;
                if receipt.state != OrderState::Unknown {
                    return Err(corrupt());
                }
                if state == OrderState::Rejected {
                    self.committed_notional_minor -= receipt.notional_minor;
                }
                receipt.state = state;
                self.paper_settle(&order, reference, state);
            }
            Some("kill") => self.killed = true,
            _ => return Err(corrupt()),
        }
        Ok(())
    }

    pub fn receipt_state(&self, client_order_id: &str) -> Option<OrderState> {
        self.receipts.get(client_order_id).map(|r| r.state)
    }

    fn journal_append(&mut self, record: serde_json::Value) -> Result<(), String> {
        match &mut self.journal {
            Some(j) => j.append(record),
            None => Ok(()),
        }
    }

    pub fn kill(&mut self) -> Result<(), String> {
        // Kill in memory even if the journal write fails; report the
        // failure so the operator knows it may not survive restart.
        let result = self.journal_append(serde_json::json!({"kind": "kill"}));
        self.killed = true;
        result
    }
    pub fn is_killed(&self) -> bool {
        self.killed
    }
    pub fn committed_notional_minor(&self) -> u64 {
        self.committed_notional_minor
    }

    /// UNKNOWN hote hue paisa/shares bandhe rahen: buy ka limit
    /// notional reserved cash, sell ke shares reserved qty.
    fn paper_reserve(&mut self, order: &Order, notional: u64) {
        if let Some(paper) = &mut self.paper {
            match order.side {
                Side::Buy => paper.reserved_cash_minor += notional,
                Side::Sell => {
                    paper
                        .positions
                        .entry(order.symbol.clone())
                        .or_default()
                        .reserved_qty += order.qty;
                }
            }
        }
    }

    /// UNKNOWN se Filled/Rejected ka ek hi raasta — live submit,
    /// reconcile aur journal replay teeno yahi chalate hain, isliye
    /// recovery ke baad khata bilkul wahi banta hai jo live tha.
    /// Fill price reference price hai (marketable limit par price
    /// improvement, limit se kharab kabhi nahi).
    fn paper_settle(&mut self, order: &Order, reference_price_minor: u64, state: OrderState) {
        let Some(paper) = &mut self.paper else { return };
        let limit_notional = order.qty.saturating_mul(order.limit_price_minor);
        let fill_notional = order.qty.saturating_mul(reference_price_minor);
        match (order.side, state) {
            (Side::Buy, OrderState::Filled) => {
                paper.reserved_cash_minor -= limit_notional;
                paper.cash_minor -= fill_notional;
                let pos = paper.positions.entry(order.symbol.clone()).or_default();
                pos.qty += order.qty;
                pos.cost_basis_minor += fill_notional;
            }
            (Side::Buy, OrderState::Rejected) => {
                paper.reserved_cash_minor -= limit_notional;
            }
            (Side::Sell, OrderState::Filled) => {
                paper.cash_minor = paper.cash_minor.saturating_add(fill_notional);
                if let Some(pos) = paper.positions.get_mut(&order.symbol) {
                    pos.reserved_qty -= order.qty;
                    // Cost basis proportionally ghate; poora becha toh
                    // poora cost nikle, dust kabhi na bache.
                    let cost_removed = if order.qty >= pos.qty {
                        pos.cost_basis_minor
                    } else {
                        (pos.cost_basis_minor as u128 * order.qty as u128 / pos.qty as u128) as u64
                    };
                    pos.qty -= order.qty;
                    pos.cost_basis_minor -= cost_removed;
                    paper.realised_pnl_minor = paper
                        .realised_pnl_minor
                        .saturating_add(fill_notional as i64 - cost_removed as i64);
                    if pos.qty == 0 && pos.reserved_qty == 0 {
                        paper.positions.remove(&order.symbol);
                    }
                }
            }
            (Side::Sell, OrderState::Rejected) => {
                if let Some(pos) = paper.positions.get_mut(&order.symbol) {
                    pos.reserved_qty -= order.qty;
                    if pos.qty == 0 && pos.reserved_qty == 0 {
                        paper.positions.remove(&order.symbol);
                    }
                }
            }
            (_, OrderState::Unknown) => {}
        }
    }

    fn validate(&self, order: &Order, reference_price_minor: u64, now: u64) -> Result<u64, String> {
        if order.client_order_id.is_empty() || order.client_order_id.len() > 64 {
            return Err("TRADE_BAD_ORDER_ID".into());
        }
        if now > self.envelope.expires_at {
            return Err("TRADE_ENVELOPE_EXPIRED".into());
        }
        if !self
            .envelope
            .allowed_symbols
            .iter()
            .any(|s| s == &order.symbol)
        {
            return Err("TRADE_SYMBOL_NOT_ALLOWED".into());
        }
        if order.qty == 0 || order.qty > self.envelope.max_qty_per_order {
            return Err("TRADE_QTY_CAP".into());
        }
        if order.limit_price_minor == 0 || reference_price_minor == 0 {
            return Err("TRADE_NO_LIMIT_PRICE".into());
        }
        // Price band in integer bps: |limit-ref| * 10000 <= ref * band.
        let diff = order.limit_price_minor.abs_diff(reference_price_minor) as u128;
        if diff * 10_000 > reference_price_minor as u128 * self.envelope.price_band_bps as u128 {
            return Err("TRADE_PRICE_BAND".into());
        }
        let notional = order
            .qty
            .checked_mul(order.limit_price_minor)
            .ok_or("TRADE_NOTIONAL_OVERFLOW")?;
        // Cumulative caps sirf exposure badhaane (buy) par hain.
        // Sell/exit risk ghataata hai — cap use kabhi block nahi
        // karega, warna crash mein position phans jaayegi (gym
        // blind-driver finding, 2026-12-19). Sell par symbol, qty,
        // price-band, expiry aur paper position checks phir bhi hain.
        if order.side == Side::Buy
            && self.committed_notional_minor.saturating_add(notional)
                > self.envelope.max_notional_minor
        {
            return Err("TRADE_NOTIONAL_CAP".into());
        }
        if order.side == Side::Buy && self.submitted_orders >= self.envelope.max_orders {
            return Err("TRADE_ORDER_COUNT_CAP".into());
        }
        if let Some(paper) = &self.paper {
            match order.side {
                // Worst case limit notional reserved hoga, isliye
                // available cash (cash - reserved) usse bada chahiye.
                Side::Buy
                    if notional > paper.cash_minor.saturating_sub(paper.reserved_cash_minor) =>
                {
                    return Err("TRADE_PAPER_INSUFFICIENT_CASH".into());
                }
                Side::Sell => {
                    let free = paper
                        .positions
                        .get(&order.symbol)
                        .map(|pos| pos.qty.saturating_sub(pos.reserved_qty))
                        .unwrap_or(0);
                    if order.qty > free {
                        return Err("TRADE_PAPER_INSUFFICIENT_POSITION".into());
                    }
                }
                Side::Buy => {}
            }
        }
        Ok(notional)
    }

    pub fn preview(
        &self,
        order: &Order,
        reference_price_minor: u64,
        now: u64,
    ) -> Result<Preview, String> {
        let notional_minor = self.validate(order, reference_price_minor, now)?;
        let canonical =
            serde_json::to_string(&(self.mode, order, reference_price_minor, notional_minor))
                .unwrap_or_default();
        let digest = ring::digest::digest(&ring::digest::SHA256, canonical.as_bytes());
        let preview_id = digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()[..16]
            .to_string();
        Ok(Preview {
            mode: self.mode,
            preview_id,
            order: order.clone(),
            notional_minor,
            reference_price_minor,
        })
    }

    pub fn submit<E: Executor>(
        &mut self,
        preview: &Preview,
        now: u64,
        executor: &mut E,
    ) -> Result<Receipt, String> {
        // Mode confusion sabse pehle refuse: paper preview real book
        // mein, real preview paper book mein — venue tak baat jaati
        // hi nahi. Venue pehchan bhi yahin bandhi hai.
        if preview.mode != self.mode {
            return Err("TRADE_MODE_MISMATCH".into());
        }
        match (self.mode, executor.is_paper_venue()) {
            (TradeMode::Paper, false) => return Err("TRADE_PAPER_BOOK_REAL_VENUE".into()),
            (TradeMode::Fixture, false) => return Err("TRADE_FIXTURE_BOOK_REAL_VENUE".into()),
            (TradeMode::Real, true) => return Err("TRADE_REAL_BOOK_PAPER_VENUE".into()),
            _ => {}
        }
        // Idempotency first: a known client_order_id never re-executes,
        // even after kill/expiry — the venue already has it.
        if let Some(existing) = self.receipts.get(&preview.order.client_order_id) {
            let mut r = existing.clone();
            r.duplicate = true;
            return Ok(r);
        }
        if self.killed {
            return Err("TRADE_KILL_SWITCH".into());
        }
        // Re-validate at dispatch: envelope state may have moved since
        // preview (other orders filled, expiry passed).
        let notional = self.validate(&preview.order, preview.reference_price_minor, now)?;
        if notional != preview.notional_minor {
            return Err("TRADE_PREVIEW_MISMATCH".into());
        }
        // Durable INTENT before dispatch: if this fsync fails, the
        // order is NOT sent. Crash after dispatch but before RESULT
        // recovers as UNKNOWN — never a blind resubmit.
        self.journal_append(serde_json::json!({
            "kind": "intent", "mode": self.mode,
            "order": serde_json::to_value(&preview.order).map_err(|_| "TRADE_JOURNAL_IO")?,
            "notionalMinor": notional,
            "referencePriceMinor": preview.reference_price_minor,
        }))?;
        // Commit before dispatch: Unknown still holds notional until
        // reconcile proves Rejected. Fail-closed on money.
        self.committed_notional_minor += notional;
        self.submitted_orders += 1;
        self.paper_reserve(&preview.order, notional);
        self.order_details.insert(
            preview.order.client_order_id.clone(),
            (preview.order.clone(), preview.reference_price_minor),
        );
        let dispatched = executor.submit(&preview.order);
        // If RESULT cannot be journaled, report UNKNOWN: the venue
        // may have filled, and recovery will agree. Returning an
        // error here could tempt a retry under a new id.
        let state = match self.journal_append(serde_json::json!({
            "kind": "result",
            "clientOrderId": preview.order.client_order_id,
            "state": dispatched,
        })) {
            Ok(()) => dispatched,
            Err(_) => OrderState::Unknown,
        };
        if state == OrderState::Rejected {
            self.committed_notional_minor -= notional;
        }
        // Settle sirf journaled state par: RESULT na likha gaya toh
        // state UNKNOWN hai, reservation bandha rahega, reconcile
        // baad mein wahi settle karega jo recovery karegi.
        self.paper_settle(&preview.order, preview.reference_price_minor, state);
        let receipt = Receipt {
            mode: self.mode,
            client_order_id: preview.order.client_order_id.clone(),
            state,
            notional_minor: notional,
            duplicate: false,
        };
        self.receipts
            .insert(receipt.client_order_id.clone(), receipt.clone());
        Ok(receipt)
    }

    pub fn reconcile<E: Executor>(
        &mut self,
        client_order_id: &str,
        executor: &mut E,
    ) -> Result<Receipt, String> {
        match (self.mode, executor.is_paper_venue()) {
            (TradeMode::Paper, false) => return Err("TRADE_PAPER_BOOK_REAL_VENUE".into()),
            (TradeMode::Fixture, false) => return Err("TRADE_FIXTURE_BOOK_REAL_VENUE".into()),
            (TradeMode::Real, true) => return Err("TRADE_REAL_BOOK_PAPER_VENUE".into()),
            _ => {}
        }
        let existing = self
            .receipts
            .get(client_order_id)
            .cloned()
            .ok_or("TRADE_UNKNOWN_ORDER")?;
        if existing.state != OrderState::Unknown {
            return Ok(existing);
        }
        // Probe only. No probe answer = stay Unknown, never resubmit.
        match executor.status(client_order_id) {
            Some(state @ (OrderState::Filled | OrderState::Rejected)) => {
                // Journal first: if the write fails, stay UNKNOWN in
                // memory too, so memory and recovery never disagree.
                if self
                    .journal_append(serde_json::json!({
                        "kind": "reconciled",
                        "clientOrderId": client_order_id,
                        "state": state,
                    }))
                    .is_err()
                {
                    return Ok(existing);
                }
                if state == OrderState::Rejected {
                    self.committed_notional_minor -= existing.notional_minor;
                }
                if let Some((order, reference)) = self.order_details.get(client_order_id).cloned() {
                    self.paper_settle(&order, reference, state);
                }
                let mut r = existing;
                r.state = state;
                self.receipts.insert(client_order_id.into(), r.clone());
                Ok(r)
            }
            _ => Ok(existing),
        }
    }
}

/// Paper journal ka namespace: file naam `*.paper.journal` hona hi
/// chahiye. Naam badal do toh header mode binding pakadta hai; dono
/// paratein milkar cross-open namumkin banati hain.
fn is_paper_journal_path(path: &std::path::Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().ends_with(".paper.journal"))
        .unwrap_or(false)
}

/// Paper market ka ekmatra niyam, deterministic: marketable limit
/// reference price par fill (buy: ref <= limit, sell: ref >= limit),
/// warna REJECTED — v1 mein resting order book nahi hai, isliye
/// jhootha fill kabhi nahi. Deterministic hone se crash ke baad
/// reconcile journal ke intent se hi jawab bana leta hai.
fn paper_outcome(order: &Order, reference_price_minor: u64) -> (OrderState, Option<u64>) {
    let marketable = match order.side {
        Side::Buy => reference_price_minor <= order.limit_price_minor,
        Side::Sell => reference_price_minor >= order.limit_price_minor,
    };
    if marketable {
        (OrderState::Filled, Some(reference_price_minor))
    } else {
        (OrderState::Rejected, None)
    }
}

/// Nakli venue. Private hai, koi network/file/process code ismein
/// hai hi nahi — sirf HashMap aur upar wala niyam. Bahar se koi ise
/// bana bhi nahi sakta aur `PaperBook` ke andar se nikal bhi nahi
/// sakta, isliye paper order ka asli venue tak raasta API mein
/// maujood hi nahi hai.
struct PaperVenue {
    submits: usize,
    lose_next_ack: bool,
    pending_reference_minor: Option<u64>,
    known: HashMap<String, (Order, u64)>,
}
impl PaperVenue {
    fn new() -> Self {
        Self {
            submits: 0,
            lose_next_ack: false,
            pending_reference_minor: None,
            known: HashMap::new(),
        }
    }
}
impl Executor for PaperVenue {
    fn submit(&mut self, order: &Order) -> OrderState {
        self.submits += 1;
        let reference = self
            .pending_reference_minor
            .take()
            .unwrap_or(order.limit_price_minor);
        self.known
            .insert(order.client_order_id.clone(), (order.clone(), reference));
        if self.lose_next_ack {
            self.lose_next_ack = false;
            return OrderState::Unknown; // ack khoya, venue par asal haal known mein hai
        }
        paper_outcome(order, reference).0
    }
    fn status(&mut self, client_order_id: &str) -> Option<OrderState> {
        self.known
            .get(client_order_id)
            .map(|(order, reference)| paper_outcome(order, *reference).0)
    }
    fn is_paper_venue(&self) -> bool {
        true
    }
}

/// TRADE-04 paper trading book. Asli jaisa poora flow — preview,
/// risk envelope, idempotent submit, UNKNOWN par reconcile, kill
/// switch, hash-chained journal — lekin paisa nakli aur venue
/// andar band. `submit`/`reconcile` koi executor lete hi nahi:
/// yahi structural guarantee hai, koi flag nahi jo galti se
/// ulta ho jaye.
pub struct PaperBook {
    book: TradeBook,
    venue: PaperVenue,
}
impl PaperBook {
    pub fn new(config: PaperConfig) -> Result<Self, String> {
        Ok(Self {
            book: TradeBook::new_paper(config)?,
            venue: PaperVenue::new(),
        })
    }

    /// Journaled paper book: path `*.paper.journal`, header mein
    /// mode + envelope + starting balance bandhe. Replay se cash,
    /// positions, reservations, kill — sab wapas.
    pub fn open_journaled(config: PaperConfig, path: &std::path::Path) -> Result<Self, String> {
        let book = TradeBook::open_paper_journaled(config, path)?;
        let mut venue = PaperVenue::new();
        // Recovery reconcile ke liye venue ko journal ke intents
        // seed karo; outcome deterministic hai isliye jawab wahi
        // hoga jo crash se pehle hota. Dispatch kabhi nahi hota.
        venue.known = book.order_details.clone();
        Ok(Self { book, venue })
    }

    pub fn preview(
        &self,
        order: &Order,
        reference_price_minor: u64,
        now: u64,
    ) -> Result<Preview, String> {
        self.book.preview(order, reference_price_minor, now)
    }

    pub fn submit(&mut self, preview: &Preview, now: u64) -> Result<PaperReceipt, String> {
        self.venue.pending_reference_minor = Some(preview.reference_price_minor);
        let receipt = self.book.submit(preview, now, &mut self.venue)?;
        Ok(self.paper_receipt(receipt))
    }

    pub fn reconcile(&mut self, client_order_id: &str) -> Result<PaperReceipt, String> {
        let receipt = self.book.reconcile(client_order_id, &mut self.venue)?;
        Ok(self.paper_receipt(receipt))
    }

    pub fn kill(&mut self) -> Result<(), String> {
        self.book.kill()
    }
    pub fn is_killed(&self) -> bool {
        self.book.is_killed()
    }
    pub fn receipt_state(&self, client_order_id: &str) -> Option<OrderState> {
        self.book.receipt_state(client_order_id)
    }

    pub fn account(&self) -> PaperAccount {
        let paper = self.book.paper.as_ref().expect("paper book");
        let mut positions: Vec<PaperPosition> = paper
            .positions
            .iter()
            .filter(|(_, pos)| pos.qty > 0 || pos.reserved_qty > 0)
            .map(|(symbol, pos)| PaperPosition {
                symbol: symbol.clone(),
                qty: pos.qty,
                reserved_qty: pos.reserved_qty,
                cost_basis_minor: pos.cost_basis_minor,
            })
            .collect();
        positions.sort_by(|a, b| a.symbol.cmp(&b.symbol));
        PaperAccount {
            mode: TradeMode::Paper,
            real_money: false,
            starting_balance_minor: paper.starting_balance_minor,
            cash_minor: paper.cash_minor,
            reserved_cash_minor: paper.reserved_cash_minor,
            realised_pnl_minor: paper.realised_pnl_minor,
            positions,
            committed_notional_minor: self.book.committed_notional_minor(),
            killed: self.book.is_killed(),
        }
    }

    fn paper_receipt(&self, receipt: Receipt) -> PaperReceipt {
        let (fill_price_minor, reason) = match (
            receipt.state,
            self.book.order_details.get(&receipt.client_order_id),
        ) {
            (OrderState::Filled, Some((_, reference))) => (Some(*reference), None),
            (OrderState::Rejected, Some((order, reference)))
                if paper_outcome(order, *reference).0 == OrderState::Rejected =>
            {
                (None, Some("PAPER_LIMIT_NOT_MARKETABLE".to_string()))
            }
            _ => (None, None),
        };
        PaperReceipt {
            mode: TradeMode::Paper,
            real_money: false,
            receipt,
            fill_price_minor,
            reason,
            account: self.account(),
        }
    }
}

/// Local fixture venue for `nexus trade demo`: first submit ack is lost
/// (Unknown, venue actually filled), rest fill instantly. No real
/// broker, no real money — this proves the core semantics end to end.
struct DemoVenue {
    submits: usize,
    venue: HashMap<String, OrderState>,
}
impl Executor for DemoVenue {
    fn submit(&mut self, order: &Order) -> OrderState {
        self.submits += 1;
        self.venue
            .insert(order.client_order_id.clone(), OrderState::Filled);
        if self.submits == 1 {
            OrderState::Unknown
        } else {
            OrderState::Filled
        }
    }
    fn status(&mut self, client_order_id: &str) -> Option<OrderState> {
        self.venue.get(client_order_id).copied()
    }
    fn is_paper_venue(&self) -> bool {
        true // local fixture hai, asli venue nahi
    }
}

/// TRADE-03 cross-process proof fixture: venue state in a JSON file
/// so a second process can prove recovery never resubmits. Local
/// fixture only — no broker, no real money.
struct FileVenue {
    path: std::path::PathBuf,
    submits: usize,
    venue: HashMap<String, OrderState>,
}
impl FileVenue {
    fn load(path: &std::path::Path) -> Self {
        let (submits, venue) = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .map(|v| {
                let venue = v["venue"]
                    .as_object()
                    .map(|o| {
                        o.iter()
                            .filter_map(|(k, s)| {
                                serde_json::from_value(s.clone())
                                    .ok()
                                    .map(|st| (k.clone(), st))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                (v["submits"].as_u64().unwrap_or(0) as usize, venue)
            })
            .unwrap_or_default();
        Self {
            path: path.to_path_buf(),
            submits,
            venue,
        }
    }
    fn save(&self) {
        let _ = std::fs::write(
            &self.path,
            serde_json::json!({"submits": self.submits, "venue": self.venue}).to_string(),
        );
    }
}
impl Executor for FileVenue {
    fn submit(&mut self, order: &Order) -> OrderState {
        self.submits += 1;
        self.venue
            .insert(order.client_order_id.clone(), OrderState::Filled);
        self.save();
        OrderState::Unknown // ack lost; venue actually filled
    }
    fn status(&mut self, client_order_id: &str) -> Option<OrderState> {
        self.venue.get(client_order_id).copied()
    }
}

fn journal_demo_envelope() -> RiskEnvelope {
    RiskEnvelope {
        allowed_symbols: vec!["RELIANCE".into()],
        max_notional_minor: 1_000_000,
        max_qty_per_order: 100,
        max_orders: 3,
        price_band_bps: 200,
        expires_at: 2_000,
    }
}

fn run_journal_proof(args: &[String]) -> std::process::ExitCode {
    // nexus trade journal-submit|journal-recover <journal> <venue-file>
    let (Some(mode), Some(journal), Some(venue_path)) = (args.first(), args.get(1), args.get(2))
    else {
        eprintln!("usage: nexus trade journal-submit|journal-recover <journal> <venue-file>");
        return std::process::ExitCode::from(2);
    };
    let mut venue = FileVenue::load(std::path::Path::new(venue_path));
    let mut book =
        match TradeBook::open_journaled(journal_demo_envelope(), std::path::Path::new(journal)) {
            Ok(b) => b,
            Err(code) => {
                println!("{}", serde_json::json!({"ok": false, "error": code}));
                return std::process::ExitCode::FAILURE;
            }
        };
    let order = Order {
        client_order_id: "journal-demo-1".into(),
        symbol: "RELIANCE".into(),
        side: Side::Buy,
        qty: 2,
        limit_price_minor: 250_000,
    };
    let preview = Preview {
        mode: TradeMode::Real,
        preview_id: "journal-demo".into(),
        order,
        notional_minor: 500_000,
        reference_price_minor: 250_000,
    };
    let out = if mode == "journal-submit" {
        match book.submit(&preview, 1_000, &mut venue) {
            Ok(r) => serde_json::json!({"ok": true, "phase": "submit", "receipt": r,
                "venueSubmits": venue.submits, "committedNotionalMinor": book.committed_notional_minor()}),
            Err(code) => serde_json::json!({"ok": false, "error": code}),
        }
    } else {
        // Recovery process: duplicate attempt must not dispatch,
        // reconcile probes the venue file only.
        let recovered = book.receipt_state("journal-demo-1");
        let dup = book.submit(&preview, 1_000, &mut venue);
        let reconciled = book.reconcile("journal-demo-1", &mut venue);
        serde_json::json!({"ok": true, "phase": "recover", "recoveredState": recovered,
            "duplicate": dup.ok(), "reconciled": reconciled.ok(),
            "venueSubmits": venue.submits, "committedNotionalMinor": book.committed_notional_minor()})
    };
    println!("{out}");
    std::process::ExitCode::SUCCESS
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PaperOrderInput {
    #[serde(flatten)]
    order: Order,
    reference_price_minor: u64,
    now: Option<u64>,
}

fn paper_cli_error(code: &str) -> std::process::ExitCode {
    println!(
        "{}",
        serde_json::json!({"ok": false, "mode": "PAPER", "realMoney": false, "error": code})
    );
    std::process::ExitCode::FAILURE
}

fn load_paper_book(journal: &str, config_path: &str) -> Result<PaperBook, std::process::ExitCode> {
    let config: PaperConfig = std::fs::read_to_string(config_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| paper_cli_error("TRADE_PAPER_BAD_INPUT"))?;
    PaperBook::open_journaled(config, std::path::Path::new(journal))
        .map_err(|code| paper_cli_error(&code))
}

/// `nexus trade paper ...` — demo in-memory fixture hai; baaki
/// commands journaled hain (config har baar dena padta hai taaki
/// galat journal/config jodi header binding se refuse ho).
///   paper demo
///   paper open|status <journal.paper.journal> <config.json>
///   paper submit <journal.paper.journal> <config.json> <order.json>
///   paper reconcile <journal.paper.journal> <config.json> <clientOrderId>
///   paper kill <journal.paper.journal> <config.json>
fn run_paper_mode(args: &[String]) -> std::process::ExitCode {
    match args.first().map(String::as_str) {
        Some("demo") => run_paper_demo(),
        Some(cmd @ ("open" | "status" | "kill")) => {
            let (Some(journal), Some(config)) = (args.get(1), args.get(2)) else {
                eprintln!("usage: nexus trade paper {cmd} <journal.paper.journal> <config.json>");
                return std::process::ExitCode::from(2);
            };
            let mut paper = match load_paper_book(journal, config) {
                Ok(p) => p,
                Err(code) => return code,
            };
            if cmd == "kill" {
                if let Err(code) = paper.kill() {
                    return paper_cli_error(&code);
                }
            }
            println!(
                "{}",
                serde_json::json!({"ok": true, "mode": "PAPER", "realMoney": false,
                    "account": paper.account()})
            );
            std::process::ExitCode::SUCCESS
        }
        Some("submit") => {
            let (Some(journal), Some(config), Some(order_path)) =
                (args.get(1), args.get(2), args.get(3))
            else {
                eprintln!(
                    "usage: nexus trade paper submit <journal.paper.journal> <config.json> <order.json>"
                );
                return std::process::ExitCode::from(2);
            };
            let input: PaperOrderInput = match std::fs::read_to_string(order_path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
            {
                Some(i) => i,
                None => return paper_cli_error("TRADE_PAPER_BAD_INPUT"),
            };
            let mut paper = match load_paper_book(journal, config) {
                Ok(p) => p,
                Err(code) => return code,
            };
            let now = input.now.unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            });
            let preview = match paper.preview(&input.order, input.reference_price_minor, now) {
                Ok(p) => p,
                Err(code) => return paper_cli_error(&code),
            };
            match paper.submit(&preview, now) {
                Ok(r) => {
                    println!(
                        "{}",
                        serde_json::json!({"ok": true, "mode": "PAPER", "realMoney": false,
                            "previewId": preview.preview_id, "paperReceipt": r})
                    );
                    std::process::ExitCode::SUCCESS
                }
                Err(code) => paper_cli_error(&code),
            }
        }
        Some("reconcile") => {
            let (Some(journal), Some(config), Some(id)) = (args.get(1), args.get(2), args.get(3))
            else {
                eprintln!(
                    "usage: nexus trade paper reconcile <journal.paper.journal> <config.json> <clientOrderId>"
                );
                return std::process::ExitCode::from(2);
            };
            let mut paper = match load_paper_book(journal, config) {
                Ok(p) => p,
                Err(code) => return code,
            };
            match paper.reconcile(id) {
                Ok(r) => {
                    println!(
                        "{}",
                        serde_json::json!({"ok": true, "mode": "PAPER", "realMoney": false,
                            "paperReceipt": r})
                    );
                    std::process::ExitCode::SUCCESS
                }
                Err(code) => paper_cli_error(&code),
            }
        }
        _ => {
            eprintln!("usage: nexus trade paper demo|open|submit|reconcile|status|kill ...");
            std::process::ExitCode::from(2)
        }
    }
}

/// Paper demo, `trade demo` ka nakli-paisa bhai: ack khoya UNKNOWN,
/// duplicate bina dispatch, reconcile FILLED, aadha sell P&L ke
/// saath, kill ke baad naya order refuse. Koi asli paisa nahi.
fn run_paper_demo() -> std::process::ExitCode {
    let config = PaperConfig {
        envelope: RiskEnvelope {
            allowed_symbols: vec!["RELIANCE".into()],
            max_notional_minor: 10_000_000,
            max_qty_per_order: 100,
            max_orders: 10,
            price_band_bps: 200,
            expires_at: 2_000,
        },
        starting_balance_minor: 1_000_000, // Rs 10,000 nakli
    };
    let mut paper = PaperBook::new(config).unwrap();
    paper.venue.lose_next_ack = true;
    let buy = Order {
        client_order_id: "paper-demo-1".into(),
        symbol: "RELIANCE".into(),
        side: Side::Buy,
        qty: 2,
        limit_price_minor: 250_000,
    };
    let preview = paper.preview(&buy, 248_000, 1_000).unwrap();
    let first = paper.submit(&preview, 1_000).unwrap();
    let dup = paper.submit(&preview, 1_000).unwrap();
    let reconciled = paper.reconcile("paper-demo-1").unwrap();
    let sell = Order {
        client_order_id: "paper-demo-2".into(),
        side: Side::Sell,
        qty: 1,
        limit_price_minor: 260_000,
        ..buy.clone()
    };
    let sell_preview = paper.preview(&sell, 262_000, 1_000).unwrap();
    let sold = paper.submit(&sell_preview, 1_000).unwrap();
    let _ = paper.kill();
    let buy2 = Order {
        client_order_id: "paper-demo-3".into(),
        qty: 1,
        ..buy.clone()
    };
    let preview2 = paper.preview(&buy2, 250_000, 1_000).unwrap();
    let after_kill = paper.submit(&preview2, 1_000);
    let out = serde_json::json!({
        "fixture": "paper-venue",
        "mode": "PAPER",
        "realMoney": false,
        "previewId": preview.preview_id,
        "first": first,
        "duplicate": dup,
        "reconciled": reconciled,
        "sold": sold,
        "venueSubmits": paper.venue.submits,
        "afterKill": after_kill.err(),
        "account": paper.account(),
    });
    println!("{out}");
    let ok = first.receipt.state == OrderState::Unknown
        && dup.receipt.duplicate
        && reconciled.receipt.state == OrderState::Filled
        && sold.account.realised_pnl_minor == 14_000
        && sold.account.cash_minor == 766_000
        && paper.is_killed()
        && paper.receipt_state("paper-demo-1") == Some(OrderState::Filled)
        && paper.venue.submits == 2;
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

pub fn run_trade_mode(args: &[String]) -> std::process::ExitCode {
    if matches!(
        args.first().map(String::as_str),
        Some("journal-submit" | "journal-recover")
    ) {
        return run_journal_proof(args);
    }
    if args.first().map(String::as_str) == Some("paper") {
        return run_paper_mode(&args[1..]);
    }
    if args.first().map(String::as_str) != Some("demo") || args.len() != 1 {
        eprintln!("usage: nexus trade demo|paper|strategy|journal-submit|journal-recover");
        return std::process::ExitCode::from(2);
    }
    let (out, ok) = trade_demo_report();
    println!("{out}");
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

/// `trade demo` ka report: local fixture venue par core
/// semantics (ack khoya UNKNOWN, duplicate bina dispatch,
/// reconcile FILLED, kill ke baad refuse). Book fixture mode
/// mein hai — output mein mode FIXTURE, realMoney false, REAL
/// kahin nahi. Asli paisa/account bilkul nahi.
fn trade_demo_report() -> (serde_json::Value, bool) {
    let envelope = RiskEnvelope {
        allowed_symbols: vec!["RELIANCE".into()],
        max_notional_minor: 1_000_000,
        max_qty_per_order: 100,
        max_orders: 3,
        price_band_bps: 200,
        expires_at: 2_000,
    };
    let mut book = TradeBook::new_fixture(envelope);
    let mut venue = DemoVenue {
        submits: 0,
        venue: HashMap::new(),
    };
    let order = Order {
        client_order_id: "demo-1".into(),
        symbol: "RELIANCE".into(),
        side: Side::Buy,
        qty: 2,
        limit_price_minor: 250_000,
    };
    let preview = book.preview(&order, 250_000, 1_000).unwrap();
    let first = book.submit(&preview, 1_000, &mut venue).unwrap();
    let dup = book.submit(&preview, 1_000, &mut venue).unwrap();
    let reconciled = book.reconcile("demo-1", &mut venue).unwrap();
    let _ = book.kill();
    let order2 = Order {
        client_order_id: "demo-2".into(),
        ..order.clone()
    };
    let preview2 = book.preview(&order2, 250_000, 1_000).unwrap();
    let after_kill = book.submit(&preview2, 1_000, &mut venue);
    let out = serde_json::json!({
        "fixture": "local-demo-venue",
        "mode": "FIXTURE",
        "realMoney": false,
        "previewId": preview.preview_id,
        "notionalMinor": preview.notional_minor,
        "first": first,
        "duplicate": dup,
        "reconciled": reconciled,
        "venueSubmits": venue.submits,
        "afterKill": after_kill.err(),
        "committedNotionalMinor": book.committed_notional_minor(),
        "killed": book.is_killed(),
    });
    let ok = first.state == OrderState::Unknown
        && dup.duplicate
        && reconciled.state == OrderState::Filled
        && venue.submits == 1;
    (out, ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> RiskEnvelope {
        RiskEnvelope {
            allowed_symbols: vec!["RELIANCE".into(), "TCS".into()],
            max_notional_minor: 1_000_000, // Rs 10,000
            max_qty_per_order: 100,
            max_orders: 3,
            price_band_bps: 200, // 2%
            expires_at: 2_000,
        }
    }
    fn order(id: &str) -> Order {
        Order {
            client_order_id: id.into(),
            symbol: "RELIANCE".into(),
            side: Side::Buy,
            qty: 2,
            limit_price_minor: 250_000, // Rs 2,500.00
        }
    }

    struct Fixture {
        submits: usize,
        script: Vec<OrderState>,
        venue: HashMap<String, OrderState>,
    }
    impl Fixture {
        fn new(script: Vec<OrderState>) -> Self {
            Self {
                submits: 0,
                script,
                venue: HashMap::new(),
            }
        }
    }
    impl Executor for Fixture {
        fn submit(&mut self, order: &Order) -> OrderState {
            self.submits += 1;
            let state = if self.script.is_empty() {
                OrderState::Filled
            } else {
                self.script.remove(0)
            };
            // Venue actually filled even when the ack was lost (Unknown).
            let venue_state = if state == OrderState::Unknown {
                OrderState::Filled
            } else {
                state
            };
            self.venue
                .insert(order.client_order_id.clone(), venue_state);
            state
        }
        fn status(&mut self, client_order_id: &str) -> Option<OrderState> {
            self.venue.get(client_order_id).copied()
        }
    }

    #[test]
    fn preview_is_deterministic_and_integer_exact() {
        let book = TradeBook::new(envelope());
        let a = book.preview(&order("o1"), 250_000, 1_000).unwrap();
        let b = book.preview(&order("o1"), 250_000, 1_000).unwrap();
        assert_eq!(a.preview_id, b.preview_id);
        assert_eq!(a.notional_minor, 500_000); // 2 x 250000
    }

    #[test]
    fn preview_rejects_out_of_envelope_orders() {
        let book = TradeBook::new(envelope());
        let mut o = order("x");
        o.symbol = "DOGE".into();
        assert!(
            book.preview(&o, 250_000, 1_000).is_err(),
            "symbol allowlist"
        );
        let mut o = order("x");
        o.qty = 101;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "qty cap");
        let mut o = order("x");
        o.qty = 0;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "zero qty");
        let mut o = order("x");
        o.limit_price_minor = 0;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "no market order");
        // 3% above reference, band is 2%
        let mut o = order("x");
        o.limit_price_minor = 257_500;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "price band");
        assert!(
            book.preview(&order("x"), 250_000, 2_001).is_err(),
            "expired"
        );
        assert!(
            book.preview(&order(""), 250_000, 1_000).is_err(),
            "empty id"
        );
    }

    #[test]
    fn submit_is_idempotent_duplicate_never_reexecutes() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![]);
        let p = book.preview(&order("o1"), 250_000, 1_000).unwrap();
        let r1 = book.submit(&p, 1_000, &mut fx).unwrap();
        let r2 = book.submit(&p, 1_000, &mut fx).unwrap();
        assert_eq!(r1.state, OrderState::Filled);
        assert!(!r1.duplicate && r2.duplicate);
        assert_eq!(fx.submits, 1, "venue saw exactly one submit");
        assert_eq!(book.committed_notional_minor(), 500_000);
    }

    #[test]
    fn cumulative_notional_and_order_count_caps_hold() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![]);
        for i in 0..2 {
            let mut o = order(&format!("o{i}"));
            o.qty = 2; // 500k each, total = envelope exactly
            let p = book.preview(&o, 250_000, 1_000).unwrap();
            book.submit(&p, 1_000, &mut fx).unwrap();
        }
        let mut o = order("o3");
        o.qty = 1;
        let p = book.preview(&o, 250_000, 1_000);
        assert!(p.is_err(), "third order breaches cumulative notional");
    }

    #[test]
    fn sell_exit_never_blocked_by_cumulative_notional_cap() {
        // Gym blind-driver finding: driver crash mein lagataar
        // risk-off bhej raha tha, lekin cumulative notional cap
        // exit ko hi block kar raha tha. Exit risk ghataata hai;
        // cap sirf nayi khareed (exposure badhaane) par lagega.
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![]);
        for i in 0..2 {
            let mut o = order(&format!("b{i}"));
            o.qty = 2; // committed = poora envelope
            let p = book.preview(&o, 250_000, 1_000).unwrap();
            book.submit(&p, 1_000, &mut fx).unwrap();
        }
        let mut sell = order("exit1");
        sell.side = Side::Sell;
        sell.qty = 4;
        let p = book
            .preview(&sell, 250_000, 1_000)
            .expect("exit preview cap se block nahi hona chahiye");
        assert_eq!(
            book.submit(&p, 1_000, &mut fx).unwrap().state,
            OrderState::Filled
        );
        // Nayi khareed ab bhi cap se band hai.
        let mut buy = order("b3");
        buy.qty = 1;
        assert!(book.preview(&buy, 250_000, 1_000).is_err());
    }

    #[test]
    fn unknown_reconciles_without_resubmit() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![OrderState::Unknown]);
        let mut o = order("o1");
        o.qty = 2;
        let p = book.preview(&o, 250_000, 1_000).unwrap();
        let r = book.submit(&p, 1_000, &mut fx).unwrap();
        assert_eq!(r.state, OrderState::Unknown);
        // Duplicate submit while unknown: still no second venue call.
        let r2 = book.submit(&p, 1_000, &mut fx).unwrap();
        assert!(r2.duplicate && fx.submits == 1);
        let r3 = book.reconcile("o1", &mut fx).unwrap();
        assert_eq!(r3.state, OrderState::Filled);
        assert_eq!(fx.submits, 1, "reconcile never resubmits");
    }

    #[test]
    fn kill_switch_blocks_new_submits_but_not_reconcile() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![OrderState::Unknown]);
        let mut o = order("o1");
        o.qty = 2;
        let p = book.preview(&o, 250_000, 1_000).unwrap();
        book.submit(&p, 1_000, &mut fx).unwrap();
        book.kill().unwrap();
        assert!(book.is_killed());
        let mut o2 = order("o2");
        o2.qty = 1;
        let p2 = book.preview(&o2, 250_000, 1_000).unwrap();
        assert!(book.submit(&p2, 1_000, &mut fx).is_err(), "killed");
        assert_eq!(fx.submits, 1);
        let r = book.reconcile("o1", &mut fx).unwrap();
        assert_eq!(r.state, OrderState::Filled, "reconcile survives kill");
    }

    #[test]
    fn rejected_order_releases_notional() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![OrderState::Rejected]);
        let mut o = order("o1");
        o.qty = 4; // 1_000_000 = whole envelope
        let p = book.preview(&o, 250_000, 1_000).unwrap();
        let r = book.submit(&p, 1_000, &mut fx).unwrap();
        assert_eq!(r.state, OrderState::Rejected);
        assert_eq!(book.committed_notional_minor(), 0);
        // Envelope free again for a fresh order id.
        let mut fx2 = Fixture::new(vec![]);
        let mut o2 = order("o2");
        o2.qty = 4;
        let p2 = book.preview(&o2, 250_000, 1_000).unwrap();
        assert_eq!(
            book.submit(&p2, 1_000, &mut fx2).unwrap().state,
            OrderState::Filled
        );
    }

    fn journal_path(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("trade.journal")
    }

    #[test]
    fn journal_recovery_preserves_unknown_and_never_resubmits() {
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let mut fx = Fixture::new(vec![OrderState::Unknown]);
        {
            let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
            let p = book.preview(&order("o1"), 250_000, 1_000).unwrap();
            assert_eq!(
                book.submit(&p, 1_000, &mut fx).unwrap().state,
                OrderState::Unknown
            );
        } // process "crash": book dropped, venue still has the order
        let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
        assert_eq!(
            book.committed_notional_minor(),
            500_000,
            "notional held after recovery"
        );
        let preview = Preview {
            mode: TradeMode::Real,
            preview_id: "x".into(),
            order: order("o1"),
            notional_minor: 500_000,
            reference_price_minor: 250_000,
        };
        let dup = book.submit(&preview, 1_000, &mut fx).unwrap();
        assert!(dup.duplicate && dup.state == OrderState::Unknown);
        assert_eq!(fx.submits, 1, "recovery never resubmits");
        assert_eq!(
            book.reconcile("o1", &mut fx).unwrap().state,
            OrderState::Filled
        );
        drop(book);
        let book = TradeBook::open_journaled(envelope(), &path).unwrap();
        assert_eq!(book.committed_notional_minor(), 500_000);
        assert_eq!(book.receipt_state("o1"), Some(OrderState::Filled));
    }

    #[test]
    fn intent_without_result_recovers_as_unknown() {
        // Crash after venue dispatch, before RESULT fsync: journal holds
        // INTENT only. Recovery must assume Unknown, never resubmit.
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let mut fx = Fixture::new(vec![]);
        {
            let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
            let p = book.preview(&order("o1"), 250_000, 1_000).unwrap();
            book.submit(&p, 1_000, &mut fx).unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        std::fs::write(&path, lines[..lines.len() - 1].join("\n") + "\n").unwrap();
        let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
        assert_eq!(book.receipt_state("o1"), Some(OrderState::Unknown));
        assert_eq!(book.committed_notional_minor(), 500_000);
        let preview = Preview {
            mode: TradeMode::Real,
            preview_id: "x".into(),
            order: order("o1"),
            notional_minor: 500_000,
            reference_price_minor: 250_000,
        };
        assert!(book.submit(&preview, 1_000, &mut fx).unwrap().duplicate);
        assert_eq!(fx.submits, 1);
    }

    #[test]
    fn journal_tamper_and_envelope_mismatch_refused_kill_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let mut fx = Fixture::new(vec![]);
        {
            let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
            let p = book.preview(&order("o1"), 250_000, 1_000).unwrap();
            book.submit(&p, 1_000, &mut fx).unwrap();
            book.kill().unwrap();
        }
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let book = TradeBook::open_journaled(envelope(), &path).unwrap();
        assert!(book.is_killed(), "kill survives restart");
        drop(book); // TRADE-06 single-writer lock chhodo, phir jaanch
        let mut other = envelope();
        other.max_orders = 99;
        assert_eq!(
            TradeBook::open_journaled(other, &path).err().as_deref(),
            Some("TRADE_JOURNAL_ENVELOPE_MISMATCH")
        );
        // Tamper: edit a notional digit, hash chain must refuse.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replacen("500000", "500001", 1)).unwrap();
        assert_eq!(
            TradeBook::open_journaled(envelope(), &path)
                .err()
                .as_deref(),
            Some("TRADE_JOURNAL_CORRUPT")
        );
    }

    #[test]
    fn journal_torn_tail_ignored_and_append_failure_blocks_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let mut fx = Fixture::new(vec![]);
        {
            let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
            let p = book.preview(&order("o1"), 250_000, 1_000).unwrap();
            book.submit(&p, 1_000, &mut fx).unwrap();
        }
        // Torn final write (crash mid-append): unparseable tail ignored.
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"seq\":99,\"kind\":\"inte")
            .unwrap();
        let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
        assert_eq!(book.receipt_state("o1"), Some(OrderState::Filled));
        // Journal becomes unwritable (replaced by directory): dispatch blocked.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let mut o2 = order("o2");
        o2.qty = 1;
        let p2 = book.preview(&o2, 250_000, 1_000).unwrap();
        assert_eq!(
            book.submit(&p2, 1_000, &mut fx).err().as_deref(),
            Some("TRADE_JOURNAL_IO")
        );
        assert_eq!(fx.submits, 1, "no dispatch without durable intent");
        // Even if the path is restored, this process never appends
        // again (partial write may have torn the tail); reopen resumes.
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(
            book.submit(&p2, 1_000, &mut fx).err().as_deref(),
            Some("TRADE_JOURNAL_IO")
        );
        assert_eq!(fx.submits, 1);
    }

    #[test]
    fn journal_single_writer_lock_refuses_second_open_until_drop() {
        // TRADE-06: do process/book ek hi journal kholein toh dono
        // apni seq/hash state se append karenge — chain phategi aur
        // duplicate order ka raasta khulega. Dusra open fail-closed.
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let book = TradeBook::open_journaled(envelope(), &path).unwrap();
        assert_eq!(
            TradeBook::open_journaled(envelope(), &path)
                .err()
                .as_deref(),
            Some("TRADE_JOURNAL_LOCKED"),
            "second writer must refuse while first book is alive"
        );
        drop(book);
        // Lock process/book ke saath gaya: crash ke baad recovery
        // hamesha khul sakti hai, stale lock file kabhi nahi rokta.
        let _book = TradeBook::open_journaled(envelope(), &path).unwrap();

        // Paper journal par bhi wahi lock (ek hi mechanism).
        let ppath = dir.path().join("lock.paper.journal");
        let paper = PaperBook::open_journaled(paper_config(), &ppath).unwrap();
        assert_eq!(
            PaperBook::open_journaled(paper_config(), &ppath)
                .err()
                .as_deref(),
            Some("TRADE_JOURNAL_LOCKED")
        );
        drop(paper);
        let _paper = PaperBook::open_journaled(paper_config(), &ppath).unwrap();
    }

    #[test]
    fn journal_path_replaced_under_live_book_blocks_dispatch() {
        // Journal file path se hatakar dusri file rakh di jaye toh
        // append us nayi file mein nahi jaana chahiye: intent asal
        // journal se bahar gaya toh recovery duplicate bhej sakti hai.
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let mut fx = Fixture::new(vec![]);
        let mut book = TradeBook::open_journaled(envelope(), &path).unwrap();
        let p = book.preview(&order("o1"), 250_000, 1_000).unwrap();
        book.submit(&p, 1_000, &mut fx).unwrap();
        assert_eq!(fx.submits, 1);
        let moved = dir.path().join("moved.journal");
        std::fs::rename(&path, &moved).unwrap();
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let mut o2 = order("o2");
        o2.qty = 1;
        let p2 = book.preview(&o2, 250_000, 1_000).unwrap();
        assert_eq!(
            book.submit(&p2, 1_000, &mut fx).err().as_deref(),
            Some("TRADE_JOURNAL_IO")
        );
        assert_eq!(fx.submits, 1, "no dispatch when journal identity changed");
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            0,
            "replacement file mein kuch nahi likha gaya"
        );
    }
    fn paper_config() -> PaperConfig {
        PaperConfig {
            envelope: RiskEnvelope {
                allowed_symbols: vec!["RELIANCE".into(), "TCS".into()],
                max_notional_minor: 10_000_000,
                max_qty_per_order: 100,
                max_orders: 10,
                price_band_bps: 200,
                expires_at: 2_000,
            },
            starting_balance_minor: 1_000_000, // Rs 10,000 nakli
        }
    }
    fn paper_path(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("paper.paper.journal")
    }
    fn sell_order(id: &str, qty: u64, limit: u64) -> Order {
        Order {
            client_order_id: id.into(),
            symbol: "RELIANCE".into(),
            side: Side::Sell,
            qty,
            limit_price_minor: limit,
        }
    }

    #[test]
    fn paper_buy_fills_at_reference_sell_credits_cash_and_realised_pnl() {
        let mut paper = PaperBook::new(paper_config()).unwrap();
        // Buy limit 250000, reference 248000: marketable, fill reference
        // par (price improvement), cash limit-notional nahi fill-notional
        // se katega.
        let p = paper.preview(&order("p1"), 248_000, 1_000).unwrap();
        assert_eq!(p.mode, TradeMode::Paper);
        let r = paper.submit(&p, 1_000).unwrap();
        assert_eq!(r.receipt.state, OrderState::Filled);
        assert_eq!(r.receipt.mode, TradeMode::Paper);
        assert_eq!(r.mode, TradeMode::Paper);
        assert!(!r.real_money);
        assert_eq!(r.fill_price_minor, Some(248_000));
        assert_eq!(r.account.cash_minor, 504_000); // 1_000_000 - 2*248_000
        assert_eq!(r.account.positions.len(), 1);
        assert_eq!(r.account.positions[0].symbol, "RELIANCE");
        assert_eq!(r.account.positions[0].qty, 2);
        assert_eq!(r.account.positions[0].cost_basis_minor, 496_000);
        // Sell 1, limit 260000, reference 262000: fill 262000.
        let p2 = paper
            .preview(&sell_order("p2", 1, 260_000), 262_000, 1_000)
            .unwrap();
        let r2 = paper.submit(&p2, 1_000).unwrap();
        assert_eq!(r2.receipt.state, OrderState::Filled);
        assert_eq!(r2.fill_price_minor, Some(262_000));
        assert_eq!(r2.account.cash_minor, 766_000);
        assert_eq!(r2.account.positions[0].qty, 1);
        assert_eq!(r2.account.positions[0].cost_basis_minor, 248_000);
        assert_eq!(r2.account.realised_pnl_minor, 14_000);
        assert_eq!(paper.venue.submits, 2);
    }

    #[test]
    fn paper_insufficient_cash_and_oversell_refused() {
        let mut cfg = paper_config();
        cfg.starting_balance_minor = 400_000; // buy notional 500_000
        let paper = PaperBook::new(cfg).unwrap();
        assert_eq!(
            paper.preview(&order("p1"), 250_000, 1_000).err().as_deref(),
            Some("TRADE_PAPER_INSUFFICIENT_CASH")
        );
        // Bina position sell = short, v1 mein mana.
        let mut paper = PaperBook::new(paper_config()).unwrap();
        assert_eq!(
            paper
                .preview(&sell_order("s1", 1, 250_000), 250_000, 1_000)
                .err()
                .as_deref(),
            Some("TRADE_PAPER_INSUFFICIENT_POSITION")
        );
        let p = paper.preview(&order("p1"), 250_000, 1_000).unwrap();
        paper.submit(&p, 1_000).unwrap();
        assert_eq!(
            paper
                .preview(&sell_order("s2", 3, 250_000), 250_000, 1_000)
                .err()
                .as_deref(),
            Some("TRADE_PAPER_INSUFFICIENT_POSITION"),
            "position 2 hai, sell 3 nahi"
        );
        assert_eq!(
            paper.venue.submits, 1,
            "refused preview venue tak gaya hi nahi"
        );
    }

    #[test]
    fn paper_non_marketable_limit_rejected_cash_and_position_untouched() {
        let mut paper = PaperBook::new(paper_config()).unwrap();
        // Buy limit reference se neeche: asli limit order rest karta,
        // v1 resting book nahi hai isliye saaf REJECTED (jhootha fill nahi).
        let p = paper.preview(&order("p1"), 255_000, 1_000).unwrap();
        // limit 250000, ref 255000 diff 5000/255000 = 196bps band ke andar
        let r = paper.submit(&p, 1_000).unwrap();
        assert_eq!(r.receipt.state, OrderState::Rejected);
        assert_eq!(r.reason.as_deref(), Some("PAPER_LIMIT_NOT_MARKETABLE"));
        assert_eq!(r.fill_price_minor, None);
        assert_eq!(r.account.cash_minor, 1_000_000);
        assert_eq!(paper.book.committed_notional_minor(), 0, "notional release");
        // Sell limit reference se upar: bhi rejected, position salamat.
        let p2 = paper.preview(&order("p2"), 250_000, 1_000).unwrap();
        paper.submit(&p2, 1_000).unwrap();
        let p3 = paper
            .preview(&sell_order("s1", 1, 255_000), 250_000, 1_000)
            .unwrap();
        let r3 = paper.submit(&p3, 1_000).unwrap();
        assert_eq!(r3.receipt.state, OrderState::Rejected);
        assert_eq!(r3.account.positions[0].qty, 2);
        assert_eq!(r3.account.cash_minor, 500_000);
    }

    #[test]
    fn paper_unknown_reserves_cash_reconcile_settles_never_resubmits() {
        let mut cfg = paper_config();
        cfg.starting_balance_minor = 900_000;
        let mut paper = PaperBook::new(cfg).unwrap();
        paper.venue.lose_next_ack = true;
        let p = paper.preview(&order("p1"), 248_000, 1_000).unwrap();
        let r = paper.submit(&p, 1_000).unwrap();
        assert_eq!(r.receipt.state, OrderState::Unknown);
        assert_eq!(r.account.cash_minor, 900_000, "cash abhi kata nahi");
        assert_eq!(
            r.account.reserved_cash_minor, 500_000,
            "limit notional reserved"
        );
        // Reserved cash dusre buy ko nahi milta: available 400_000 < 500_000.
        assert_eq!(
            paper.preview(&order("p2"), 250_000, 1_000).err().as_deref(),
            Some("TRADE_PAPER_INSUFFICIENT_CASH")
        );
        let dup = paper.submit(&p, 1_000).unwrap();
        assert!(dup.receipt.duplicate);
        assert_eq!(paper.venue.submits, 1);
        let rec = paper.reconcile("p1").unwrap();
        assert_eq!(rec.receipt.state, OrderState::Filled);
        assert_eq!(rec.fill_price_minor, Some(248_000));
        assert_eq!(rec.account.cash_minor, 404_000);
        assert_eq!(rec.account.reserved_cash_minor, 0);
        assert_eq!(paper.venue.submits, 1, "reconcile resubmit nahi karta");
    }

    #[test]
    fn paper_sell_unknown_reserves_position() {
        let mut paper = PaperBook::new(paper_config()).unwrap();
        let p = paper.preview(&order("p1"), 250_000, 1_000).unwrap();
        paper.submit(&p, 1_000).unwrap();
        paper.venue.lose_next_ack = true;
        let ps = paper
            .preview(&sell_order("s1", 2, 260_000), 262_000, 1_000)
            .unwrap();
        let r = paper.submit(&ps, 1_000).unwrap();
        assert_eq!(r.receipt.state, OrderState::Unknown);
        assert_eq!(r.account.positions[0].qty, 2);
        assert_eq!(r.account.positions[0].reserved_qty, 2);
        assert_eq!(
            paper
                .preview(&sell_order("s2", 1, 260_000), 262_000, 1_000)
                .err()
                .as_deref(),
            Some("TRADE_PAPER_INSUFFICIENT_POSITION"),
            "reserved shares dobara nahi bik sakte"
        );
        let rec = paper.reconcile("s1").unwrap();
        assert_eq!(rec.receipt.state, OrderState::Filled);
        assert!(rec.account.positions.is_empty(), "position band, dust nahi");
        assert_eq!(rec.account.cash_minor, 500_000 + 524_000);
        assert_eq!(rec.account.realised_pnl_minor, 24_000);
    }

    #[test]
    fn paper_journal_mode_binding_and_namespace_refuse_cross_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = paper_path(&dir);
        {
            let mut paper = PaperBook::open_journaled(paper_config(), &path).unwrap();
            let p = paper.preview(&order("p1"), 250_000, 1_000).unwrap();
            paper.submit(&p, 1_000).unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\"mode\":\"PAPER\""),
            "header mode-bound: {text}"
        );
        // Paper journal real book se khulna mana (namespace + header).
        assert_eq!(
            TradeBook::open_journaled(paper_config().envelope, &path)
                .err()
                .as_deref(),
            Some("TRADE_JOURNAL_MODE_MISMATCH")
        );
        // Naam badal kar bhi header pakadta hai.
        let renamed = dir.path().join("plain.journal");
        std::fs::copy(&path, &renamed).unwrap();
        assert_eq!(
            TradeBook::open_journaled(paper_config().envelope, &renamed)
                .err()
                .as_deref(),
            Some("TRADE_JOURNAL_MODE_MISMATCH")
        );
        assert_eq!(
            PaperBook::open_journaled(paper_config(), &renamed)
                .err()
                .as_deref(),
            Some("TRADE_PAPER_JOURNAL_NAMESPACE")
        );
        // Real journal paper se khulna mana, naam paper jaisa karne par bhi.
        let real_path = dir.path().join("trade.journal");
        drop(TradeBook::open_journaled(envelope(), &real_path).unwrap());
        assert_eq!(
            PaperBook::open_journaled(paper_config(), &real_path)
                .err()
                .as_deref(),
            Some("TRADE_PAPER_JOURNAL_NAMESPACE")
        );
        let fake = dir.path().join("fake.paper.journal");
        std::fs::copy(&real_path, &fake).unwrap();
        assert_eq!(
            PaperBook::open_journaled(paper_config(), &fake)
                .err()
                .as_deref(),
            Some("TRADE_JOURNAL_MODE_MISMATCH")
        );
        // Config badla (balance ya envelope) toh paper journal refuse.
        let mut cfg = paper_config();
        cfg.starting_balance_minor = 2_000_000;
        assert_eq!(
            PaperBook::open_journaled(cfg, &path).err().as_deref(),
            Some("TRADE_PAPER_CONFIG_MISMATCH")
        );
    }

    #[test]
    fn paper_journal_recovery_restores_account_kill_unknown_reconciles() {
        let dir = tempfile::tempdir().unwrap();
        let path = paper_path(&dir);
        let preview;
        {
            let mut paper = PaperBook::open_journaled(paper_config(), &path).unwrap();
            paper.venue.lose_next_ack = true;
            preview = paper.preview(&order("p1"), 248_000, 1_000).unwrap();
            assert_eq!(
                paper.submit(&preview, 1_000).unwrap().receipt.state,
                OrderState::Unknown
            );
            paper.kill().unwrap();
        } // crash/restart
        let mut paper = PaperBook::open_journaled(paper_config(), &path).unwrap();
        assert!(paper.is_killed(), "kill restart ke baad bhi");
        assert_eq!(paper.receipt_state("p1"), Some(OrderState::Unknown));
        let acct = paper.account();
        assert_eq!(acct.cash_minor, 1_000_000);
        assert_eq!(acct.reserved_cash_minor, 500_000);
        let dup = paper.submit(&preview, 1_000).unwrap();
        assert!(dup.receipt.duplicate && dup.receipt.state == OrderState::Unknown);
        assert_eq!(
            paper.venue.submits, 0,
            "recovery process ne dispatch nahi kiya"
        );
        let mut o2 = order("p2");
        o2.qty = 1;
        let p2 = paper.preview(&o2, 250_000, 1_000).unwrap();
        assert_eq!(
            paper.submit(&p2, 1_000).err().as_deref(),
            Some("TRADE_KILL_SWITCH"),
            "kill paper mein bhi naye order rokta hai"
        );
        // Reconcile kill ke bawjud: deterministic paper outcome journal
        // ke intent se banta hai, venue file ki zaroorat nahi.
        let rec = paper.reconcile("p1").unwrap();
        assert_eq!(rec.receipt.state, OrderState::Filled);
        assert_eq!(rec.account.cash_minor, 504_000);
        assert_eq!(paper.venue.submits, 0, "reconcile probe hai, dispatch nahi");
        drop(paper);
        let paper = PaperBook::open_journaled(paper_config(), &path).unwrap();
        let acct = paper.account();
        assert_eq!(acct.cash_minor, 504_000, "cash journal replay se wapas");
        assert_eq!(acct.positions[0].qty, 2);
        assert_eq!(acct.positions[0].cost_basis_minor, 496_000);
        assert!(acct.killed);
        assert_eq!(acct.mode, TradeMode::Paper);
        assert!(!acct.real_money);
    }

    #[test]
    fn paper_and_real_previews_and_venues_cannot_cross() {
        let mut paper = PaperBook::new(paper_config()).unwrap();
        let mut real = TradeBook::new(envelope());
        let paper_preview = paper.preview(&order("p1"), 250_000, 1_000).unwrap();
        let real_preview = real.preview(&order("p1"), 250_000, 1_000).unwrap();
        assert_ne!(
            paper_preview.preview_id, real_preview.preview_id,
            "mode preview hash mein bandha hai"
        );
        // Paper preview real book mein submit mana, venue tak gaya hi nahi.
        let mut fx = Fixture::new(vec![]);
        assert_eq!(
            real.submit(&paper_preview, 1_000, &mut fx).err().as_deref(),
            Some("TRADE_MODE_MISMATCH")
        );
        assert_eq!(fx.submits, 0);
        // Real preview paper book mein mana.
        assert_eq!(
            paper.submit(&real_preview, 1_000).err().as_deref(),
            Some("TRADE_MODE_MISMATCH")
        );
        assert_eq!(paper.venue.submits, 0);
        // Defence-in-depth: paper inner book ko koi bahari (real) executor
        // diya bhi jaye toh core refuse karta hai. Asli guarantee API ki
        // hai: PaperBook::submit executor leta hi nahi, venue private hai.
        assert_eq!(
            paper
                .book
                .submit(&paper_preview, 1_000, &mut fx)
                .err()
                .as_deref(),
            Some("TRADE_PAPER_BOOK_REAL_VENUE")
        );
        assert_eq!(fx.submits, 0);
        // Ulta bhi mana: paper venue real journal ko pollute nahi karega.
        let mut pv = PaperVenue::new();
        assert_eq!(
            real.submit(&real_preview, 1_000, &mut pv).err().as_deref(),
            Some("TRADE_REAL_BOOK_PAPER_VENUE")
        );
        assert_eq!(pv.submits, 0);
    }

    #[test]
    fn paper_config_validation_and_cli_demo() {
        let mut cfg = paper_config();
        cfg.starting_balance_minor = 0;
        assert_eq!(
            PaperBook::new(cfg).err().as_deref(),
            Some("TRADE_PAPER_BAD_BALANCE")
        );
        let mut cfg = paper_config();
        cfg.starting_balance_minor = u64::MAX;
        assert_eq!(
            PaperBook::new(cfg).err().as_deref(),
            Some("TRADE_PAPER_BAD_BALANCE")
        );
        assert_eq!(
            run_trade_mode(&["paper".into(), "demo".into()]),
            std::process::ExitCode::SUCCESS
        );
        assert_eq!(
            run_trade_mode(&["paper".into()]),
            std::process::ExitCode::from(2)
        );
    }

    #[test]
    fn trade_demo_is_labelled_fixture_never_real() {
        // Blind-driver defect: `trade demo` output mein mode REAL
        // aata tha (demo TradeBook::new = Real book par chalta
        // tha). Demo fixture hai: har receipt FIXTURE, realMoney
        // false, kahin REAL nahi.
        let (out, ok) = trade_demo_report();
        assert!(ok, "{out}");
        assert_eq!(out["mode"], "FIXTURE");
        assert_eq!(out["realMoney"], false);
        assert_eq!(out["first"]["mode"], "FIXTURE");
        assert_eq!(out["reconciled"]["mode"], "FIXTURE");
        assert!(
            !out.to_string().contains("\"REAL\""),
            "demo output mein REAL: {out}"
        );
        // Fixture book asli (non-paper) venue par kabhi nahi,
        // real book fixture venue par kabhi nahi.
        let mut fixture = TradeBook::new_fixture(envelope());
        let preview = fixture.preview(&order("fx-1"), 250_000, 1_000).unwrap();
        assert_eq!(preview.mode, TradeMode::Fixture);
        let mut real_venue = Fixture::new(vec![]);
        assert_eq!(
            fixture
                .submit(&preview, 1_000, &mut real_venue)
                .err()
                .as_deref(),
            Some("TRADE_FIXTURE_BOOK_REAL_VENUE")
        );
        assert_eq!(real_venue.submits, 0);
    }
}
