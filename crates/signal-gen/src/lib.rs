//! Signal generation layer.
//!
//! This crate connects the feature engine to the signal model. A
//! [`SignalStrategy`] trait defines how feature snapshots are turned into
//! actionable [`Signal`]s. The bundled [`MaCrossSignal`] demonstrates the
//! pattern using EMA crossover + ATR-based targets.
//!
//! Flow:
//! ```text
//! Bar → FeatureSet::update() → features → SignalStrategy::evaluate() → Option<Signal>
//! ```
//!
//! The signal generator also applies:
//! - **Confidence gating** — only emit if confidence ≥ threshold.
//! - **Cooldown** — suppress duplicate signals within N bars.
//! - **Expiry** — stamps each signal with a TTL.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use chrono::{DateTime, Duration, Utc};
use core_types::{Price, Qty, Symbol};
use event_model::Bar;
use feature_engine::{Atr, Ema, Feature, FeatureSet, Indicator};
use signal_model::{
    Confidence, Signal, SignalAction, SignalContext, SignalId, Targets, Urgency,
};

/// Configuration for the signal generator.
#[derive(Debug, Clone)]
pub struct SignalGenConfig {
    /// Minimum confidence to emit a signal.
    pub min_confidence: f64,
    /// Cooldown: minimum bars between signals of the same direction.
    pub cooldown_bars: usize,
    /// Signal TTL in seconds.
    pub ttl_seconds: i64,
    /// ATR multiplier for stop-loss distance.
    pub stop_atr_mult: f64,
    /// ATR multiplier for take-profit distance.
    pub tp_atr_mult: f64,
    /// Default position size suggestion (contracts).
    pub default_qty: i64,
}

impl Default for SignalGenConfig {
    fn default() -> Self {
        Self {
            min_confidence: 0.6,
            cooldown_bars: 5,
            ttl_seconds: 120,
            stop_atr_mult: 1.5,
            tp_atr_mult: 2.5,
            default_qty: 1,
        }
    }
}

/// Trait for signal strategies that evaluate features and emit signals.
pub trait SignalStrategy: Send {
    /// Strategy name.
    fn name(&self) -> &str;

    /// Evaluate current features after a bar update. Return a signal if
    /// conditions are met, or `None` to stay quiet.
    fn evaluate(
        &mut self,
        bar: &Bar,
        features: &[(&str, Feature)],
        now: DateTime<Utc>,
        cfg: &SignalGenConfig,
    ) -> Option<Signal>;

    /// Reset strategy state.
    fn reset(&mut self);
}

// ---------------------------------------------------------------------------
// MaCrossSignal: EMA crossover with ATR targets
// ---------------------------------------------------------------------------

/// MA crossover signal strategy.
///
/// Emits entry signals on EMA cross with:
/// - Confidence based on separation magnitude relative to ATR.
/// - Stop at `stop_atr_mult × ATR` from entry.
/// - Target at `tp_atr_mult × ATR` from entry.
pub struct MaCrossSignal {
    symbol: Symbol,
    fast_ema: Ema,
    slow_ema: Ema,
    atr: Atr,
    prev_fast_above: Option<bool>,
    bars_since_signal: usize,
    count: usize,
    warmup: usize,
    /// Tracks whether we're currently "in" a position for exit signal generation.
    /// None = flat, Some(true) = long, Some(false) = short.
    current_position: Option<bool>,
    /// Pending exit signal to emit on the next call (exit emitted before new entry).
    pending_exit: Option<Signal>,
}

impl MaCrossSignal {
    /// Create a new MA cross signal generator.
    pub fn new(
        symbol: Symbol,
        fast_period: usize,
        slow_period: usize,
        atr_period: usize,
    ) -> Self {
        Self {
            symbol,
            fast_ema: Ema::new("fast_ema", fast_period),
            slow_ema: Ema::new("slow_ema", slow_period),
            atr: Atr::new("atr", atr_period),
            prev_fast_above: None,
            bars_since_signal: usize::MAX,
            count: 0,
            warmup: slow_period.max(atr_period),
            current_position: None,
            pending_exit: None,
        }
    }

    fn compute_confidence(&self, separation: f64, atr_val: f64) -> f64 {
        if atr_val <= 0.0 {
            return 0.5;
        }
        // Confidence = sigmoid-like function of |separation| / ATR.
        let ratio = separation.abs() / atr_val;
        // Map [0, 2] → [0.5, 1.0] with diminishing returns.
        (0.5 + 0.5 * (1.0 - (-ratio * 2.0).exp())).min(1.0)
    }
}

impl SignalStrategy for MaCrossSignal {
    fn name(&self) -> &str {
        "ma_cross_signal"
    }

    fn evaluate(
        &mut self,
        bar: &Bar,
        _features: &[(&str, Feature)],
        now: DateTime<Utc>,
        cfg: &SignalGenConfig,
    ) -> Option<Signal> {
        // If there's a pending exit from last call, emit it first.
        if let Some(exit) = self.pending_exit.take() {
            return Some(exit);
        }

        // Update internal indicators.
        self.fast_ema.update(bar);
        self.slow_ema.update(bar);
        self.atr.update(bar);
        self.count += 1;
        self.bars_since_signal = self.bars_since_signal.saturating_add(1);

        // Wait for warmup.
        if self.count < self.warmup {
            return None;
        }

        let fast_val = self.fast_ema.value();
        let slow_val = self.slow_ema.value();
        let atr_val = self.atr.value();
        let fast_above = fast_val > slow_val;

        let signal = match self.prev_fast_above {
            Some(prev) if prev != fast_above && self.bars_since_signal >= cfg.cooldown_bars => {
                let separation = fast_val - slow_val;
                let confidence = self.compute_confidence(separation, atr_val);

                if confidence < cfg.min_confidence {
                    None
                } else {
                    let price = bar.close.value();

                    // If we have an open position, emit an exit first.
                    let exit_signal = match self.current_position {
                        Some(true) if !fast_above => {
                            // Was long, bearish cross → exit long.
                            Some(Signal {
                                id: SignalId::new(),
                                generated_at: now,
                                expires_at: now + Duration::seconds(cfg.ttl_seconds),
                                symbol: self.symbol.clone(),
                                action: SignalAction::ExitLong,
                                confidence: Confidence::new(confidence),
                                urgency: Urgency::High,
                                targets: Targets {
                                    entry: Some(bar.close),
                                    stop_loss: None,
                                    take_profit_1: None,
                                    take_profit_2: None,
                                    suggested_qty: Some(Qty::new(cfg.default_qty)),
                                },
                                strategy: self.name().to_string(),
                                context: SignalContext {
                                    features: vec![
                                        ("fast_ema".into(), fast_val),
                                        ("slow_ema".into(), slow_val),
                                        ("atr".into(), atr_val),
                                    ],
                                    note: Some("Bearish EMA crossover — closing long".into()),
                                },
                            })
                        }
                        Some(false) if fast_above => {
                            // Was short, bullish cross → exit short.
                            Some(Signal {
                                id: SignalId::new(),
                                generated_at: now,
                                expires_at: now + Duration::seconds(cfg.ttl_seconds),
                                symbol: self.symbol.clone(),
                                action: SignalAction::ExitShort,
                                confidence: Confidence::new(confidence),
                                urgency: Urgency::High,
                                targets: Targets {
                                    entry: Some(bar.close),
                                    stop_loss: None,
                                    take_profit_1: None,
                                    take_profit_2: None,
                                    suggested_qty: Some(Qty::new(cfg.default_qty)),
                                },
                                strategy: self.name().to_string(),
                                context: SignalContext {
                                    features: vec![
                                        ("fast_ema".into(), fast_val),
                                        ("slow_ema".into(), slow_val),
                                        ("atr".into(), atr_val),
                                    ],
                                    note: Some("Bullish EMA crossover — closing short".into()),
                                },
                            })
                        }
                        _ => None,
                    };

                    let (action, stop, tp) = if fast_above {
                        // Bullish cross → enter long.
                        (
                            SignalAction::EnterLong,
                            Price::new(price - cfg.stop_atr_mult * atr_val),
                            Price::new(price + cfg.tp_atr_mult * atr_val),
                        )
                    } else {
                        // Bearish cross → enter short.
                        (
                            SignalAction::EnterShort,
                            Price::new(price + cfg.stop_atr_mult * atr_val),
                            Price::new(price - cfg.tp_atr_mult * atr_val),
                        )
                    };

                    let urgency = if confidence > 0.8 {
                        Urgency::High
                    } else {
                        Urgency::Normal
                    };

                    let entry_signal = Signal {
                        id: SignalId::new(),
                        generated_at: now,
                        expires_at: now + Duration::seconds(cfg.ttl_seconds),
                        symbol: self.symbol.clone(),
                        action,
                        confidence: Confidence::new(confidence),
                        urgency,
                        targets: Targets {
                            entry: Some(bar.close),
                            stop_loss: Some(stop),
                            take_profit_1: Some(tp),
                            take_profit_2: None,
                            suggested_qty: Some(Qty::new(cfg.default_qty)),
                        },
                        strategy: self.name().to_string(),
                        context: SignalContext {
                            features: vec![
                                ("fast_ema".into(), fast_val),
                                ("slow_ema".into(), slow_val),
                                ("atr".into(), atr_val),
                                ("separation".into(), separation),
                            ],
                            note: Some(format!(
                                "EMA cross: fast={:.2} slow={:.2} ATR={:.2}",
                                fast_val, slow_val, atr_val
                            )),
                        },
                    };

                    // Update position tracking.
                    self.current_position = Some(fast_above);

                    // If we had an exit, store entry as pending and return exit first.
                    if let Some(exit) = exit_signal {
                        self.pending_exit = Some(entry_signal);
                        Some(exit)
                    } else {
                        Some(entry_signal)
                    }
                }
            }
            _ => None,
        };

        self.prev_fast_above = Some(fast_above);
        if signal.is_some() {
            self.bars_since_signal = 0;
        }
        signal
    }

    fn reset(&mut self) {
        self.fast_ema.reset();
        self.slow_ema.reset();
        self.atr.reset();
        self.prev_fast_above = None;
        self.bars_since_signal = usize::MAX;
        self.count = 0;
        self.current_position = None;
        self.pending_exit = None;
    }
}

// ---------------------------------------------------------------------------
// SignalGenerator: orchestrates FeatureSet + SignalStrategy
// ---------------------------------------------------------------------------

/// Orchestrator that feeds bars through features and strategy, emitting signals.
pub struct SignalGenerator {
    features: FeatureSet,
    strategy: Box<dyn SignalStrategy>,
    cfg: SignalGenConfig,
    signals_emitted: u64,
}

impl SignalGenerator {
    /// Create a new signal generator.
    pub fn new(
        features: FeatureSet,
        strategy: impl SignalStrategy + 'static,
        cfg: SignalGenConfig,
    ) -> Self {
        Self {
            features,
            strategy: Box::new(strategy),
            cfg,
            signals_emitted: 0,
        }
    }

    /// Process a bar and potentially emit a signal.
    pub fn on_bar(&mut self, bar: &Bar, now: DateTime<Utc>) -> Option<Signal> {
        let feats = self.features.update(bar);
        let signal = self.strategy.evaluate(bar, &feats, now, &self.cfg);
        if signal.is_some() {
            self.signals_emitted += 1;
        }
        signal
    }

    /// Total signals emitted since creation.
    pub fn total_signals(&self) -> u64 {
        self.signals_emitted
    }

    /// Reset all state.
    pub fn reset(&mut self) {
        self.features.reset_all();
        self.strategy.reset();
        self.signals_emitted = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::Ts;

    fn make_bar(close: f64, ts_ns: i64) -> Bar {
        Bar {
            ts: Ts::from_nanos(ts_ns),
            duration_ns: 60_000_000_000,
            open: Price::new(close),
            high: Price::new(close + 2.0),
            low: Price::new(close - 2.0),
            close: Price::new(close),
            volume: 1000,
        }
    }

    #[test]
    fn signal_emitted_on_cross() {
        let symbol: Symbol = "ES".into();
        let strategy = MaCrossSignal::new(symbol.clone(), 5, 20, 14);
        let features = FeatureSet::new();
        let cfg = SignalGenConfig {
            min_confidence: 0.0, // accept all for test
            cooldown_bars: 0,
            ..Default::default()
        };
        let mut gen = SignalGenerator::new(features, strategy, cfg);

        let now = Utc::now();
        // Feed a trending series: 50 bars going up, then 50 bars going down.
        let mut signals = Vec::new();
        for i in 0..100 {
            let price = if i < 50 {
                4500.0 + i as f64 * 5.0
            } else {
                4500.0 + 50.0 * 5.0 - (i - 50) as f64 * 5.0
            };
            let bar = make_bar(price, i * 60_000_000_000);
            if let Some(sig) = gen.on_bar(&bar, now) {
                signals.push(sig);
            }
        }

        // Should have at least one signal after EMAs cross.
        assert!(!signals.is_empty(), "expected at least one signal");
        // All signals should have the right symbol.
        for sig in &signals {
            assert_eq!(sig.symbol, symbol);
            assert!(sig.targets.stop_loss.is_some());
            assert!(sig.targets.take_profit_1.is_some());
        }
    }

    #[test]
    fn cooldown_suppresses_rapid_signals() {
        let symbol: Symbol = "NQ".into();
        let strategy = MaCrossSignal::new(symbol, 3, 10, 7);
        let features = FeatureSet::new();
        let cfg = SignalGenConfig {
            min_confidence: 0.0,
            cooldown_bars: 20, // long cooldown
            ..Default::default()
        };
        let mut gen = SignalGenerator::new(features, strategy, cfg);
        let now = Utc::now();

        let mut signals = Vec::new();
        // Oscillating series that crosses often.
        for i in 0..200 {
            let price = 15000.0 + (i as f64 * 0.5).sin() * 100.0;
            let bar = make_bar(price, i * 60_000_000_000);
            if let Some(sig) = gen.on_bar(&bar, now) {
                signals.push(sig);
            }
        }

        // With 20-bar cooldown over 200 bars, we should have at most ~10 signals.
        assert!(
            signals.len() <= 10,
            "cooldown should limit signals, got {}",
            signals.len()
        );
    }
}
