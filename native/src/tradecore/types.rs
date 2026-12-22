//! Types shared by the trading core. Money is integer paise.

/// Stable, machine-readable refusal code plus a short human detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub detail: String,
}

impl Refusal {
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

pub type Digest = [u8; 32];

/// SHA-256 is supplied by the caller so the core needs no crypto crate.
pub type HashFn = fn(&[u8]) -> Digest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    Buy,
    Sell,
}

/// One market tick, the same fields as `feed::FeedTick`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tick {
    pub symbol: String,
    pub price_paise: u64,
    pub volume: u64,
    pub ts_ms: u64,
}

/// Exchange facts. They come from the instrument master, never from an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instrument {
    pub symbol: String,
    pub tick_paise: u64,
    pub lot: u64,
    pub lower_circuit_paise: u64,
    pub upper_circuit_paise: u64,
}

/// A fully decided order. Limit orders only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderIntent {
    pub client_order_id: String,
    pub symbol: String,
    pub side: Side,
    pub qty: u64,
    pub limit_paise: u64,
}

/// Canonical bytes for hashing: tagged and length-prefixed, so two different
/// values can never encode to the same bytes.
#[derive(Debug, Default, Clone)]
pub struct Canon(Vec<u8>);

impl Canon {
    pub fn new(domain: &str) -> Self {
        let mut c = Self(Vec::new());
        c.str(domain);
        c
    }
    pub fn str(&mut self, s: &str) -> &mut Self {
        self.bytes(s.as_bytes())
    }
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.push(b'b');
        self.0.extend_from_slice(&(b.len() as u64).to_be_bytes());
        self.0.extend_from_slice(b);
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.0.push(b'u');
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn i128(&mut self, v: i128) -> &mut Self {
        self.0.push(b'i');
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canon_does_not_confuse_field_boundaries() {
        let mut a = Canon::new("t");
        a.str("ab").str("c");
        let mut b = Canon::new("t");
        b.str("a").str("bc");
        assert_ne!(a.as_bytes(), b.as_bytes());
        let mut n = Canon::new("t");
        n.u64(1);
        let mut m = Canon::new("t");
        m.i128(1);
        assert_ne!(n.as_bytes(), m.as_bytes());
    }
}
