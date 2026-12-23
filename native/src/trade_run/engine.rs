//! The run engine: one owner of the market view, the floor, the grant, the
//! program and the paper venue. No model is called anywhere in here.
//!
//! Rules it keeps:
//! - the record is on disk before any order bytes leave;
//! - a buy needs the floor and the grant to agree, an exit needs neither;
//! - time only moves forward, and in steps of at most one second.

use super::journal::{Journal, Values};
use super::market::Market;
use super::plan::{self, order_body, Plan, PlanCore};
use super::venue::{Fill, PaperVenue};
use super::{pending, text};
use crate::human_approval::files;
use crate::human_approval::sha256;
use crate::tradecore::calc::{Certificate, Snapshot};
use crate::tradecore::exec::session::{ist, Phase, Session, CLOSE_MS};
use crate::tradecore::exec::{
    Emit, EmitKind, ExecConfig, ExitReason, OrderEvent, Program, Purpose, Reason, RiskGate,
};
use crate::tradecore::floor::{
    ChargeTable, FloorBook, FloorPolicy, Mode, Overnight, Status, VenueTruth,
};
use crate::tradecore::grant::{self, Approval, ApprovalVerifier, RunGrant, RunPlan, UsedRuns};
use crate::tradecore::replay;
use crate::tradecore::types::{Digest, Instrument, OrderIntent, Refusal, Side, Tick};
use crate::upstox_live::candles::Candle;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub type VerifierLoader = Box<dyn Fn() -> Result<Box<dyn ApprovalVerifier>, String>>;

/// Weekdays on which NSE is closed, from its list for 2027 as a newspaper and
/// a broker printed it on 22 December 2026. The exchange can change it.
const HOLIDAYS: [(u32, u32, u32); 11] = [
    (2026, 12, 25),
    (2027, 1, 26),
    (2027, 3, 10),
    (2027, 3, 22),
    (2027, 3, 26),
    (2027, 4, 14),
    (2027, 4, 15),
    (2027, 4, 19),
    (2027, 5, 17),
    (2027, 6, 16),
    (2027, 10, 29),
];
const RESCUE_BPS: u64 = FloorPolicy::DEFAULT_RESCUE_BPS;
const MAX_EXIT_ORDERS: u64 = 5;
const TIMER_MS: u64 = 1_000;
const MAX_APPROVAL_BYTES: u64 = 4_096;
const MAX_TIMINGS: usize = 4_096;

/// Limits of the agents' work. None of these can move the money limits.
#[derive(Debug, Clone)]
pub struct Limits {
    pub snapshot_max_age_ms: u64,
    pub redo_limit: u32,
    pub default_valid_minutes: u64,
    pub max_positions: usize,
    pub max_analysts: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            snapshot_max_age_ms: 10 * 60_000,
            redo_limit: 5,
            default_valid_minutes: 60,
            max_positions: 3,
            max_analysts: 3,
        }
    }
}

/// Fixed at the first start and stored; nothing changes them later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Terms {
    pub capital: u64,
    pub max_loss: u64,
    rescue_bps: u64,
    max_exit_orders: u64,
    charges: [u64; 12],
    /// Practice money (replay, synthetic) and live-price money never mix.
    pub live_prices: bool,
}

fn table_to(t: &ChargeTable) -> [u64; 12] {
    [
        t.brokerage_flat_paise,
        t.brokerage_rate,
        t.stt_buy_rate,
        t.stt_sell_rate,
        t.exchange_rate,
        t.sebi_rate,
        t.stamp_buy_rate,
        t.stamp_sell_rate,
        t.gst_rate,
        t.squareoff_fee_paise,
        t.exit_order_fixed_paise,
        u64::from(t.charge_each_fill),
    ]
}

fn table_from(f: [u64; 12]) -> ChargeTable {
    let [brokerage_flat_paise, brokerage_rate, stt_buy_rate, stt_sell_rate, exchange_rate, sebi_rate, stamp_buy_rate, stamp_sell_rate, gst_rate, squareoff_fee_paise, exit_order_fixed_paise, each] =
        f;
    ChargeTable {
        brokerage_flat_paise,
        brokerage_rate,
        stt_buy_rate,
        stt_sell_rate,
        exchange_rate,
        sebi_rate,
        stamp_buy_rate,
        stamp_sell_rate,
        gst_rate,
        squareoff_fee_paise,
        exit_order_fixed_paise,
        charge_each_fill: each != 0,
    }
}

impl Terms {
    pub fn new(capital: u64, max_loss: u64, live_prices: bool) -> Self {
        Self {
            capital,
            max_loss,
            rescue_bps: RESCUE_BPS,
            max_exit_orders: MAX_EXIT_ORDERS,
            charges: table_to(&ChargeTable::paper_intraday_default()),
            live_prices,
        }
    }

    pub fn parts(&self) -> Result<(FloorPolicy, ChargeTable), String> {
        let policy = FloorPolicy::new(
            self.capital,
            self.max_loss,
            self.rescue_bps,
            self.max_exit_orders,
            false,
            Mode::Paper,
        );
        Ok((policy.map_err(code)?, table_from(self.charges)))
    }
}

pub fn code(r: Refusal) -> String {
    format!("{}: {}", r.code, r.detail)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DayStat {
    pub day: u64,
    pub source: String,
    pub start_equity: i64,
    pub equity: i64,
    pub peak: i64,
    pub max_drawdown: i64,
    pub charges_before: i64,
    pub squareoff_before: i64,
    pub charges: i64,
    pub squareoff_fees: i64,
    pub plans: u64,
    pub no_trades: u64,
    pub price_floor_held: bool,
    pub all_charges_floor_held: bool,
    pub closed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stats {
    pub days: Vec<DayStat>,
    pub peak: i64,
    pub max_drawdown: i64,
}

/// The file the root command writes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalFile {
    pub plan_digest: String,
    pub run_id: String,
    pub key_id: String,
    pub signature: String,
}

impl ApprovalFile {
    pub fn read(&self) -> Result<Approval, String> {
        let bad = || "TRADE_APPROVAL_INVALID".to_string();
        Ok(Approval {
            plan_digest: pending::undigest(&self.plan_digest).ok_or_else(bad)?,
            run_id: self.run_id.clone(),
            approver_key_id: self.key_id.clone(),
            signature: pending::unhex(&self.signature).ok_or_else(bad)?,
        })
    }
}

pub struct Active {
    pub plan: Plan,
    pub approval: ApprovalFile,
    pub program: Program,
    /// `None` when the approval could not be checked again after a restart:
    /// then nothing is bought and exits go on.
    pub grant: Option<RunGrant>,
    /// Release number and body fingerprint by client order id.
    pub released: BTreeMap<String, (u64, Digest)>,
}

/// Selling what an earlier day left behind; there is no program for it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Carry {
    attempt: u64,
    live: Option<String>,
    limit: u64,
    at_ms: u64,
}

pub struct Certified {
    pub cert: Certificate,
    pub snapshot: Digest,
}

pub struct Engine {
    pub dir: PathBuf,
    pub terms: Terms,
    pub limits: Limits,
    pub source: String,
    pub instruments: BTreeMap<String, Instrument>,
    pub session: Session,
    pub cfg: ExecConfig,
    journal: Journal,
    pub venue: Option<PaperVenue>,
    pub floor: FloorBook,
    pub table: ChargeTable,
    pub used: UsedRuns,
    /// Where the root approve command looks. `None` keeps both files in the
    /// state dir, which only tests do.
    pub approvals: Option<files::User>,
    pub active: Option<Active>,
    pub pending: Option<(Plan, RunPlan)>,
    carry: BTreeMap<String, Carry>,
    traded: BTreeSet<String>,
    pub killed: bool,
    pub day: Option<u64>,
    pub day_closed: bool,
    pub clock: u64,
    last_timer: u64,
    pub market: Market,
    pub bad_ticks: u64,
    pub snapshots: VecDeque<(Digest, Snapshot)>,
    pub certs: BTreeMap<String, Certified>,
    pub redo: BTreeMap<String, u32>,
    pub stats: Stats,
    pub nonce: u64,
    loader: VerifierLoader,
    /// The approval file last looked at, and why it was refused.
    pub refused: Option<(Digest, String)>,
    pub reasons: BTreeMap<u32, &'static str>,
    exiting: BTreeSet<u32>,
    /// Why each leg is being sold, as the report names it.
    exit_why: BTreeMap<u32, &'static str>,
    dirty: bool,
    pub failed: Option<String>,
    /// Lines for the person's terminal.
    pub notes: Vec<String>,
    /// (decide, save) nanoseconds of each tick that led to an order.
    pub timings: Vec<(u64, u64)>,
}

/// The report's word for a way out.
fn exit_word(why: ExitReason) -> &'static str {
    match why {
        ExitReason::Stop => "STOP",
        ExitReason::Target => "TARGET",
        ExitReason::Rescue => "RESCUE",
        ExitReason::Kill => "KILL",
        ExitReason::Flatten => "DAY_END",
        ExitReason::LateFill => "LATE_FILL",
    }
}

/// Floor and grant together. A buy needs both; if the grant refuses, the
/// floor's reservation is undone.
pub struct Gate<'a> {
    pub floor: &'a mut FloorBook,
    pub grant: Option<&'a mut RunGrant>,
    pub core: &'a PlanCore,
    pub released: &'a mut BTreeMap<String, (u64, Digest)>,
    pub killed: bool,
    pub now: u64,
}

impl RiskGate for Gate<'_> {
    fn allow_buy(&mut self, order: &OrderIntent) -> Result<(), Refusal> {
        let no_grant = || Refusal::new("GRANT_NOT_OPEN", "the approval could not be checked");
        let grant = self.grant.as_deref_mut().ok_or_else(no_grant)?;
        let body = order_body(order);
        let request = (self.core.step_request(body.as_bytes()))
            .ok_or_else(|| Refusal::new("ORDER_BYTES", "not a step of this plan"))?;
        self.floor.reserve_buy(order)?;
        match grant.release(&request, self.now) {
            grant::Decision::Released { seq, .. } => {
                let row = (seq, request.wire_digest);
                self.released.insert(order.client_order_id.clone(), row);
                Ok(())
            }
            grant::Decision::Held { code } => {
                self.floor.on_reject(&order.client_order_id)?;
                Err(Refusal::new(code, "outside the approved run"))
            }
        }
    }
    /// The floor hears of every order's end from the venue itself.
    fn release_buy(&mut self, _: &OrderIntent, _: u64) {}
    fn exits_required(&self) -> bool {
        self.floor.status() != Status::Trading
    }
    fn killed(&self) -> bool {
        self.killed
    }
}

/// The bytes that leave must be the bytes that were released.
pub fn same_bytes(released: &BTreeMap<String, (u64, Digest)>, id: &str, body: &[u8]) -> bool {
    released.get(id).is_some_and(|r| r.1 == sha256(body))
}

fn small(v: i128) -> i64 {
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
}

fn load<T: serde::de::DeserializeOwned>(v: &Values, key: &str) -> Result<T, String> {
    let value = v.get(key).cloned().unwrap_or(Value::Null);
    serde_json::from_value(value).map_err(|_| format!("TRADE_STATE_CORRUPT: {key}"))
}

impl Engine {
    /// Starts the money life in `dir`, or continues the one that is there. The
    /// amounts in `terms` count only for the first start; `fixed` says that the
    /// person typed them, and then they must match.
    pub fn open(
        dir: &Path,
        terms: Terms,
        fixed: bool,
        loader: VerifierLoader,
    ) -> Result<Self, String> {
        let (journal, v) = Journal::open(&dir.join("engine.journal"))?;
        let fresh = v.is_empty();
        let saved = if fresh {
            terms.clone()
        } else {
            load(&v, "terms")?
        };
        if saved.live_prices != terms.live_prices {
            return Err("TRADE_SOURCE_MIXED".into());
        }
        if fixed && (saved.capital, saved.max_loss) != (terms.capital, terms.max_loss) {
            return Err("TRADE_TERMS_FIXED".into());
        }
        let (policy, table) = saved.parts()?;
        let session = Session::nse(&HOLIDAYS).map_err(code)?;
        let mut e = Self {
            dir: dir.into(),
            floor: FloorBook::new(policy.clone(), table.clone()).map_err(code)?,
            terms: saved,
            limits: Limits::default(),
            source: String::new(),
            instruments: BTreeMap::new(),
            session,
            cfg: ExecConfig::default(),
            journal,
            venue: None,
            table: table.clone(),
            used: UsedRuns::new(sha256),
            approvals: None,
            active: None,
            pending: None,
            carry: BTreeMap::new(),
            traded: BTreeSet::new(),
            killed: false,
            day: None,
            day_closed: false,
            clock: 0,
            last_timer: 0,
            market: Market::default(),
            bad_ticks: 0,
            snapshots: VecDeque::new(),
            certs: BTreeMap::new(),
            redo: BTreeMap::new(),
            stats: Stats::default(),
            nonce: 0,
            loader,
            refused: None,
            reasons: BTreeMap::new(),
            exiting: BTreeSet::new(),
            exit_why: BTreeMap::new(),
            dirty: false,
            failed: None,
            notes: Vec::new(),
            timings: Vec::new(),
        };
        if fresh {
            let start = small(i128::from(e.terms.capital));
            (e.stats.peak, e.stats.max_drawdown) = (start, 0);
        } else {
            let book: String = load(&v, "floor")?;
            e.floor = FloorBook::from_record(&book, &policy, &table, sha256).map_err(code)?;
            let used: String = load(&v, "used")?;
            e.used = UsedRuns::from_record(&used, sha256).map_err(code)?;
            e.carry = load(&v, "carry")?;
            e.traded = load(&v, "traded")?;
            e.killed = load(&v, "killed")?;
            e.day = load(&v, "day")?;
            e.day_closed = load(&v, "dayClosed")?;
            e.clock = load(&v, "clock")?;
            e.stats = load(&v, "stats")?;
            e.nonce = load(&v, "nonce")?;
            let plan: Option<Plan> = load(&v, "pending")?;
            if let Some(p) = plan.filter(Plan::intact) {
                let run = p.run_plan()?;
                e.pending = Some((p, run));
            }
            e.load_active(&v)?;
        }
        e.save_all("start")?;
        Ok(e)
    }

    fn load_active(&mut self, v: &Values) -> Result<(), String> {
        let saved: Option<(Plan, ApprovalFile)> = load(v, "active")?;
        let Some((plan, approval)) = saved else {
            return Ok(());
        };
        if !plan.intact() {
            return Err("TRADE_STATE_CORRUPT: active".into());
        }
        let record: String = load(v, "program")?;
        let program = Program::from_record(&record, &plan.core.spec(), &self.session, &self.cfg)
            .map_err(code)?;
        let log: Option<String> = load(v, "grant")?;
        let grant = log.ok_or("GRANT_NOT_OPEN".to_string()).and_then(|log| {
            let verifier = (self.loader)()?;
            RunGrant::resume(
                plan.run_plan()?,
                &approval.read()?,
                verifier.as_ref(),
                &log,
                self.clock,
                &mut self.used,
            )
            .map_err(code)
        });
        if let Err(why) = &grant {
            self.notes.push(format!(
                "Approval dobara check nahi hua ({why}): sirf bechna chalega."
            ));
        }
        let mut released = BTreeMap::new();
        if let Ok(g) = &grant {
            for line in g.audit() {
                if let grant::Event::Released { step_id, wire, .. } = &line.event {
                    let leg = plan.core.legs.iter();
                    let mut leg = leg.filter(|l| format!("buy-{}", l.leg_id) == *step_id);
                    if let Some(l) = leg.next() {
                        let id = plan.core.entry(l).client_order_id;
                        released.insert(id, (line.seq, *wire));
                    }
                }
            }
        }
        self.active = Some(Active {
            plan,
            approval,
            program,
            grant: grant.ok(),
            released,
        });
        Ok(())
    }

    // ------------------------------------------------------------- saving

    fn state(&self, all: bool) -> Map<String, Value> {
        let mut set = Map::new();
        let mut put = |k: &str, v: Value| {
            set.insert(k.into(), v);
        };
        put("floor", json!(self.floor.to_record(sha256)));
        put("clock", json!(self.clock));
        put("stats", json!(self.stats));
        put("killed", json!(self.killed));
        put("carry", json!(self.carry));
        put("traded", json!(self.traded));
        if let Some(a) = &self.active {
            put("program", json!(a.program.to_record()));
            put("grant", json!(a.grant.as_ref().map(RunGrant::to_record)));
        }
        if all {
            let active = self.active.as_ref().map(|a| (&a.plan, &a.approval));
            put("active", json!(active));
            put("pending", json!(self.pending.as_ref().map(|p| &p.0)));
            put("terms", json!(self.terms));
            put("used", json!(self.used.to_record()));
            put("day", json!(self.day));
            put("dayClosed", json!(self.day_closed));
            put("nonce", json!(self.nonce));
        }
        set
    }

    fn save(&mut self, why: &str, all: bool) -> Result<(), String> {
        let set = self.state(all);
        let done = self.journal.append(why, self.clock, set);
        match &done {
            Ok(()) => self.dirty = false,
            // Without a record nothing may be sent, so everything stops here.
            Err(e) => self.fail(e.clone()),
        }
        done
    }

    pub fn save_all(&mut self, why: &str) -> Result<(), String> {
        self.save(why, true)
    }

    fn fail(&mut self, why: String) {
        self.killed = true;
        if self.failed.is_none() {
            self.notes.push(format!("ENGINE RUK GAYA: {why}"));
            self.failed = Some(why);
        }
    }

    fn alarm(&mut self, why: &str) {
        self.dirty = true;
        if !self.killed {
            self.killed = true;
            self.notes
                .push(format!("KILL: {why}. Ab koi kharid nahi, sirf bechna."));
        }
    }

    // --------------------------------------------------------- the market

    /// Connects a source. `history` fills the charts and nothing else.
    pub fn attach(
        &mut self,
        source: String,
        list: Vec<Instrument>,
        history: &[Tick],
    ) -> Result<(), String> {
        self.source = source;
        self.instruments = list.into_iter().map(|i| (i.symbol.clone(), i)).collect();
        for t in history {
            self.market.note(t);
        }
        if let Some(day) = self.day {
            // Also for a finished day: the report counts its orders.
            self.open_venue(day)?;
            if self.day_closed {
                return Ok(());
            }
            self.write_pending()?;
            // Asks at once about every order that was at the venue.
            self.timer();
            self.flush();
        }
        Ok(())
    }

    fn open_venue(&mut self, day: u64) -> Result<(), String> {
        self.venue = None; // lets go of the file lock first
        let session = replay::Session::on_day(day).map_err(code)?;
        let list: Vec<Instrument> = self.instruments.values().cloned().collect();
        let path = self.dir.join("venue.journal");
        self.venue = Some(PaperVenue::open(&path, session, &list)?);
        Ok(())
    }

    fn usable(&self, t: &Tick) -> bool {
        self.instruments.get(&t.symbol).is_some_and(|i| {
            t.price_paise > 0
                && (i.lower_circuit_paise..=i.upper_circuit_paise).contains(&t.price_paise)
        })
    }

    pub fn on_tick(&mut self, t: &Tick, now_ms: u64) {
        let started = Instant::now();
        self.on_clock(now_ms);
        if self.failed.is_some() {
            return;
        }
        if !self.usable(t) || t.ts_ms > self.clock + self.cfg.max_future_skew_ms {
            self.bad_ticks += 1;
            return;
        }
        let new = self.market.note(t);
        let Some(venue) = self.venue.as_mut().filter(|_| !self.day_closed) else {
            return;
        };
        if !new {
            self.bad_ticks += 1;
            return;
        }
        match venue.on_tick(t) {
            Ok(fills) => fills.iter().for_each(|f| self.on_fill(f)),
            Err(r) if r.code == "TRADE_JOURNAL_IO" => return self.fail(r.code.into()),
            Err(_) => self.bad_ticks += 1,
        }
        let before = self.floor.status();
        let after = self.floor.mark(std::slice::from_ref(t)).status;
        if before != after {
            self.dirty = true;
            self.notes.push(
                "RESCUE: loss had ke paas pahunch gaya. Sab bech rahe hain, nayi kharid band."
                    .into(),
            );
        }
        self.track_equity();
        self.run(Some(t), started);
        self.sell_leftovers();
        self.flush();
    }

    /// Exchange candles fill the charts. They never set the last price, so no
    /// order, stop or limit can come from one.
    pub fn on_candles(&mut self, list: &[Candle]) {
        let Some(day) = self.day else { return };
        for c in list
            .iter()
            .filter(|c| self.instruments.contains_key(&c.symbol))
        {
            self.market.take_candle(c, day, self.clock);
        }
        self.market.merge_candles();
    }

    /// Moves time forward. Every skipped second still gets its timer, so exits
    /// and cancels happen even when no tick comes.
    pub fn on_clock(&mut self, now_ms: u64) {
        if self.failed.is_some() {
            return;
        }
        let Some((day, _)) = ist(now_ms) else { return };
        if self.day.is_none_or(|d| day > d) {
            if self.session.trading_day(day) {
                if let Err(why) = self.begin_day(day, now_ms) {
                    return self.fail(why);
                }
            } else {
                self.finish_open_day();
            }
        }
        while now_ms > self.clock {
            if self.venue.is_none() || self.day_closed || self.failed.is_some() {
                self.clock = now_ms;
                break;
            }
            let next = now_ms.min(self.last_timer + TIMER_MS);
            self.clock = next.max(self.clock + 1);
            if self.clock - self.last_timer >= TIMER_MS {
                self.timer();
            }
        }
        self.flush();
    }

    fn timer(&mut self) {
        self.last_timer = self.clock;
        if self.venue.is_none() || self.day_closed || self.failed.is_some() {
            return;
        }
        if self.past_close() {
            return self.close_day("close");
        }
        self.run(None, Instant::now());
        self.sell_leftovers();
    }

    fn past_close(&self) -> bool {
        match (ist(self.clock), self.day) {
            (Some((day, t)), Some(d)) => day > d || (day == d && t >= CLOSE_MS),
            _ => false,
        }
    }

    // ----------------------------------------------------------- the days

    fn finish_open_day(&mut self) {
        if self.venue.is_some() && !self.day_closed {
            self.close_day("close");
        }
    }

    fn begin_day(&mut self, day: u64, now_ms: u64) -> Result<(), String> {
        if self.day.is_some() {
            if !self.day_closed {
                if self.venue.is_none() {
                    self.open_venue(self.day.unwrap_or(day))?;
                }
                self.close_day("late-close");
                if let Some(why) = self.failed.clone() {
                    return Err(why);
                }
            }
            match self.floor.open_day() {
                Ok(()) => {}
                Err(r) if r.code == "FLOOR_ENDED" => {
                    self.notes.push(
                        "Trading khatam: floor ke upar itna paisa nahi bacha ki ek bhi trade ho sake."
                            .into(),
                    );
                    self.clock = now_ms;
                    (self.day, self.day_closed) = (Some(day), true);
                    return Ok(());
                }
                Err(r) => return Err(code(r)),
            }
        }
        self.day = Some(day);
        self.day_closed = false;
        self.killed = false;
        (self.clock, self.last_timer) = (now_ms, now_ms);
        self.market = Market::default();
        self.snapshots.clear();
        self.certs.clear();
        self.redo.clear();
        let equity = small(self.floor.equity());
        self.stats.days.push(DayStat {
            day,
            source: self.source.clone(),
            start_equity: equity,
            equity,
            peak: equity,
            charges_before: small(self.floor.charges_paid()),
            squareoff_before: small(self.floor.squareoff_paid()),
            price_floor_held: true,
            all_charges_floor_held: true,
            ..DayStat::default()
        });
        self.open_venue(day)?;
        self.save_all("day")?;
        self.notes.push(format!(
            "{} shuru. Equity {} (paper).",
            text::date(day),
            text::rs(equity)
        ));
        Ok(())
    }

    /// End of the session, or of the data. What could not be sold is charged
    /// the broker's square-off fee and is sold first thing on the next day.
    pub fn close_day(&mut self, why: &str) {
        if self.day_closed {
            return;
        }
        let open = self.venue.as_ref().map_or(Vec::new(), |v| v.open_ids());
        for id in open {
            self.cancel(&id);
        }
        let held = self.held();
        for symbol in &held {
            if let Ok(fee) = self.floor.charge_squareoff(symbol) {
                self.notes.push(format!(
                    "{symbol} bik nahi paaya. Auto square-off fees {} lagi (paper).",
                    text::rs(fee)
                ));
            }
        }
        if let Some(mut a) = self.active.take() {
            if let Some(g) = &mut a.grant {
                g.revoke(self.clock);
            }
        }
        self.pending = None;
        self.clear_pending_files();
        let mode = if held.is_empty() {
            Overnight::MustBeFlat
        } else {
            Overnight::CarryPositions
        };
        if let Err(r) = self.floor.close_day(mode) {
            return self.fail(code(r));
        }
        self.day_closed = true;
        self.track_equity();
        if let Some(d) = self.stats.days.last_mut() {
            d.closed = true;
            self.notes.push(format!(
                "Din khatam. Equity {} (paper). Charges {}, square-off fees {}.",
                text::rs(d.equity),
                text::rs(d.charges),
                text::rs(d.squareoff_fees)
            ));
        }
        let _ = self.save_all(why);
    }

    /// Symbols with shares in the book.
    pub fn held(&self) -> Vec<String> {
        let held = self.traded.iter().filter(|s| self.floor.held(s) > 0);
        held.cloned().collect()
    }

    /// Something is held or may still be bought.
    pub fn exposed(&self) -> bool {
        !self.held().is_empty()
            || !self.floor.unknown_orders().is_empty()
            || (self.venue.as_ref()).is_some_and(|v| !v.open_ids().is_empty())
    }

    fn track_equity(&mut self) {
        let equity = small(self.floor.equity());
        self.stats.peak = self.stats.peak.max(equity);
        self.stats.max_drawdown = self.stats.max_drawdown.max(self.stats.peak - equity);
        if let Some(d) = self.stats.days.last_mut() {
            d.equity = equity;
            d.peak = d.peak.max(equity);
            d.max_drawdown = d.max_drawdown.max(d.peak - equity);
            d.charges = small(self.floor.charges_paid()) - d.charges_before;
            d.squareoff_fees = small(self.floor.squareoff_paid()) - d.squareoff_before;
            d.price_floor_held = self.floor.price_floor_held();
            d.all_charges_floor_held = self.floor.all_charges_floor_held();
        }
    }

    // --------------------------------------------------------- the orders

    /// One pass of the program, on a tick or on the timer.
    fn run(&mut self, tick: Option<&Tick>, started: Instant) {
        let Some(a) = &mut self.active else { return };
        let mut out = Vec::new();
        let mut gate = Gate {
            floor: &mut self.floor,
            grant: a.grant.as_mut(),
            core: &a.plan.core,
            released: &mut a.released,
            killed: self.killed,
            now: self.clock,
        };
        match tick {
            Some(t) => a.program.on_tick(t, self.clock, &mut gate, &mut out),
            None => a.program.on_timer(self.clock, &mut gate, &mut out),
        }
        for d in a.program.decisions() {
            self.reasons.insert(d.leg_id, d.reason.code());
            if let Reason::ExitSent(why) = d.reason {
                self.exit_why.insert(d.leg_id, exit_word(why));
            }
            let leaving = matches!(
                d.reason,
                Reason::ExitSent(_) | Reason::ExitCannotFill(_) | Reason::CancelSent
            );
            // The decision to leave must survive a restart.
            self.dirty |= leaving && self.exiting.insert(d.leg_id);
        }
        if !out.is_empty() {
            self.act(&out, started);
        }
    }

    fn act(&mut self, emits: &[Emit], started: Instant) {
        let mut sends = Vec::new();
        for e in emits.iter().filter(|e| e.kind == EmitKind::Order) {
            let Some(a) = &self.active else { return };
            let id = &e.intent.client_order_id;
            let body = a.program.bytes(e).map(<[u8]>::to_vec).unwrap_or_default();
            let refused = match e.purpose {
                Purpose::Entry if !same_bytes(&a.released, id, &body) => {
                    Some("ORDER_BYTES_MISMATCH")
                }
                Purpose::Entry => None,
                Purpose::Exit => self.floor.reserve_sell(&e.intent).err().map(|r| r.code),
            };
            match refused {
                None => {
                    self.traded.insert(e.intent.symbol.clone());
                    let why = match e.purpose {
                        Purpose::Entry => "PLAN",
                        Purpose::Exit => self.exit_why.get(&e.leg_id).copied().unwrap_or(""),
                    };
                    sends.push((id.clone(), body, why));
                }
                Some(why) => {
                    self.reasons.insert(e.leg_id, why);
                    self.not_sent(id);
                    if why == "ORDER_BYTES_MISMATCH" || why == "SELL_EXCEEDS_HOLDING" {
                        self.alarm(why);
                    }
                }
            }
        }
        let cancels = emits.iter().filter(|e| e.kind == EmitKind::Cancel);
        let cancels: Vec<_> = cancels.map(|e| &e.intent.client_order_id).collect();
        if !(sends.is_empty() && cancels.is_empty()) {
            let decided = started.elapsed();
            if self.save("act", false).is_err() {
                // Not on record, so not sent.
                sends.iter().for_each(|(id, ..)| self.not_sent(id));
                return;
            }
            if !sends.is_empty() && self.timings.len() < MAX_TIMINGS {
                let total = started.elapsed();
                let (a, b) = (decided.as_nanos(), (total - decided).as_nanos());
                self.timings.push((a as u64, b as u64));
            }
        }
        for (id, body, why) in sends {
            self.send(&id, &body, why);
        }
        for id in cancels {
            self.cancel(id);
        }
        for e in emits.iter().filter(|e| e.kind == EmitKind::Reconcile) {
            let id = &e.intent.client_order_id;
            if let Some(truth) = self.venue.as_ref().map(|v| v.truth(id)) {
                self.apply_truth(id, truth);
            }
        }
    }

    fn send(&mut self, id: &str, body: &[u8], why: &str) {
        let clock = self.clock;
        let Some(venue) = &mut self.venue else { return };
        if let Err(r) = venue.submit(body, clock, why) {
            self.not_sent(id);
            if r.code == "TRADE_JOURNAL_IO" {
                self.fail(r.code.into());
            } else {
                self.notes
                    .push(format!("Order venue ne nahi liya: {}", r.code));
            }
        }
    }

    /// The venue never had this order, so nothing can have filled.
    fn not_sent(&mut self, id: &str) {
        self.dirty = true;
        // Refused only for an exit that the floor itself never reserved.
        let _ = self.floor.on_reject(id);
        self.tell_program(id, OrderEvent::Rejected);
        self.settle(id, false);
    }

    fn cancel(&mut self, id: &str) {
        let clock = self.clock;
        let Some(venue) = &mut self.venue else { return };
        match venue.cancel(id, clock) {
            Ok(_) => {
                let truth = venue.truth(id);
                self.apply_truth(id, truth);
            }
            Err(r) => self.fail(r.code.into()),
        }
    }

    /// True if the program knows this order.
    fn tell_program(&mut self, id: &str, event: OrderEvent) -> bool {
        let Some(a) = &mut self.active else {
            return false;
        };
        let mut gate = Gate {
            floor: &mut self.floor,
            grant: None,
            core: &a.plan.core,
            released: &mut a.released,
            killed: self.killed,
            now: self.clock,
        };
        match a.program.on_order_event(id, event, &mut gate) {
            Ok(()) => true,
            Err(r) => {
                if r.code != "ORDER_NOT_CURRENT" {
                    self.alarm(r.code);
                }
                false
            }
        }
    }

    pub fn on_fill(&mut self, f: &Fill) {
        self.dirty = true;
        if let Err(r) = self.floor.on_fill(&f.id, f.cum_qty, f.price_paise) {
            return self.alarm(r.code);
        }
        let total_qty = f.cum_qty;
        let known = self.tell_program(&f.id, OrderEvent::Filled { total_qty });
        let carried = self.carry_of(&f.id).is_some();
        if !known && !carried {
            // The floor has booked it, so no exit can sell more than is held.
            self.alarm("FILL_ON_OLD_ORDER");
        }
        let order = self.venue.as_ref().and_then(|v| v.orders().get(&f.id));
        if let Some(o) = order.cloned() {
            self.notes.push(format!(
                "{} {}: {} share {} par (paper).",
                if o.buy { "Kharida" } else { "Becha" },
                o.symbol,
                f.cum_qty,
                text::rs(f.price_paise)
            ));
            if o.done {
                self.order_over(&f.id, true);
            }
        }
    }

    fn apply_truth(&mut self, id: &str, t: VenueTruth) {
        self.dirty = true;
        if let Err(r) = self.floor.on_reconciled(id, t) {
            if r.code != "FLOOR_UNKNOWN_ORDER" {
                self.alarm(r.code);
            }
        }
        let event = match (t.done, t.cum_qty) {
            (true, total_filled) => OrderEvent::Cancelled { total_filled },
            (false, 0) => OrderEvent::Accepted,
            (false, total_qty) => OrderEvent::Filled { total_qty },
        };
        self.tell_program(id, event);
        if t.done {
            self.order_over(id, t.cum_qty > 0);
        }
    }

    fn order_over(&mut self, id: &str, filled: bool) {
        self.settle(id, filled);
        if let Some(symbol) = self.carry_of(id) {
            if let Some(c) = self.carry.get_mut(&symbol) {
                c.live = None;
            }
        }
    }

    fn settle(&mut self, id: &str, done: bool) {
        let clock = self.clock;
        if let Some(a) = &mut self.active {
            if let (Some((seq, _)), Some(g)) = (a.released.get(id), &mut a.grant) {
                // A second report of the same end is refused and changes nothing.
                let _ = g.settle(*seq, done, clock);
            }
        }
    }

    fn flush(&mut self) {
        if self.dirty && self.failed.is_none() {
            let _ = self.save("result", false);
        }
    }

    // ------------------------------------------------- yesterday's shares

    fn carry_of(&self, id: &str) -> Option<String> {
        let mut rows = self.carry.iter();
        rows.find(|(_, c)| c.live.as_deref() == Some(id))
            .map(|(s, _)| s.clone())
    }

    /// Sells shares that no program looks after, one order per symbol.
    fn sell_leftovers(&mut self) {
        if self.active.is_some() || !self.session.phase(self.clock).market_open() {
            return;
        }
        for symbol in self.held() {
            let c = self.carry.get(&symbol).cloned().unwrap_or_default();
            let (Some(i), Some(last)) = (self.instruments.get(&symbol), self.market.last(&symbol))
            else {
                continue;
            };
            let waited = self.clock.saturating_sub(c.at_ms);
            let fresh = self.clock.saturating_sub(last.ts_ms) <= self.cfg.exit_max_tick_age_ms;
            if !fresh || waited < self.cfg.exit_reprice_ms {
                continue;
            }
            let cut = (last.price_paise * self.cfg.exit_slippage_bps).div_ceil(10_000);
            let raw = last.price_paise.saturating_sub(cut);
            let limit = (raw / i.tick_paise * i.tick_paise)
                .max(i.lower_circuit_paise.div_ceil(i.tick_paise).max(1) * i.tick_paise);
            if let Some(id) = &c.live {
                if limit < c.limit {
                    self.cancel(id);
                }
                continue;
            }
            let attempt = c.attempt + 1;
            let order = OrderIntent {
                client_order_id: format!("cx{}-{symbol}-{attempt}", self.day.unwrap_or(0)),
                symbol: symbol.clone(),
                side: Side::Sell,
                qty: self.floor.held(&symbol),
                limit_paise: limit,
            };
            let ok = self.floor.reserve_sell(&order).is_ok();
            let row = Carry {
                attempt,
                live: ok.then(|| order.client_order_id.clone()),
                limit,
                at_ms: self.clock,
            };
            self.carry.insert(symbol, row);
            if ok && self.save("act", false).is_ok() {
                self.send(
                    &order.client_order_id,
                    order_body(&order).as_bytes(),
                    "EARLIER_DAY",
                );
                let arrived = (self.venue.as_ref())
                    .is_some_and(|v| v.orders().contains_key(&order.client_order_id));
                if !arrived {
                    self.order_over(&order.client_order_id, false);
                }
            }
        }
    }

    // ------------------------------------------------ kill, plan, approval

    /// Always works, also when the disk does not: it only makes things safer.
    pub fn kill(&mut self, who: &str) {
        self.pending = None;
        self.clear_pending_files();
        self.alarm(who);
        if self.failed.is_none() && self.save_all("kill").is_ok() && !self.day_closed {
            self.timer();
            self.flush();
        }
    }

    pub fn can_plan(&self) -> Result<(), &'static str> {
        if self.failed.is_some() {
            return Err("TRADE_ENGINE_FAILED");
        }
        if self.killed {
            return Err("TRADE_KILLED");
        }
        match self.floor.status() {
            Status::Trading => {}
            Status::Rescue => return Err("TRADE_RESCUE"),
            Status::Ended => return Err("TRADE_ENDED"),
        }
        if self.exposed() {
            return Err("TRADE_PLAN_ACTIVE");
        }
        let today = ist(self.clock).map(|d| d.0) == self.day;
        let phase = self.session.phase(self.clock);
        if self.day_closed || !today || !matches!(phase, Phase::PreOpen | Phase::Entry) {
            return Err("TRADE_SESSION_OVER");
        }
        Ok(())
    }

    /// Makes `plan` the only plan that can be approved.
    pub fn offer(&mut self, plan: Plan) -> Result<(), String> {
        let run = plan.run_plan()?;
        self.forget_shared();
        self.nonce = plan.core.nonce;
        self.pending = Some((plan, run));
        self.refused = None;
        if let Some(d) = self.stats.days.last_mut() {
            d.plans += 1;
        }
        self.save_all("plan")?;
        self.write_pending()
    }

    /// "No trade" is the whole answer, so a plan that still waits is taken
    /// back with its files. Gives the code of that plan.
    pub fn note_no_trade(&mut self) -> Option<String> {
        if let Some(d) = self.stats.days.last_mut() {
            d.no_trades += 1;
        }
        self.forget_shared();
        let back = self.pending.take().map(|(plan, _)| plan.code());
        if let Some(code) = &back {
            self.refused = None;
            self.clear_pending_files();
            self.notes.push(format!(
                "Plan {code} wapas le liya gaya: ab faisla hai, koi trade nahi. Ise approve mat karo."
            ));
        }
        let _ = self.save_all("no-trade");
        back
    }

    fn clear_pending_files(&self) {
        for entry in std::fs::read_dir(self.dir.join("pending"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }

    fn write_pending(&self) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        self.clear_pending_files();
        let Some((plan, run)) = &self.pending else {
            return Ok(());
        };
        let words = pending::full_text(run, &plan.text)?;
        let dir = self.dir.join("pending");
        let (tmp, path) = (
            dir.join("new.tmp"),
            dir.join(format!("{}.plan", plan.code())),
        );
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut f| f.write_all(pending::encode(run, &words).as_bytes()))
            .and_then(|()| std::fs::rename(&tmp, &path))
            .map_err(|_| "TRADE_STATE_IO".to_string())?;
        if let Some(user) = &self.approvals {
            let bytes = pending::encode(run, &words);
            // A restart offers the same plan again; the file is written once.
            let old = files::read(
                user,
                files::PENDING,
                "run",
                &plan.code(),
                files::MAX_PENDING,
            );
            if old.ok().as_deref() != Some(bytes.as_bytes()) {
                files::write(user, files::PENDING, "run", &plan.code(), bytes.as_bytes())
                    .map_err(code)?;
            }
        }
        Ok(())
    }

    /// Removes the pending plan and any approval of it from the shared place.
    fn forget_shared(&self) {
        if let (Some(user), Some((plan, _))) = (&self.approvals, &self.pending) {
            files::forget(user, "run", &plan.code());
        }
    }

    fn read_approval(&self) -> Option<Vec<u8>> {
        match &self.approvals {
            Some(user) => {
                let code = self.pending.as_ref()?.0.code();
                files::read(user, files::SIGNED, "run", &code, files::MAX_APPROVAL).ok()
            }
            None => read_small(&self.approval_path()?),
        }
    }

    pub fn approval_path(&self) -> Option<PathBuf> {
        let code = self.pending.as_ref()?.0.code();
        Some(self.dir.join("approved").join(format!("{code}.approval")))
    }

    /// Looks for the person's approval of the plan that is pending right now.
    /// An approval of any other plan is never even read.
    pub fn poll_approval(&mut self) {
        let Some(raw) = self.read_approval() else {
            return;
        };
        let print = sha256(&raw);
        let waiting =
            |why: &str| why.starts_with("HUMAN_KEY_") || why.starts_with("TRADE_PLAN_ACTIVE");
        if (self.refused.as_ref()).is_some_and(|(d, why)| *d == print && !waiting(why)) {
            return;
        }
        let path = self.approval_path();
        if let Err(why) = self.start_run(&raw) {
            if self.refused.as_ref().map(|r| &r.1) != Some(&why) {
                self.notes.push(format!("Approval nahi chala: {why}"));
            }
            self.refused = Some((print, why));
        } else if let Some(path) = path {
            let _ = std::fs::remove_file(path);
        }
    }

    fn start_run(&mut self, raw: &[u8]) -> Result<(), String> {
        self.can_plan()?;
        let file: ApprovalFile =
            serde_json::from_slice(raw).map_err(|_| "TRADE_APPROVAL_INVALID")?;
        let approval = file.read()?;
        let verifier = (self.loader)()?;
        let Some((plan, run)) = self.pending.clone() else {
            return Err("TRADE_NO_PENDING_PLAN".into());
        };
        // The limits the person read must still be the limits in force.
        let core = &plan.core;
        if core.floor_policy != plan::policy_digest(self.floor.policy())
            || core.charges != plan::charges_digest(&self.table)
            || core.session != plan::session_digest(&self.session, &self.cfg)
            || !plan.intact()
        {
            return Err("GRANT_PLAN_MISMATCH: the limits changed".into());
        }
        let program = plan.compile(&self.session, &self.cfg)?;
        let grant = RunGrant::open(
            run,
            &approval,
            verifier.as_ref(),
            self.clock,
            &mut self.used,
        )
        .map_err(code)?;
        if let Some(g) = self.active.as_mut().and_then(|a| a.grant.as_mut()) {
            g.revoke(self.clock);
        }
        self.notes.push(format!(
            "Plan {} approve ho gaya. Program chal raha hai.",
            plan.code()
        ));
        self.active = Some(Active {
            plan,
            approval: file,
            program,
            grant: Some(grant),
            released: BTreeMap::new(),
        });
        self.forget_shared();
        self.pending = None;
        self.reasons.clear();
        self.exiting.clear();
        self.exit_why.clear();
        // On disk before the first step, or the approval could be used twice.
        self.save_all("approved")?;
        self.clear_pending_files();
        Ok(())
    }

    #[cfg(test)]
    pub fn break_journal(&mut self) {
        self.journal.break_for_test();
    }
}

/// A small regular file, not through a link.
fn read_small(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut raw = Vec::new();
    file.take(MAX_APPROVAL_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    (raw.len() as u64 <= MAX_APPROVAL_BYTES).then_some(raw)
}
