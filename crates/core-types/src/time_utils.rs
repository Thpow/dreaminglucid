//! Timestamp primitive: nanoseconds since Unix epoch.
//!
//! We store time as `i64` nanoseconds rather than `time::OffsetDateTime` on the
//! hot path. This keeps `Ts` `Copy`, 8 bytes, and trivially comparable.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Nanoseconds since the Unix epoch (UTC). Monotonic for replay purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Ts(pub i64);

impl Ts {
    /// Earliest representable timestamp.
    pub const MIN: Ts = Ts(i64::MIN);
    /// Latest representable timestamp.
    pub const MAX: Ts = Ts(i64::MAX);
    /// The Unix epoch.
    pub const EPOCH: Ts = Ts(0);

    /// Construct from nanoseconds since Unix epoch.
    #[inline]
    pub const fn from_nanos(ns: i64) -> Self {
        Self(ns)
    }

    /// Construct from milliseconds since Unix epoch.
    #[inline]
    pub const fn from_millis(ms: i64) -> Self {
        Self(ms.saturating_mul(1_000_000))
    }

    /// Nanoseconds since Unix epoch.
    #[inline]
    pub const fn nanos(self) -> i64 {
        self.0
    }

    /// Milliseconds since Unix epoch (truncated).
    #[inline]
    pub const fn millis(self) -> i64 {
        self.0 / 1_000_000
    }

    /// Seconds since Unix epoch (truncated).
    #[inline]
    pub const fn seconds(self) -> i64 {
        self.0 / 1_000_000_000
    }

    /// Add nanoseconds, saturating on overflow.
    #[inline]
    pub const fn saturating_add_nanos(self, ns: i64) -> Self {
        Self(self.0.saturating_add(ns))
    }

    /// Difference in nanoseconds (`self - other`), saturating.
    #[inline]
    pub const fn diff_ns(self, other: Self) -> i64 {
        self.0.saturating_sub(other.0)
    }
}

impl fmt::Display for Ts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Render as ISO-8601 if the conversion is in range, else raw nanos.
        match time::OffsetDateTime::from_unix_timestamp_nanos(self.0 as i128) {
            Ok(dt) => write!(f, "{}", dt),
            Err(_) => write!(f, "ts({})", self.0),
        }
    }
}
