//! Clock abstraction.
//!
//! The platform must be deterministic in simulation. Any code that reads "now"
//! must do so through a `Clock` trait so backtests, replays, and live runs use
//! the same code path with different clock implementations.

use crate::Ts;
use std::sync::atomic::{AtomicI64, Ordering};

/// Abstraction over wall time. Implementors must be cheap to call and thread-
/// safe enough for the deployment topology they're used in.
pub trait Clock: Send + Sync {
    /// Current timestamp.
    fn now(&self) -> Ts;
}

/// Wall-clock implementation backed by the OS.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Ts {
        let dt = time::OffsetDateTime::now_utc();
        Ts::from_nanos(dt.unix_timestamp_nanos() as i64)
    }
}

/// Manually advanced clock used by the replay engine and tests.
///
/// Implemented with an `AtomicI64` so `&self` access is sufficient. Time can
/// only move forward — attempting to set it backwards is a no-op.
#[derive(Debug, Default)]
pub struct ManualClock {
    ns: AtomicI64,
}

impl ManualClock {
    /// Create a clock at the given timestamp.
    pub fn at(ts: Ts) -> Self {
        Self { ns: AtomicI64::new(ts.nanos()) }
    }

    /// Advance the clock to `ts` if it is strictly newer.
    pub fn advance_to(&self, ts: Ts) {
        let target = ts.nanos();
        let mut cur = self.ns.load(Ordering::Acquire);
        while target > cur {
            match self.ns.compare_exchange_weak(
                cur,
                target,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(observed) => cur = observed,
            }
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Ts {
        Ts::from_nanos(self.ns.load(Ordering::Acquire))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_clock_only_moves_forward() {
        let c = ManualClock::at(Ts::from_nanos(100));
        c.advance_to(Ts::from_nanos(50));
        assert_eq!(c.now(), Ts::from_nanos(100));
        c.advance_to(Ts::from_nanos(200));
        assert_eq!(c.now(), Ts::from_nanos(200));
    }
}
