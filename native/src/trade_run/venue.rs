//! The paper venue: `PaperMatcher` plus its own journal, so after a crash the
//! engine can ask what really happened to an order instead of guessing.
//! In process only. Nothing here can reach a broker.

use super::journal::Journal;
use crate::tradecore::exec::parse_order;
use crate::tradecore::floor::VenueTruth;
use crate::tradecore::replay::{PaperMatcher, Session};
use crate::tradecore::types::{Instrument, OrderIntent, Refusal, Side, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map};
use std::collections::BTreeMap;
use std::path::Path;

/// Our orders together get at most this share of a tick's traded volume.
const MAX_VOLUME_BPS: u64 = 1_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VenueOrder {
    pub symbol: String,
    pub buy: bool,
    pub qty: u64,
    pub limit: u64,
    pub trigger_ts_ms: u64,
    pub cum_qty: u64,
    pub cum_value: u64,
    pub done: bool,
    /// Why the order was sent, for the report. Empty in records made before
    /// this was kept.
    #[serde(default)]
    pub why: String,
    /// When the last part was filled.
    #[serde(default)]
    pub filled_ts_ms: u64,
}

/// `cum_qty` is the order's total; `price_paise` is for the new part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fill {
    pub id: String,
    pub cum_qty: u64,
    pub price_paise: u64,
}

pub struct PaperVenue {
    matcher: PaperMatcher,
    orders: BTreeMap<String, VenueOrder>,
    journal: Journal,
}

fn io() -> Refusal {
    Refusal::new("TRADE_JOURNAL_IO", "the venue could not save its record")
}

impl PaperVenue {
    /// Orders still open in this session go back into the matcher with what is
    /// left of them; orders of an older session are over.
    pub fn open(path: &Path, session: Session, list: &[Instrument]) -> Result<Self, String> {
        let (journal, values) = Journal::open(path)?;
        let mut orders = BTreeMap::new();
        for (id, v) in values {
            let order: VenueOrder =
                serde_json::from_value(v).map_err(|_| "TRADE_JOURNAL_CORRUPT")?;
            orders.insert(id, order);
        }
        let mut matcher =
            PaperMatcher::new(session, list, MAX_VOLUME_BPS).map_err(|r| r.code.to_string())?;
        for (id, o) in orders.iter_mut().filter(|(_, o)| !o.done) {
            let left = OrderIntent {
                client_order_id: id.clone(),
                symbol: o.symbol.clone(),
                side: if o.buy { Side::Buy } else { Side::Sell },
                qty: o.qty - o.cum_qty,
                limit_paise: o.limit,
            };
            o.done = matcher.submit(left, o.trigger_ts_ms).is_err();
        }
        Ok(Self {
            matcher,
            orders,
            journal,
        })
    }

    fn save(&mut self, why: &str, at_ms: u64, ids: &[&str]) -> Result<(), Refusal> {
        let set = ids
            .iter()
            .filter_map(|id| Some((id.to_string(), json!(self.orders.get(*id)?))));
        let set = Map::from_iter(set);
        self.journal.append(why, at_ms, set).map_err(|_| io())
    }

    /// Takes the exact order bytes. An id is accepted once, ever.
    pub fn submit(&mut self, body: &[u8], trigger_ts_ms: u64, why: &str) -> Result<(), Refusal> {
        let order = parse_order(body)
            .ok_or_else(|| Refusal::new("ORDER_BYTES", "the venue cannot read this order"))?;
        let id = order.client_order_id.clone();
        if self.orders.contains_key(&id) {
            return Err(Refusal::new("ORDER_ID", "this id was used before"));
        }
        let row = VenueOrder {
            symbol: order.symbol.clone(),
            buy: order.side == Side::Buy,
            qty: order.qty,
            limit: order.limit_paise,
            trigger_ts_ms,
            cum_qty: 0,
            cum_value: 0,
            done: false,
            why: why.into(),
            filled_ts_ms: 0,
        };
        self.matcher.submit(order, trigger_ts_ms)?;
        self.orders.insert(id.clone(), row);
        self.save("order", trigger_ts_ms, &[&id]).inspect_err(|_| {
            // Not on record means it never arrived.
            let _ = self.matcher.cancel(&id);
            self.orders.remove(&id);
        })
    }

    /// Fills are on record before anyone hears of them.
    pub fn on_tick(&mut self, tick: &Tick) -> Result<Vec<Fill>, Refusal> {
        let mut out = Vec::new();
        for f in self.matcher.on_tick(tick)? {
            if let Some(o) = self.orders.get_mut(&f.client_order_id) {
                o.cum_qty += f.qty;
                o.cum_value += f.qty * f.price_paise;
                o.done = f.remaining == 0;
                o.filled_ts_ms = tick.ts_ms;
                out.push(Fill {
                    id: f.client_order_id,
                    cum_qty: o.cum_qty,
                    price_paise: f.price_paise,
                });
            }
        }
        if !out.is_empty() {
            let ids: Vec<&str> = out.iter().map(|f| f.id.as_str()).collect();
            self.save("fill", tick.ts_ms, &ids)?;
        }
        Ok(out)
    }

    /// Final word on the order: total filled. `None` if it never arrived.
    pub fn cancel(&mut self, id: &str, at_ms: u64) -> Result<Option<u64>, Refusal> {
        let Some(o) = self.orders.get_mut(id) else {
            return Ok(None);
        };
        let total = o.cum_qty;
        if !o.done {
            o.done = true;
            let _ = self.matcher.cancel(id);
            self.save("cancel", at_ms, &[id])?;
        }
        Ok(Some(total))
    }

    /// An order that never arrived is finished with nothing filled.
    pub fn truth(&self, id: &str) -> VenueTruth {
        self.orders.get(id).map_or(
            VenueTruth {
                cum_qty: 0,
                cum_value_paise: 0,
                done: true,
            },
            |o| VenueTruth {
                cum_qty: o.cum_qty,
                cum_value_paise: o.cum_value,
                done: o.done,
            },
        )
    }

    pub fn open_ids(&self) -> Vec<String> {
        let open = self.orders.iter().filter(|(_, o)| !o.done);
        open.map(|(id, _)| id.clone()).collect()
    }

    pub fn orders(&self) -> &BTreeMap<String, VenueOrder> {
        &self.orders
    }
}
