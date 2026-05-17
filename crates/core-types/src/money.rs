//! Money / quantity primitives.
//!
//! Prices are represented as `f64` for simplicity at MVP scope. A future hard-
//! ening pass should switch hot-path price math to fixed-point integers
//! (ticks) and reserve `f64` for reporting only — but only after the rest of
//! the system is in place. Doing it prematurely couples the type system to
//! every downstream feature calculation and slows research iteration.

use ordered_float::OrderedFloat;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::{Add, Mul, Sub};

/// Tick size for an instrument (e.g. 0.25 for ES).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TickSize(pub OrderedFloat<f64>);

impl TickSize {
    /// Construct a tick size, panicking if non-positive or non-finite.
    pub fn new(v: f64) -> Self {
        assert!(v.is_finite() && v > 0.0, "tick size must be finite and > 0");
        Self(OrderedFloat(v))
    }

    /// Underlying value.
    #[inline]
    pub fn value(self) -> f64 {
        self.0 .0
    }
}

/// A signed price quoted in instrument currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Price(pub OrderedFloat<f64>);

impl Price {
    /// Construct from `f64`.
    #[inline]
    pub const fn new(v: f64) -> Self {
        Self(OrderedFloat(v))
    }

    /// Underlying value.
    #[inline]
    pub fn value(self) -> f64 {
        self.0 .0
    }

    /// Round this price to the nearest valid tick.
    pub fn round_to_tick(self, tick: TickSize) -> Self {
        let t = tick.value();
        let v = self.value();
        Price::new((v / t).round() * t)
    }
}

impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.4}", self.value())
    }
}

impl Sub for Price {
    type Output = f64;
    #[inline]
    fn sub(self, rhs: Self) -> f64 {
        self.value() - rhs.value()
    }
}

/// A signed contract quantity. Negative = short.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Qty(pub i64);

impl Qty {
    /// Zero quantity.
    pub const ZERO: Qty = Qty(0);

    /// Construct from a signed integer.
    #[inline]
    pub const fn new(v: i64) -> Self {
        Self(v)
    }

    /// Absolute size.
    #[inline]
    pub const fn abs(self) -> Self {
        Self(self.0.abs())
    }

    /// Sign (-1, 0, +1).
    #[inline]
    pub const fn signum(self) -> i64 {
        self.0.signum()
    }

    /// Raw signed value.
    #[inline]
    pub const fn value(self) -> i64 {
        self.0
    }

    /// Long flag.
    #[inline]
    pub const fn is_long(self) -> bool {
        self.0 > 0
    }

    /// Short flag.
    #[inline]
    pub const fn is_short(self) -> bool {
        self.0 < 0
    }
}

impl Add for Qty {
    type Output = Qty;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }
}

impl Sub for Qty {
    type Output = Qty;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }
}

impl Mul<i64> for Qty {
    type Output = Qty;
    #[inline]
    fn mul(self, rhs: i64) -> Self {
        Self(self.0.saturating_mul(rhs))
    }
}

impl fmt::Display for Qty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Notional value (price × qty × multiplier), in instrument currency.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Notional(pub f64);

impl Notional {
    /// Underlying value.
    #[inline]
    pub fn value(self) -> f64 {
        self.0
    }
}

impl fmt::Display for Notional {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.2}", self.0)
    }
}
