//! Core domain types shared across the trading platform.
//!
//! These types are intentionally minimal, `Copy` where reasonable, and free of
//! runtime allocations on the hot path. Anything performance-sensitive should
//! depend only on this crate plus `event-model`.

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod clock;
pub mod ids;
pub mod instrument;
pub mod money;
pub mod side;
pub mod time_utils;

pub use clock::{Clock, ManualClock, SystemClock};
pub use ids::{OrderId, StrategyId};
pub use instrument::{ContractMonth, InstrumentMeta, SessionWindow, Symbol};
pub use money::{Notional, Price, Qty, TickSize};
pub use side::Side;
pub use time_utils::Ts;

/// Crate-level result alias.
pub type Result<T> = std::result::Result<T, Error>;

/// Top-level domain error.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Validation of a domain primitive failed.
    #[error("invalid value: {0}")]
    Invalid(&'static str),
    /// Numeric conversion overflow.
    #[error("numeric overflow")]
    Overflow,
}
