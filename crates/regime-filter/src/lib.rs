//! Market regime detection.
//!
//! Combines volatility, trend strength, and session context to classify
//! the current market state. Strategies should *gate* their signals on
//! regime to avoid trading conditions they were not designed for.
//!
//! Provides:
//!
//! - [`VolatilityRegime`] — ATR percentile-based classification
//!   (`Compression` / `Normal` / `Expansion`).
//! - [`TrendRegime`] — ADX + Hurst-based classification
//!   (`Trending` / `Choppy` / `MeanReverting`).
//! - [`SessionRegime`] — time-of-day classifier
//!   (`Open` / `Morning` / `Lunch` / `Afternoon` / `Close` / `Off`).
//! - [`RegimeClassifier`] — composite classifier producing a
//!   [`MarketRegime`] enum and a `should_trade()` boolean.
//! - [`RegimeTransition`] — detect state changes for analytics.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::Ts;
use event_model::Bar;
use feature_engine::{Adx, Atr, Indicator};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

// ---------------------------------------------------------------------------
// Volatility regime
// ---------------------------------------------------------------------------

/// Volatility regime label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum VolatilityState {
    /// ATR is below the lower percentile threshold (compressed range).
    Compression,
    /// ATR is in the normal range (between thresholds).
    Normal,
    /// ATR is above the upper percentile threshold (range expansion).
    Expansion,
    /// Not yet primed.
    Unknown,
}

/// Online ATR-percentile-based volatility regime classifier.
pub struct VolatilityRegime {
    atr: Atr,
    history: VecDeque<f64>,
    lookback: usize,
    /// Below this percentile (0.0–1.0) → `Compression`. Default 0.40.
    pub compression_threshold: f64,
    /// Above this percentile → `Expansion`. Default 0.85.
    pub expansion_threshold: f64,
}

impl VolatilityRegime {
    /// Build a new volatility regime classifier.
    pub fn new(atr_period: usize, lookback: usize) -> Self {
        Self {
            atr: Atr::new("regime_atr", atr_period),
            history: VecDeque::with_capacity(lookback),
            lookback,
            compression_threshold: 0.40,
            expansion_threshold: 0.85,
        }
    }

    /// Update with a new bar; returns the current ATR percentile (0–1)
    /// once primed.
    pub fn update(&mut self, bar: &Bar) -> Option<f64> {
        let f = self.atr.update(bar);
        if !f.ready {
            return None;
        }
        if self.history.len() == self.lookback {
            self.history.pop_front();
        }
        self.history.push_back(f.value);
        if self.history.len() < self.lookback.min(20) {
            return None;
        }
        Some(percentile_rank(&self.history, f.value))
    }

    /// Current ATR value.
    pub fn atr_value(&self) -> f64 {
        self.atr.value()
    }

    /// Classify based on the latest ATR percentile.
    pub fn classify(&self, percentile: f64) -> VolatilityState {
        if percentile < self.compression_threshold {
            VolatilityState::Compression
        } else if percentile > self.expansion_threshold {
            VolatilityState::Expansion
        } else {
            VolatilityState::Normal
        }
    }
}

/// Compute the percentile rank (0..=1) of `value` within `series`.
pub fn percentile_rank(series: &VecDeque<f64>, value: f64) -> f64 {
    if series.is_empty() {
        return 0.0;
    }
    let count = series.iter().filter(|&&x| x < value).count();
    count as f64 / series.len() as f64
}

// ---------------------------------------------------------------------------
// Trend regime
// ---------------------------------------------------------------------------

/// Trend regime label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TrendState {
    /// Strong directional trend (ADX above threshold).
    Trending,
    /// No clear trend (ADX below threshold).
    Choppy,
    /// Statistically mean-reverting (low ADX + low Hurst).
    MeanReverting,
    /// Not yet primed.
    Unknown,
}

/// Online ADX-based trend classifier (Hurst is fed in externally if used).
pub struct TrendRegime {
    adx: Adx,
    /// ADX above this value → `Trending`. Default 25.
    pub adx_strong: f64,
    /// Hurst below this value → `MeanReverting` (when chop is detected).
    /// Default 0.40.
    pub hurst_mean_revert: f64,
}

impl TrendRegime {
    /// Build a trend regime classifier.
    pub fn new(adx_period: usize) -> Self {
        Self {
            adx: Adx::new("regime_adx", adx_period),
            adx_strong: 25.0,
            hurst_mean_revert: 0.40,
        }
    }

    /// Update with a new bar; returns the current ADX value once primed.
    pub fn update(&mut self, bar: &Bar) -> Option<f64> {
        let f = self.adx.update(bar);
        if f.ready { Some(f.value) } else { None }
    }

    /// Classify the current trend state.
    ///
    /// `hurst` is optional — if `None`, we never label `MeanReverting`
    /// and instead emit `Choppy` when ADX is weak.
    pub fn classify(&self, adx_value: f64, hurst: Option<f64>) -> TrendState {
        if adx_value >= self.adx_strong {
            TrendState::Trending
        } else if let Some(h) = hurst {
            if h < self.hurst_mean_revert {
                TrendState::MeanReverting
            } else {
                TrendState::Choppy
            }
        } else {
            TrendState::Choppy
        }
    }
}

// ---------------------------------------------------------------------------
// Session regime
// ---------------------------------------------------------------------------

/// Time-of-day session label (US equity index futures convention).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SessionPhase {
    /// 09:30–10:00 ET — opening auction.
    Open,
    /// 10:00–11:30 ET — early morning trend.
    Morning,
    /// 11:30–13:30 ET — lunch chop.
    Lunch,
    /// 13:30–15:00 ET — afternoon trend.
    Afternoon,
    /// 15:00–16:00 ET — closing.
    Close,
    /// Outside RTH.
    Off,
}

/// One US trading day's session boundaries, expressed in nanoseconds-of-day
/// in UTC (exchange-time conversions live elsewhere if needed).
///
/// Default values assume the bar timestamps are in **ET** (i.e. the caller
/// has converted from UTC). For UTC-stamped bars in standard time, add
/// `5 * 3_600 * 1e9 ns` to each boundary; for daylight time, add 4h.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SessionPhaseConfig {
    /// Open phase end (default 10:00).
    pub open_end_ns: i64,
    /// Morning phase end (default 11:30).
    pub morning_end_ns: i64,
    /// Lunch phase end (default 13:30).
    pub lunch_end_ns: i64,
    /// Afternoon phase end (default 15:00).
    pub afternoon_end_ns: i64,
    /// Close phase end (default 16:00).
    pub close_end_ns: i64,
    /// Open phase start (default 09:30).
    pub open_start_ns: i64,
}

impl Default for SessionPhaseConfig {
    fn default() -> Self {
        const NS_PER_MIN: i64 = 60_000_000_000;
        const NS_PER_HOUR: i64 = 3_600_000_000_000;
        Self {
            open_start_ns: 9 * NS_PER_HOUR + 30 * NS_PER_MIN,
            open_end_ns: 10 * NS_PER_HOUR,
            morning_end_ns: 11 * NS_PER_HOUR + 30 * NS_PER_MIN,
            lunch_end_ns: 13 * NS_PER_HOUR + 30 * NS_PER_MIN,
            afternoon_end_ns: 15 * NS_PER_HOUR,
            close_end_ns: 16 * NS_PER_HOUR,
        }
    }
}

impl SessionPhaseConfig {
    /// Classify a timestamp into a [`SessionPhase`].
    pub fn classify(&self, ts: Ts) -> SessionPhase {
        const NS_PER_DAY: i64 = 86_400_000_000_000;
        let ns_of_day = ts.nanos().rem_euclid(NS_PER_DAY);
        if ns_of_day < self.open_start_ns {
            SessionPhase::Off
        } else if ns_of_day < self.open_end_ns {
            SessionPhase::Open
        } else if ns_of_day < self.morning_end_ns {
            SessionPhase::Morning
        } else if ns_of_day < self.lunch_end_ns {
            SessionPhase::Lunch
        } else if ns_of_day < self.afternoon_end_ns {
            SessionPhase::Afternoon
        } else if ns_of_day < self.close_end_ns {
            SessionPhase::Close
        } else {
            SessionPhase::Off
        }
    }
}

// ---------------------------------------------------------------------------
// Composite market regime
// ---------------------------------------------------------------------------

/// Top-level market regime label (composite of vol + trend + session).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MarketRegime {
    /// Trending market with normal/elevated volatility — best for trend systems.
    Trend,
    /// Mean-reverting market — best for fade systems.
    MeanRevert,
    /// High-volatility / expansion regime — caution; widen stops.
    HighVol,
    /// Low-volatility / compression regime — best for breakout setups.
    LowVol,
    /// Choppy / undefined.
    Chop,
    /// Outside RTH or insufficient data.
    Inactive,
}

/// Composite regime classifier that decides whether a given bar is a
/// "tradeable" condition for trend-following baselines.
pub struct RegimeClassifier {
    /// Volatility sub-classifier.
    pub vol: VolatilityRegime,
    /// Trend sub-classifier.
    pub trend: TrendRegime,
    /// Session phase config.
    pub session: SessionPhaseConfig,
    /// If `true`, only RTH bars are tradeable.
    pub require_rth: bool,
}

/// Output of one classifier update — the full regime breakdown.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RegimeSnapshot {
    /// Composite regime label.
    pub regime: MarketRegime,
    /// Volatility state.
    pub vol_state: VolatilityState,
    /// Trend state.
    pub trend_state: TrendState,
    /// Session phase.
    pub session: SessionPhase,
    /// ATR percentile (0–1) at this bar (0 if not primed).
    pub atr_percentile: f64,
    /// ADX value at this bar (0 if not primed).
    pub adx: f64,
}

impl RegimeClassifier {
    /// Default classifier: 14-period ATR/ADX, 200-bar percentile lookback,
    /// require RTH.
    pub fn default_es() -> Self {
        Self {
            vol: VolatilityRegime::new(14, 200),
            trend: TrendRegime::new(14),
            session: SessionPhaseConfig::default(),
            require_rth: true,
        }
    }

    /// Update with a new bar and return a full snapshot.
    pub fn on_bar(&mut self, bar: &Bar, hurst: Option<f64>) -> RegimeSnapshot {
        let atr_pct = self.vol.update(bar);
        let adx = self.trend.update(bar);
        let session = self.session.classify(bar.ts);

        let vol_state = match atr_pct {
            Some(p) => self.vol.classify(p),
            None => VolatilityState::Unknown,
        };
        let trend_state = match adx {
            Some(a) => self.trend.classify(a, hurst),
            None => TrendState::Unknown,
        };

        // Off-hours overrides everything.
        let regime = if self.require_rth && session == SessionPhase::Off {
            MarketRegime::Inactive
        } else {
            match (vol_state, trend_state) {
                (VolatilityState::Expansion, _) => MarketRegime::HighVol,
                (VolatilityState::Compression, _) => MarketRegime::LowVol,
                (VolatilityState::Normal, TrendState::Trending) => MarketRegime::Trend,
                (VolatilityState::Normal, TrendState::MeanReverting) => MarketRegime::MeanRevert,
                (VolatilityState::Normal, TrendState::Choppy) => MarketRegime::Chop,
                _ => MarketRegime::Inactive,
            }
        };

        RegimeSnapshot {
            regime,
            vol_state,
            trend_state,
            session,
            atr_percentile: atr_pct.unwrap_or(0.0),
            adx: adx.unwrap_or(0.0),
        }
    }

    /// Convenience: should a baseline trend-following strategy take signals
    /// in the given regime? (`true` for `Trend` only.)
    pub fn should_trade_trend(&self, snap: &RegimeSnapshot) -> bool {
        matches!(snap.regime, MarketRegime::Trend)
    }
}

// ---------------------------------------------------------------------------
// Regime transition detector
// ---------------------------------------------------------------------------

/// Tracks state changes in a stream of regime snapshots for post-hoc analytics.
pub struct RegimeTransition {
    last: Option<MarketRegime>,
    /// Number of transitions observed.
    pub transitions: u64,
}

impl Default for RegimeTransition {
    fn default() -> Self {
        Self::new()
    }
}

impl RegimeTransition {
    /// Construct an empty detector.
    pub fn new() -> Self {
        Self {
            last: None,
            transitions: 0,
        }
    }

    /// Feed a new regime; returns `Some((from, to))` if a transition occurred.
    pub fn observe(&mut self, current: MarketRegime) -> Option<(MarketRegime, MarketRegime)> {
        match self.last {
            None => {
                self.last = Some(current);
                None
            }
            Some(prev) if prev != current => {
                self.last = Some(current);
                self.transitions += 1;
                Some((prev, current))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{Price, Ts};

    fn bar_at(ts_ns: i64, close: f64, high: f64, low: f64) -> Bar {
        Bar {
            ts: Ts::from_nanos(ts_ns),
            duration_ns: 60_000_000_000,
            open: Price::new(close),
            high: Price::new(high),
            low: Price::new(low),
            close: Price::new(close),
            volume: 100,
        }
    }

    #[test]
    fn percentile_rank_basic() {
        let mut q = VecDeque::new();
        for v in [1.0, 2.0, 3.0, 4.0, 5.0] {
            q.push_back(v);
        }
        // 3.0: 2 values below → 2/5 = 0.4
        assert!((percentile_rank(&q, 3.0) - 0.4).abs() < 1e-9);
        assert!((percentile_rank(&q, 6.0) - 1.0).abs() < 1e-9);
        assert!(percentile_rank(&q, 0.0) < 1e-9);
    }

    #[test]
    fn session_phases_classified() {
        let cfg = SessionPhaseConfig::default();
        const NS_PER_HOUR: i64 = 3_600_000_000_000;
        const NS_PER_MIN: i64 = 60_000_000_000;
        // 09:45 ET → Open
        assert_eq!(
            cfg.classify(Ts::from_nanos(9 * NS_PER_HOUR + 45 * NS_PER_MIN)),
            SessionPhase::Open
        );
        // 12:00 ET → Lunch
        assert_eq!(
            cfg.classify(Ts::from_nanos(12 * NS_PER_HOUR)),
            SessionPhase::Lunch
        );
        // 14:00 ET → Afternoon
        assert_eq!(
            cfg.classify(Ts::from_nanos(14 * NS_PER_HOUR)),
            SessionPhase::Afternoon
        );
        // 22:00 ET → Off
        assert_eq!(
            cfg.classify(Ts::from_nanos(22 * NS_PER_HOUR)),
            SessionPhase::Off
        );
    }

    #[test]
    fn classifier_inactive_off_hours() {
        let mut c = RegimeClassifier::default_es();
        // 22:00 ET — Off-hours → must be Inactive.
        const NS_PER_HOUR: i64 = 3_600_000_000_000;
        let snap = c.on_bar(&bar_at(22 * NS_PER_HOUR, 100.0, 100.5, 99.5), None);
        assert!(matches!(snap.regime, MarketRegime::Inactive));
    }

    #[test]
    fn transition_detector_counts_changes() {
        let mut t = RegimeTransition::new();
        assert!(t.observe(MarketRegime::Trend).is_none());
        assert!(t.observe(MarketRegime::Trend).is_none());
        let trans = t.observe(MarketRegime::Chop);
        assert!(matches!(trans, Some((MarketRegime::Trend, MarketRegime::Chop))));
        assert_eq!(t.transitions, 1);
    }
}
