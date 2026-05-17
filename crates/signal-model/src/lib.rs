//! Signal model types for the trading signal platform.
//!
//! A **Signal** represents an actionable trade opportunity detected by the
//! system. It is NOT an order — the human operator decides whether to act on
//! it. Signals carry:
//!
//! - Direction (long/short entry, or exit)
//! - Confidence score [0.0, 1.0]
//! - Suggested entry price, stop-loss, take-profit targets
//! - Time-to-live (expiry) after which the signal is stale
//! - Metadata: originating strategy, symbol, feature context
//!
//! The signal model is serialized as JSON over WebSocket for delivery.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use chrono::{DateTime, Utc};
use core_types::{Price, Qty, Side, Symbol};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Unique signal identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SignalId(pub Uuid);

impl SignalId {
    /// Generate a new random signal ID.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for SignalId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for SignalId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sig-{}", &self.0.to_string()[..8])
    }
}

/// What kind of action the signal suggests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalAction {
    /// Open a new long position.
    EnterLong,
    /// Open a new short position.
    EnterShort,
    /// Exit an existing long position.
    ExitLong,
    /// Exit an existing short position.
    ExitShort,
    /// Scale into an existing position.
    ScaleIn,
    /// Partially reduce a position.
    ScaleOut,
}

impl SignalAction {
    /// The trade side implied by this action.
    pub fn implied_side(self) -> Side {
        match self {
            Self::EnterLong | Self::ExitShort | Self::ScaleIn => Side::Buy,
            Self::EnterShort | Self::ExitLong | Self::ScaleOut => Side::Sell,
        }
    }

    /// Whether this is an entry signal.
    pub fn is_entry(self) -> bool {
        matches!(self, Self::EnterLong | Self::EnterShort)
    }

    /// Whether this is an exit signal.
    pub fn is_exit(self) -> bool {
        matches!(self, Self::ExitLong | Self::ExitShort)
    }
}

/// Urgency level for signal delivery prioritization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Urgency {
    /// Low urgency — signal is valid for minutes.
    Low,
    /// Normal urgency — act within seconds.
    Normal,
    /// High urgency — immediate action recommended (e.g. stop hit imminent).
    High,
    /// Critical — emergency exit signal.
    Critical,
}

/// Confidence score in [0.0, 1.0].
///
/// 0.0 = no confidence (should never be emitted).
/// 1.0 = maximum confidence based on model consensus.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Confidence(f64);

impl Confidence {
    /// Construct, clamping to [0.0, 1.0].
    pub fn new(v: f64) -> Self {
        Self(v.clamp(0.0, 1.0))
    }

    /// Raw value.
    pub fn value(self) -> f64 {
        self.0
    }

    /// Whether this meets a minimum threshold.
    pub fn meets_threshold(self, min: f64) -> bool {
        self.0 >= min
    }
}

/// Price targets attached to a signal.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Targets {
    /// Suggested entry price (limit). `None` means "at market".
    pub entry: Option<Price>,
    /// Stop-loss price.
    pub stop_loss: Option<Price>,
    /// Take-profit target #1.
    pub take_profit_1: Option<Price>,
    /// Take-profit target #2 (partial scale-out).
    pub take_profit_2: Option<Price>,
    /// Suggested position size (contracts).
    pub suggested_qty: Option<Qty>,
}

impl Default for Targets {
    fn default() -> Self {
        Self {
            entry: None,
            stop_loss: None,
            take_profit_1: None,
            take_profit_2: None,
            suggested_qty: None,
        }
    }
}

/// Feature context snapshot at signal generation time.
/// Provides the operator with the "why" behind the signal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalContext {
    /// Key-value pairs of feature names to their values at signal time.
    pub features: Vec<(String, f64)>,
    /// Free-form reasoning or note from the strategy.
    pub note: Option<String>,
}

impl Default for SignalContext {
    fn default() -> Self {
        Self {
            features: Vec::new(),
            note: None,
        }
    }
}

/// A complete trading signal emitted by the system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Signal {
    /// Unique identifier.
    pub id: SignalId,
    /// When the signal was generated (UTC).
    pub generated_at: DateTime<Utc>,
    /// When the signal expires (stale after this time).
    pub expires_at: DateTime<Utc>,
    /// Instrument symbol.
    pub symbol: Symbol,
    /// Suggested action.
    pub action: SignalAction,
    /// Confidence level.
    pub confidence: Confidence,
    /// Urgency level.
    pub urgency: Urgency,
    /// Price targets and sizing.
    pub targets: Targets,
    /// Originating strategy name.
    pub strategy: String,
    /// Feature context for operator decision support.
    pub context: SignalContext,
}

impl Signal {
    /// Check if this signal has expired relative to `now`.
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }

    /// Time-to-live remaining in seconds. Returns 0 if expired.
    pub fn ttl_seconds(&self, now: DateTime<Utc>) -> i64 {
        (self.expires_at - now).num_seconds().max(0)
    }

    /// Whether this signal meets both confidence and urgency gates.
    pub fn passes_gate(&self, min_confidence: f64, min_urgency: Urgency) -> bool {
        self.confidence.meets_threshold(min_confidence) && self.urgency >= min_urgency
    }
}

/// Acknowledgement sent back from the operator (optional feedback loop).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalAck {
    /// Signal being acknowledged.
    pub signal_id: SignalId,
    /// Operator's disposition.
    pub disposition: AckDisposition,
    /// Timestamp of acknowledgement.
    pub acked_at: DateTime<Utc>,
    /// Optional note from operator.
    pub note: Option<String>,
}

/// How the operator responded to a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckDisposition {
    /// Operator executed the trade.
    Executed,
    /// Operator saw but declined.
    Declined,
    /// Signal expired before operator could act.
    Expired,
    /// Operator is still evaluating.
    Pending,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use core_types::Price;

    #[test]
    fn signal_expiry() {
        let now = Utc::now();
        let sig = Signal {
            id: SignalId::new(),
            generated_at: now,
            expires_at: now + Duration::seconds(30),
            symbol: "ES".into(),
            action: SignalAction::EnterLong,
            confidence: Confidence::new(0.85),
            urgency: Urgency::High,
            targets: Targets {
                entry: Some(Price::new(4500.0)),
                stop_loss: Some(Price::new(4490.0)),
                take_profit_1: Some(Price::new(4520.0)),
                ..Default::default()
            },
            strategy: "ma-cross".into(),
            context: SignalContext::default(),
        };

        assert!(!sig.is_expired(now));
        assert!(sig.is_expired(now + Duration::seconds(31)));
        assert_eq!(sig.ttl_seconds(now), 30);
        assert_eq!(sig.ttl_seconds(now + Duration::seconds(31)), 0);
    }

    #[test]
    fn confidence_clamped() {
        assert_eq!(Confidence::new(1.5).value(), 1.0);
        assert_eq!(Confidence::new(-0.5).value(), 0.0);
        assert_eq!(Confidence::new(0.7).value(), 0.7);
    }

    #[test]
    fn gate_check() {
        let now = Utc::now();
        let sig = Signal {
            id: SignalId::new(),
            generated_at: now,
            expires_at: now + Duration::seconds(60),
            symbol: "NQ".into(),
            action: SignalAction::EnterShort,
            confidence: Confidence::new(0.6),
            urgency: Urgency::Normal,
            targets: Targets::default(),
            strategy: "test".into(),
            context: SignalContext::default(),
        };

        assert!(sig.passes_gate(0.5, Urgency::Low));
        assert!(sig.passes_gate(0.6, Urgency::Normal));
        assert!(!sig.passes_gate(0.7, Urgency::Normal)); // confidence too low
        assert!(!sig.passes_gate(0.5, Urgency::High));   // urgency too low
    }

    #[test]
    fn signal_serializes_to_json() {
        let now = Utc::now();
        let sig = Signal {
            id: SignalId::new(),
            generated_at: now,
            expires_at: now + Duration::seconds(60),
            symbol: "ES".into(),
            action: SignalAction::EnterLong,
            confidence: Confidence::new(0.9),
            urgency: Urgency::High,
            targets: Targets::default(),
            strategy: "test".into(),
            context: SignalContext::default(),
        };
        let json = serde_json::to_string(&sig).unwrap();
        assert!(json.contains("enter_long"));
        assert!(json.contains("high"));
    }
}
