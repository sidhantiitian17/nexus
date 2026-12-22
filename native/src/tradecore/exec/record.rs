//! A program's state as strict text, for the journal and for restarts.

use super::super::types::Refusal;
use super::session::Session;
use super::wire::{hex, number};
use super::*;
use std::fmt::Write as _;

/// Everything that was approved, as text, so a record only loads into the very
/// same plan, session and settings.
pub(super) fn describe(spec: &ProgramSpec, session: &Session, cfg: &ExecConfig) -> String {
    let mut s = format!(
        "nexus-exec-1\nplan {} {} {}\n{}\n{cfg:?}\n",
        hex(&spec.plan_digest),
        spec.valid_from_ms,
        spec.valid_until_ms,
        session.describe()
    );
    for leg in &spec.legs {
        let _ = writeln!(s, "{leg:?}");
    }
    s
}

const ORDER_CODES: [(Order, u64); 4] = [
    (Order::Idle, 0),
    (Order::Live, 1),
    (Order::Unknown, 2),
    (Order::Ended, 3),
];
const LEG_FIELDS: usize = 17;
const HEAD_FIELDS: usize = 2 + MAX_ORDERS_PER_SEC;

fn order_code(o: Order) -> u64 {
    ORDER_CODES.iter().find(|c| c.0 == o).map_or(0, |c| c.1)
}

fn order_from(code: Option<u64>) -> Option<Order> {
    let code = code?;
    ORDER_CODES.iter().find(|c| c.1 == code).map(|c| c.0)
}

fn reason_code(r: ExitReason) -> Option<u64> {
    let at = EXIT_REASONS.iter().position(|x| *x == r)?;
    u64::try_from(at).ok()
}

fn push_line(out: &mut String, tag: &str, fields: &[Option<u64>]) {
    out.push_str(tag);
    for f in fields {
        let _ = match f {
            Some(v) => write!(out, " {v}"),
            None => write!(out, " -"),
        };
    }
    out.push('\n');
}

fn read_line<const N: usize>(line: Option<&str>, tag: &str) -> Option<[Option<u64>; N]> {
    let mut words = line?.split(' ');
    if words.next()? != tag {
        return None;
    }
    let mut fields = [None; N];
    for f in &mut fields {
        *f = match words.next()? {
            "-" => None,
            w => Some(number(w)?),
        };
    }
    words.next().is_none().then_some(fields)
}

impl LegState {
    fn fields(&self) -> [Option<u64>; LEG_FIELDS] {
        [
            Some(order_code(self.entry)),
            Some(order_code(self.exit)),
            Some(self.bought),
            Some(self.sold),
            Some(self.exit_qty),
            Some(self.exit_limit),
            Some(self.exit_filled),
            Some(self.attempt),
            self.exit_reason.and_then(reason_code),
            Some(self.last_ts),
            Some(self.last_price),
            Some(self.last_volume),
            self.exit_sent_at,
            self.entry_cancel_at,
            self.exit_cancel_at,
            self.asked_at,
            self.reported_at,
        ]
    }

    fn from_fields(f: [Option<u64>; LEG_FIELDS]) -> Option<Self> {
        let [entry, exit, bought, sold, exit_qty, exit_limit, exit_filled, attempt, why, last_ts, last_price, last_volume, exit_sent_at, entry_cancel_at, exit_cancel_at, asked_at, reported_at] =
            f;
        let exit_reason = match why {
            None => None,
            Some(code) => Some(*EXIT_REASONS.get(usize::try_from(code).ok()?)?),
        };
        Some(Self {
            entry: order_from(entry)?,
            exit: order_from(exit)?,
            bought: bought?,
            sold: sold?,
            exit_qty: exit_qty?,
            exit_limit: exit_limit?,
            exit_filled: exit_filled?,
            attempt: attempt?,
            exit_reason,
            last_ts: last_ts?,
            last_price: last_price?,
            last_volume: last_volume?,
            exit_sent_at,
            entry_cancel_at,
            exit_cancel_at,
            asked_at,
            reported_at,
        })
    }

    /// Could this program have reached this state?
    pub(super) fn plausible(&self, leg: &Leg) -> bool {
        let entry_ok = match self.entry {
            Order::Idle => self.bought == 0 && self.exit_reason.is_none(),
            Order::Live | Order::Unknown => self.bought < leg.qty,
            Order::Ended => self.bought <= leg.qty,
        };
        let exit_ok = match self.exit {
            Order::Idle => (self.exit_qty, self.exit_limit, self.exit_filled) == (0, 0, 0),
            Order::Live | Order::Unknown => {
                self.exit_reason.is_some()
                    && self.attempt <= MAX_ATTEMPT
                    && self.exit_filled < self.exit_qty
                    && self.exit_filled <= self.sold
                    && (1..=MAX_PRICE_PAISE).contains(&self.exit_limit)
                    // What is left of the exit can never exceed what is held.
                    && self.exit_qty - self.exit_filled <= self.held()
            }
            Order::Ended => false,
        };
        entry_ok
            && exit_ok
            && self.sold <= self.bought
            && (1..=MAX_ATTEMPT + 1).contains(&self.attempt)
            && self.last_price <= MAX_PRICE_PAISE
    }
}

impl Program {
    pub fn to_record(&self) -> String {
        let mut s = self.spec_text.clone();
        let halt = self.halt.map(|h| match h {
            Halt::Rescue => 1,
            Halt::Kill => 2,
        });
        let mut head = [None; HEAD_FIELDS];
        for (to, from) in head.iter_mut().zip(
            [halt, Some(self.pacer.seen)]
                .into_iter()
                .chain(self.pacer.sent),
        ) {
            *to = from;
        }
        push_line(&mut s, "state", &head);
        for run in &self.legs {
            push_line(&mut s, "leg", &run.st.fields());
        }
        s
    }

    /// Rebuilds after a restart. Any order that was at the venue comes back as
    /// UNKNOWN: it may have filled meanwhile, so it is asked about, not resent.
    pub fn from_record(
        record: &str,
        spec: &ProgramSpec,
        session: &Session,
        cfg: &ExecConfig,
    ) -> Result<Self, Refusal> {
        let mut program = compile(spec, session, cfg)?;
        let state = record
            .strip_prefix(program.spec_text.as_str())
            .ok_or_else(|| Refusal::new("RECORD_OTHER_PLAN", "record is not for this plan"))?;
        program
            .load(state)
            .ok_or_else(|| Refusal::new("RECORD_CORRUPT", "state lines are not valid"))?;
        Ok(program)
    }

    fn load(&mut self, state: &str) -> Option<()> {
        // `split` keeps the empty piece after the last newline: it must be there.
        let mut lines = state.split('\n');
        let head: [Option<u64>; HEAD_FIELDS] = read_line(lines.next(), "state")?;
        let (halt, rest) = head.split_first()?;
        self.halt = match halt {
            None => None,
            Some(1) => Some(Halt::Rescue),
            Some(2) => Some(Halt::Kill),
            Some(_) => return None,
        };
        let (seen, sent) = rest.split_first()?;
        self.pacer.seen = (*seen)?;
        self.pacer.sent.copy_from_slice(sent);
        for run in &mut self.legs {
            let mut st = LegState::from_fields(read_line(lines.next(), "leg")?)?;
            if !st.plausible(&run.leg) {
                return None;
            }
            for order in [&mut st.entry, &mut st.exit] {
                if *order == Order::Live {
                    *order = Order::Unknown;
                    st.asked_at = None;
                }
            }
            run.st = st;
            let (qty, limit) = match st.exit {
                Order::Idle => (st.held(), run.exit.limit_paise),
                _ => (st.exit_qty, st.exit_limit),
            };
            run.write_exit(&mut self.arena, qty, limit);
        }
        (lines.next() == Some("") && lines.next().is_none()).then_some(())
    }
}
