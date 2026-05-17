//! Online (streaming) feature engine.
//!
//! All indicators are implemented as incremental state machines that update
//! on each bar/tick with O(1) computation and zero allocation on the hot
//! path. This is critical for minimal-latency signal generation.
//!
//! Indicators provided at MVP:
//!
//! - **EMA** (exponential moving average)
//! - **SMA** (simple moving average, ring-buffer based)
//! - **RSI** (relative strength index, Wilder smoothing)
//! - **ATR** (average true range)
//! - **VWAP** (volume-weighted average price, session-reset)
//! - **BollingerBands** (SMA ± k * σ)
//! - **MACD** (EMA difference + signal line)
//!
//! Each indicator implements the [`Indicator`] trait, producing a named
//! feature snapshot on each update.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::Price;
use event_model::Bar;

/// A named feature value produced by an indicator.
#[derive(Debug, Clone, Copy)]
pub struct Feature {
    /// Feature value (NaN if not yet primed).
    pub value: f64,
    /// True once the indicator has enough data to produce a valid value.
    pub ready: bool,
}

impl Feature {
    /// Construct a ready feature.
    pub fn ready(value: f64) -> Self {
        Self { value, ready: true }
    }

    /// Construct a not-yet-ready feature.
    pub fn not_ready() -> Self {
        Self {
            value: f64::NAN,
            ready: false,
        }
    }
}

/// Trait for all streaming indicators.
pub trait Indicator: Send {
    /// Indicator name (used as the feature key).
    fn name(&self) -> &str;

    /// Update state with a new bar and return the current feature value.
    fn update(&mut self, bar: &Bar) -> Feature;

    /// Reset internal state (e.g. on session boundary).
    fn reset(&mut self);
}

// ---------------------------------------------------------------------------
// EMA
// ---------------------------------------------------------------------------

/// Exponential Moving Average.
pub struct Ema {
    name: String,
    period: usize,
    alpha: f64,
    value: f64,
    count: usize,
}

impl Ema {
    /// Create an EMA with the given period.
    pub fn new(name: impl Into<String>, period: usize) -> Self {
        assert!(period > 0);
        Self {
            name: name.into(),
            period,
            alpha: 2.0 / (period as f64 + 1.0),
            value: 0.0,
            count: 0,
        }
    }

    /// Current EMA value (may be unprimed).
    pub fn value(&self) -> f64 {
        self.value
    }
}

impl Indicator for Ema {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        let price = bar.close.value();
        if self.count == 0 {
            self.value = price;
        } else {
            self.value = self.alpha * price + (1.0 - self.alpha) * self.value;
        }
        self.count += 1;
        if self.count >= self.period {
            Feature::ready(self.value)
        } else {
            Feature::not_ready()
        }
    }

    fn reset(&mut self) {
        self.value = 0.0;
        self.count = 0;
    }
}

// ---------------------------------------------------------------------------
// SMA (ring-buffer)
// ---------------------------------------------------------------------------

/// Simple Moving Average using a ring buffer.
pub struct Sma {
    name: String,
    period: usize,
    buffer: Vec<f64>,
    sum: f64,
    pos: usize,
    count: usize,
}

impl Sma {
    /// Create an SMA with the given period.
    pub fn new(name: impl Into<String>, period: usize) -> Self {
        assert!(period > 0);
        Self {
            name: name.into(),
            period,
            buffer: vec![0.0; period],
            sum: 0.0,
            pos: 0,
            count: 0,
        }
    }

    /// Current SMA value.
    pub fn value(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.sum / self.count.min(self.period) as f64
        }
    }
}

impl Indicator for Sma {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        let price = bar.close.value();
        if self.count >= self.period {
            self.sum -= self.buffer[self.pos];
        }
        self.buffer[self.pos] = price;
        self.sum += price;
        self.pos = (self.pos + 1) % self.period;
        self.count += 1;
        if self.count >= self.period {
            Feature::ready(self.sum / self.period as f64)
        } else {
            Feature::not_ready()
        }
    }

    fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.sum = 0.0;
        self.pos = 0;
        self.count = 0;
    }
}

// ---------------------------------------------------------------------------
// RSI (Wilder smoothing)
// ---------------------------------------------------------------------------

/// Relative Strength Index with Wilder smoothing.
pub struct Rsi {
    name: String,
    period: usize,
    avg_gain: f64,
    avg_loss: f64,
    prev_close: f64,
    count: usize,
}

impl Rsi {
    /// Create an RSI with the given period (typically 14).
    pub fn new(name: impl Into<String>, period: usize) -> Self {
        assert!(period > 0);
        Self {
            name: name.into(),
            period,
            avg_gain: 0.0,
            avg_loss: 0.0,
            prev_close: 0.0,
            count: 0,
        }
    }

    /// Current RSI value [0, 100].
    pub fn value(&self) -> f64 {
        if self.avg_loss == 0.0 {
            100.0
        } else {
            100.0 - 100.0 / (1.0 + self.avg_gain / self.avg_loss)
        }
    }
}

impl Indicator for Rsi {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        let close = bar.close.value();
        if self.count == 0 {
            self.prev_close = close;
            self.count += 1;
            return Feature::not_ready();
        }

        let change = close - self.prev_close;
        let gain = change.max(0.0);
        let loss = (-change).max(0.0);
        self.prev_close = close;

        if self.count <= self.period {
            self.avg_gain += gain / self.period as f64;
            self.avg_loss += loss / self.period as f64;
        } else {
            let p = self.period as f64;
            self.avg_gain = (self.avg_gain * (p - 1.0) + gain) / p;
            self.avg_loss = (self.avg_loss * (p - 1.0) + loss) / p;
        }

        self.count += 1;
        if self.count > self.period {
            Feature::ready(self.value())
        } else {
            Feature::not_ready()
        }
    }

    fn reset(&mut self) {
        self.avg_gain = 0.0;
        self.avg_loss = 0.0;
        self.prev_close = 0.0;
        self.count = 0;
    }
}

// ---------------------------------------------------------------------------
// ATR (Average True Range)
// ---------------------------------------------------------------------------

/// Average True Range (Wilder smoothing).
pub struct Atr {
    name: String,
    period: usize,
    atr: f64,
    prev_close: f64,
    count: usize,
}

impl Atr {
    /// Create an ATR with the given period.
    pub fn new(name: impl Into<String>, period: usize) -> Self {
        assert!(period > 0);
        Self {
            name: name.into(),
            period,
            atr: 0.0,
            prev_close: 0.0,
            count: 0,
        }
    }

    /// Current ATR value.
    pub fn value(&self) -> f64 {
        self.atr
    }
}

impl Indicator for Atr {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        let high = bar.high.value();
        let low = bar.low.value();
        let close = bar.close.value();

        let tr = if self.count == 0 {
            high - low
        } else {
            let a = high - low;
            let b = (high - self.prev_close).abs();
            let c = (low - self.prev_close).abs();
            a.max(b).max(c)
        };

        self.prev_close = close;

        if self.count < self.period {
            self.atr += tr / self.period as f64;
        } else {
            let p = self.period as f64;
            self.atr = (self.atr * (p - 1.0) + tr) / p;
        }

        self.count += 1;
        if self.count >= self.period {
            Feature::ready(self.atr)
        } else {
            Feature::not_ready()
        }
    }

    fn reset(&mut self) {
        self.atr = 0.0;
        self.prev_close = 0.0;
        self.count = 0;
    }
}

// ---------------------------------------------------------------------------
// VWAP (session-reset)
// ---------------------------------------------------------------------------

/// Volume-Weighted Average Price. Resets on `reset()` (call at session open).
pub struct Vwap {
    name: String,
    cum_vol: f64,
    cum_pv: f64,
}

impl Vwap {
    /// Create a VWAP indicator.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            cum_vol: 0.0,
            cum_pv: 0.0,
        }
    }

    /// Current VWAP value.
    pub fn value(&self) -> f64 {
        if self.cum_vol == 0.0 {
            0.0
        } else {
            self.cum_pv / self.cum_vol
        }
    }
}

impl Indicator for Vwap {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        let typical = (bar.high.value() + bar.low.value() + bar.close.value()) / 3.0;
        let vol = bar.volume as f64;
        self.cum_pv += typical * vol;
        self.cum_vol += vol;
        if self.cum_vol > 0.0 {
            Feature::ready(self.cum_pv / self.cum_vol)
        } else {
            Feature::not_ready()
        }
    }

    fn reset(&mut self) {
        self.cum_vol = 0.0;
        self.cum_pv = 0.0;
    }
}

// ---------------------------------------------------------------------------
// Bollinger Bands
// ---------------------------------------------------------------------------

/// Bollinger Bands: SMA ± k * σ.
pub struct BollingerBands {
    name: String,
    sma: Sma,
    period: usize,
    k: f64,
    buffer: Vec<f64>,
    pos: usize,
    count: usize,
}

/// Bollinger output.
#[derive(Debug, Clone, Copy)]
pub struct BollingerOutput {
    /// Middle band (SMA).
    pub middle: f64,
    /// Upper band (SMA + k*σ).
    pub upper: f64,
    /// Lower band (SMA - k*σ).
    pub lower: f64,
    /// Band width as fraction: (upper - lower) / middle.
    pub width: f64,
    /// %B: (price - lower) / (upper - lower).
    pub pct_b: f64,
}

impl BollingerBands {
    /// Create Bollinger Bands with period and multiplier k (typically 2.0).
    pub fn new(name: impl Into<String>, period: usize, k: f64) -> Self {
        let n = name.into();
        Self {
            sma: Sma::new(format!("{}_sma", n), period),
            name: n,
            period,
            k,
            buffer: vec![0.0; period],
            pos: 0,
            count: 0,
        }
    }

    /// Compute current bands. Returns `None` if not yet primed.
    pub fn current(&self) -> Option<BollingerOutput> {
        if self.count < self.period {
            return None;
        }
        let mid = self.sma.value();
        let var: f64 = self.buffer.iter().map(|&x| (x - mid).powi(2)).sum::<f64>()
            / self.period as f64;
        let std = var.sqrt();
        let upper = mid + self.k * std;
        let lower = mid - self.k * std;
        let width = if mid != 0.0 {
            (upper - lower) / mid
        } else {
            0.0
        };
        let last_price = self.buffer[(self.pos + self.period - 1) % self.period];
        let pct_b = if (upper - lower).abs() > 1e-15 {
            (last_price - lower) / (upper - lower)
        } else {
            0.5
        };
        Some(BollingerOutput {
            middle: mid,
            upper,
            lower,
            width,
            pct_b,
        })
    }
}

impl Indicator for BollingerBands {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        self.sma.update(bar);
        let price = bar.close.value();
        self.buffer[self.pos] = price;
        self.pos = (self.pos + 1) % self.period;
        self.count += 1;
        match self.current() {
            Some(bb) => Feature::ready(bb.pct_b),
            None => Feature::not_ready(),
        }
    }

    fn reset(&mut self) {
        self.sma.reset();
        self.buffer.fill(0.0);
        self.pos = 0;
        self.count = 0;
    }
}

// ---------------------------------------------------------------------------
// MACD
// ---------------------------------------------------------------------------

/// MACD (Moving Average Convergence Divergence).
pub struct Macd {
    name: String,
    fast_ema: Ema,
    slow_ema: Ema,
    signal_ema: Ema,
    count: usize,
    slow_period: usize,
}

/// MACD output.
#[derive(Debug, Clone, Copy)]
pub struct MacdOutput {
    /// MACD line (fast EMA - slow EMA).
    pub macd: f64,
    /// Signal line (EMA of MACD line).
    pub signal: f64,
    /// Histogram (MACD - signal).
    pub histogram: f64,
}

impl Macd {
    /// Standard MACD(12, 26, 9).
    pub fn standard(name: impl Into<String>) -> Self {
        Self::new(name, 12, 26, 9)
    }

    /// Custom MACD parameters.
    pub fn new(
        name: impl Into<String>,
        fast_period: usize,
        slow_period: usize,
        signal_period: usize,
    ) -> Self {
        let n = name.into();
        Self {
            fast_ema: Ema::new(format!("{}_fast", n), fast_period),
            slow_ema: Ema::new(format!("{}_slow", n), slow_period),
            signal_ema: Ema::new(format!("{}_sig", n), signal_period),
            name: n,
            count: 0,
            slow_period,
        }
    }

    /// Current MACD output. Returns `None` if not primed.
    pub fn current(&self) -> Option<MacdOutput> {
        if self.count < self.slow_period {
            return None;
        }
        let macd = self.fast_ema.value() - self.slow_ema.value();
        let signal = self.signal_ema.value();
        Some(MacdOutput {
            macd,
            signal,
            histogram: macd - signal,
        })
    }
}

impl Indicator for Macd {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        self.fast_ema.update(bar);
        self.slow_ema.update(bar);
        self.count += 1;

        if self.count >= self.slow_period {
            let macd_val = self.fast_ema.value() - self.slow_ema.value();
            // Feed MACD value into signal EMA via a synthetic bar.
            let synth = Bar {
                ts: bar.ts,
                duration_ns: bar.duration_ns,
                open: Price::new(macd_val),
                high: Price::new(macd_val),
                low: Price::new(macd_val),
                close: Price::new(macd_val),
                volume: 0,
            };
            self.signal_ema.update(&synth);
            Feature::ready(macd_val - self.signal_ema.value())
        } else {
            Feature::not_ready()
        }
    }

    fn reset(&mut self) {
        self.fast_ema.reset();
        self.slow_ema.reset();
        self.signal_ema.reset();
        self.count = 0;
    }
}

// ---------------------------------------------------------------------------
// FeatureSet: aggregate multiple indicators
// ---------------------------------------------------------------------------

/// A collection of indicators that produces a named feature vector on each bar.
pub struct FeatureSet {
    indicators: Vec<Box<dyn Indicator>>,
}

impl FeatureSet {
    /// Create an empty feature set.
    pub fn new() -> Self {
        Self {
            indicators: Vec::new(),
        }
    }

    /// Add an indicator to the set.
    pub fn add(&mut self, indicator: impl Indicator + 'static) {
        self.indicators.push(Box::new(indicator));
    }

    /// Update all indicators with a new bar. Returns the full feature vector.
    pub fn update(&mut self, bar: &Bar) -> Vec<(&str, Feature)> {
        self.indicators
            .iter_mut()
            .map(|ind| {
                let feat = ind.update(bar);
                (ind.name(), feat)
            })
            .collect()
    }

    /// Reset all indicators (e.g. at session boundary).
    pub fn reset_all(&mut self) {
        for ind in &mut self.indicators {
            ind.reset();
        }
    }

    /// Number of indicators.
    pub fn len(&self) -> usize {
        self.indicators.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.indicators.is_empty()
    }
}

impl Default for FeatureSet {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::Ts;

    fn bar_at(close: f64, high: f64, low: f64, volume: u64) -> Bar {
        Bar {
            ts: Ts::from_nanos(0),
            duration_ns: 60_000_000_000,
            open: Price::new(close),
            high: Price::new(high),
            low: Price::new(low),
            close: Price::new(close),
            volume,
        }
    }

    #[test]
    fn ema_converges() {
        let mut ema = Ema::new("ema_10", 10);
        for i in 0..100 {
            let b = bar_at(100.0, 101.0, 99.0, 100);
            let f = ema.update(&b);
            if i >= 9 {
                assert!(f.ready);
                assert!((f.value - 100.0).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn sma_correct_after_prime() {
        let mut sma = Sma::new("sma_3", 3);
        let vals = [10.0, 20.0, 30.0, 40.0, 50.0];
        let mut results = Vec::new();
        for &v in &vals {
            let b = bar_at(v, v, v, 100);
            results.push(sma.update(&b));
        }
        assert!(!results[1].ready);
        assert!(results[2].ready);
        assert!((results[2].value - 20.0).abs() < 1e-10); // (10+20+30)/3
        assert!((results[3].value - 30.0).abs() < 1e-10); // (20+30+40)/3
        assert!((results[4].value - 40.0).abs() < 1e-10); // (30+40+50)/3
    }

    #[test]
    fn rsi_stays_bounded() {
        let mut rsi = Rsi::new("rsi_14", 14);
        for i in 0..200 {
            let price = 100.0 + (i as f64 * 0.1).sin() * 10.0;
            let b = bar_at(price, price + 1.0, price - 1.0, 100);
            let f = rsi.update(&b);
            if f.ready {
                assert!(f.value >= 0.0 && f.value <= 100.0);
            }
        }
    }

    #[test]
    fn atr_positive() {
        let mut atr = Atr::new("atr_14", 14);
        for i in 0..50 {
            let base = 100.0 + i as f64;
            let b = bar_at(base, base + 2.0, base - 2.0, 100);
            let f = atr.update(&b);
            if f.ready {
                assert!(f.value > 0.0);
            }
        }
    }

    #[test]
    fn vwap_tracks_typical_price() {
        let mut vwap = Vwap::new("vwap");
        // All bars have same typical price → VWAP should equal it.
        for _ in 0..10 {
            let b = Bar {
                ts: Ts::from_nanos(0),
                duration_ns: 60_000_000_000,
                open: Price::new(100.0),
                high: Price::new(103.0),
                low: Price::new(99.0),
                close: Price::new(101.0),
                volume: 100,
            };
            let f = vwap.update(&b);
            assert!(f.ready);
            // typical = (103+99+101)/3 = 101.0
            assert!((f.value - 101.0).abs() < 1e-10);
        }
    }

    #[test]
    fn feature_set_aggregates() {
        let mut fs = FeatureSet::new();
        fs.add(Ema::new("ema_5", 5));
        fs.add(Sma::new("sma_5", 5));
        fs.add(Rsi::new("rsi_14", 14));

        let b = bar_at(100.0, 101.0, 99.0, 500);
        let features = fs.update(&b);
        assert_eq!(features.len(), 3);
    }
}
