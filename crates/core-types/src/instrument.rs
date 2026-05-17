//! Instrument metadata for futures contracts.
//!
//! `InstrumentMeta` is the static description of a tradeable contract. It is
//! consumed by the risk engine, execution simulator, and reporting layer. It
//! must contain everything required to compute notional, PnL, margin, and
//! session boundaries. A future enhancement is to load this from a metadata
//! catalog rather than constructing it in code.

use crate::{Price, Qty, TickSize, Ts};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Stable string symbol identifier (e.g. "ESZ5", "ES").
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Symbol(pub String);

impl Symbol {
    /// Construct from anything that can become a `String`.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    /// Borrowed view of the symbol.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Symbol {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for Symbol {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl fmt::Display for Symbol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Contract month (e.g. ESZ5 -> Dec 2025).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ContractMonth {
    /// Calendar year, e.g. 2025.
    pub year: u16,
    /// 1..=12.
    pub month: u8,
}

/// A simple session window expressed as nanoseconds-of-day (UTC).
///
/// In production this should be replaced by an exchange-specific calendar
/// service that handles holidays, half-days, daylight saving, and per-product
/// session segments. We use UTC nanosecond-of-day here because it is trivially
/// `Copy` and replay-safe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWindow {
    /// Start, nanoseconds since midnight UTC.
    pub start_ns_of_day: i64,
    /// End, nanoseconds since midnight UTC. May be greater than 24h to express
    /// overnight sessions; in that case the session wraps past midnight.
    pub end_ns_of_day: i64,
}

const NS_PER_DAY: i64 = 86_400 * 1_000_000_000;

impl SessionWindow {
    /// 23-hour CME-equity-like session for testing.
    pub fn cme_equity_like() -> Self {
        // 18:00 UTC prev day -> 17:00 UTC next day (rough; production needs DST).
        Self {
            start_ns_of_day: 18 * 3600 * 1_000_000_000,
            end_ns_of_day: (24 + 17) * 3600 * 1_000_000_000,
        }
    }

    /// Always-open session, useful for synthetic data tests.
    pub fn always_open() -> Self {
        Self {
            start_ns_of_day: 0,
            end_ns_of_day: NS_PER_DAY,
        }
    }

    /// Returns true if `ts` falls within the (possibly wrapping) session.
    pub fn contains(&self, ts: Ts) -> bool {
        let ns_of_day = ts.nanos().rem_euclid(NS_PER_DAY);
        if self.end_ns_of_day <= NS_PER_DAY {
            ns_of_day >= self.start_ns_of_day && ns_of_day < self.end_ns_of_day
        } else {
            // Wrapping session, e.g. 18:00 -> next day 17:00.
            let end_today = self.end_ns_of_day - NS_PER_DAY;
            ns_of_day >= self.start_ns_of_day || ns_of_day < end_today
        }
    }
}

/// Static description of a tradeable futures contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstrumentMeta {
    /// Trading symbol.
    pub symbol: Symbol,
    /// Contract month, if applicable.
    pub contract_month: Option<ContractMonth>,
    /// Minimum price increment.
    pub tick_size: TickSize,
    /// Currency value of one tick movement on one contract.
    pub tick_value: f64,
    /// Contract multiplier (e.g. ES = 50).
    pub multiplier: f64,
    /// Trading session window.
    pub session: SessionWindow,
    /// Hard cap on contracts per side from instrument metadata. The
    /// prop-firm engine may impose stricter limits.
    pub max_contracts: Qty,
}

impl InstrumentMeta {
    /// Compute the notional value of `qty` contracts at `price`.
    pub fn notional(&self, price: Price, qty: Qty) -> f64 {
        price.value() * qty.value() as f64 * self.multiplier
    }

    /// Compute the PnL (in instrument currency) of moving from `from` to `to`
    /// with a signed position `qty`.
    pub fn pnl(&self, from: Price, to: Price, qty: Qty) -> f64 {
        (to.value() - from.value()) * qty.value() as f64 * self.multiplier
    }

    /// A canned "ES-like" instrument for tests and the synthetic backtest.
    pub fn es_like() -> Self {
        Self {
            symbol: Symbol::new("ES_TEST"),
            contract_month: None,
            tick_size: TickSize::new(0.25),
            tick_value: 12.50,
            multiplier: 50.0,
            session: SessionWindow::always_open(),
            max_contracts: Qty::new(20),
        }
    }
}
