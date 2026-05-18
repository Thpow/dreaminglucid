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
// ADX (Average Directional Index) — Wilder smoothing
// ---------------------------------------------------------------------------

/// Average Directional Index. Measures *trend strength* (not direction).
///
/// ADX > 25 typically indicates a strong trend; ADX < 20 indicates a weak
/// trend or chop. Computed via Wilder smoothing of `+DM`, `-DM`, and `TR`.
///
/// Output via [`Indicator::update`] is the ADX value itself. Use
/// [`Adx::current`] to also retrieve `+DI` and `-DI`.
pub struct Adx {
    name: String,
    period: usize,
    smoothed_plus_dm: f64,
    smoothed_minus_dm: f64,
    smoothed_tr: f64,
    adx: f64,
    prev_high: f64,
    prev_low: f64,
    prev_close: f64,
    count: usize,
    /// Number of DX samples accumulated for the initial ADX average.
    dx_samples: usize,
}

/// ADX output bundle (trend strength + directional indicators).
#[derive(Debug, Clone, Copy)]
pub struct AdxOutput {
    /// ADX value (0–100).
    pub adx: f64,
    /// Plus directional indicator (+DI).
    pub plus_di: f64,
    /// Minus directional indicator (-DI).
    pub minus_di: f64,
}

impl Adx {
    /// Create an ADX with the given Wilder period (typically 14).
    pub fn new(name: impl Into<String>, period: usize) -> Self {
        assert!(period > 0);
        Self {
            name: name.into(),
            period,
            smoothed_plus_dm: 0.0,
            smoothed_minus_dm: 0.0,
            smoothed_tr: 0.0,
            adx: 0.0,
            prev_high: 0.0,
            prev_low: 0.0,
            prev_close: 0.0,
            count: 0,
            dx_samples: 0,
        }
    }

    /// Current ADX value (may be zero if not yet primed).
    pub fn value(&self) -> f64 {
        self.adx
    }

    /// Current ADX + DI bundle. Returns `None` until primed (requires
    /// `2 * period` bars: `period` for DM smoothing + `period` for ADX
    /// smoothing).
    pub fn current(&self) -> Option<AdxOutput> {
        if self.dx_samples < self.period || self.smoothed_tr <= 0.0 {
            return None;
        }
        let plus_di = 100.0 * self.smoothed_plus_dm / self.smoothed_tr;
        let minus_di = 100.0 * self.smoothed_minus_dm / self.smoothed_tr;
        Some(AdxOutput {
            adx: self.adx,
            plus_di,
            minus_di,
        })
    }
}

impl Indicator for Adx {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        let high = bar.high.value();
        let low = bar.low.value();
        let close = bar.close.value();

        if self.count == 0 {
            self.prev_high = high;
            self.prev_low = low;
            self.prev_close = close;
            self.count = 1;
            return Feature::not_ready();
        }

        // Directional movement.
        let up_move = high - self.prev_high;
        let down_move = self.prev_low - low;
        let plus_dm = if up_move > down_move && up_move > 0.0 {
            up_move
        } else {
            0.0
        };
        let minus_dm = if down_move > up_move && down_move > 0.0 {
            down_move
        } else {
            0.0
        };

        // True range.
        let tr = (high - low)
            .max((high - self.prev_close).abs())
            .max((low - self.prev_close).abs());

        // Wilder smoothing.
        let p = self.period as f64;
        if self.count <= self.period {
            // Accumulating initial sums.
            self.smoothed_plus_dm += plus_dm;
            self.smoothed_minus_dm += minus_dm;
            self.smoothed_tr += tr;
        } else {
            self.smoothed_plus_dm = self.smoothed_plus_dm - self.smoothed_plus_dm / p + plus_dm;
            self.smoothed_minus_dm =
                self.smoothed_minus_dm - self.smoothed_minus_dm / p + minus_dm;
            self.smoothed_tr = self.smoothed_tr - self.smoothed_tr / p + tr;
        }

        self.prev_high = high;
        self.prev_low = low;
        self.prev_close = close;
        self.count += 1;

        // Need at least `period + 1` bars before we can compute DX.
        if self.count <= self.period || self.smoothed_tr <= 0.0 {
            return Feature::not_ready();
        }

        let plus_di = 100.0 * self.smoothed_plus_dm / self.smoothed_tr;
        let minus_di = 100.0 * self.smoothed_minus_dm / self.smoothed_tr;
        let di_sum = plus_di + minus_di;
        let dx = if di_sum > 0.0 {
            100.0 * (plus_di - minus_di).abs() / di_sum
        } else {
            0.0
        };

        // Initial ADX = simple average of first `period` DX values, then
        // Wilder-smoothed thereafter.
        if self.dx_samples < self.period {
            self.adx = (self.adx * self.dx_samples as f64 + dx) / (self.dx_samples + 1) as f64;
            self.dx_samples += 1;
        } else {
            self.adx = (self.adx * (p - 1.0) + dx) / p;
        }

        if self.dx_samples >= self.period {
            Feature::ready(self.adx)
        } else {
            Feature::not_ready()
        }
    }

    fn reset(&mut self) {
        self.smoothed_plus_dm = 0.0;
        self.smoothed_minus_dm = 0.0;
        self.smoothed_tr = 0.0;
        self.adx = 0.0;
        self.prev_high = 0.0;
        self.prev_low = 0.0;
        self.prev_close = 0.0;
        self.count = 0;
        self.dx_samples = 0;
    }
}

// ---------------------------------------------------------------------------
// Hurst Exponent (rolling rescaled-range)
// ---------------------------------------------------------------------------

/// Rolling Hurst exponent estimated via the rescaled-range (R/S) method.
///
/// Interpretation:
/// - `H ≈ 0.5`: random walk (Brownian motion)
/// - `H > 0.5`: persistent / trending
/// - `H < 0.5`: anti-persistent / mean-reverting
///
/// This is an *online* estimator: it keeps a rolling window of the last
/// `window` log-returns and recomputes R/S over a small set of subwindow
/// sizes whenever a new bar arrives. Cost is `O(window)` per update.
pub struct Hurst {
    name: String,
    window: usize,
    log_returns: std::collections::VecDeque<f64>,
    prev_close: f64,
    primed: bool,
}

impl Hurst {
    /// Create a Hurst estimator over a rolling window of returns
    /// (typical: 100–256).
    pub fn new(name: impl Into<String>, window: usize) -> Self {
        assert!(window >= 16, "Hurst window must be >= 16 for a stable R/S fit");
        Self {
            name: name.into(),
            window,
            log_returns: std::collections::VecDeque::with_capacity(window),
            prev_close: 0.0,
            primed: false,
        }
    }

    /// Compute the Hurst exponent from the current rolling window.
    ///
    /// Uses subwindow sizes that are powers-of-two-like divisors of the
    /// window length. Returns `None` if not yet primed.
    pub fn current(&self) -> Option<f64> {
        if self.log_returns.len() < self.window {
            return None;
        }
        let series: Vec<f64> = self.log_returns.iter().copied().collect();
        rescaled_range_hurst(&series)
    }
}

impl Indicator for Hurst {
    fn name(&self) -> &str {
        &self.name
    }

    fn update(&mut self, bar: &Bar) -> Feature {
        let close = bar.close.value();
        if !self.primed {
            self.prev_close = close;
            self.primed = true;
            return Feature::not_ready();
        }
        let lr = if self.prev_close > 0.0 && close > 0.0 {
            (close / self.prev_close).ln()
        } else {
            0.0
        };
        self.prev_close = close;
        if self.log_returns.len() == self.window {
            self.log_returns.pop_front();
        }
        self.log_returns.push_back(lr);
        match self.current() {
            Some(h) => Feature::ready(h),
            None => Feature::not_ready(),
        }
    }

    fn reset(&mut self) {
        self.log_returns.clear();
        self.prev_close = 0.0;
        self.primed = false;
    }
}

/// Rescaled-range (R/S) estimator of the Hurst exponent.
///
/// For a series of length `n`, computes R/S at several subwindow sizes
/// `k ∈ {n, n/2, n/4, n/8, ...}` (down to a minimum of 8) and fits
/// `log(R/S) = H * log(k) + c` by least squares. Returns the slope `H`.
pub fn rescaled_range_hurst(series: &[f64]) -> Option<f64> {
    let n = series.len();
    if n < 16 {
        return None;
    }
    let mut log_k: Vec<f64> = Vec::new();
    let mut log_rs: Vec<f64> = Vec::new();

    let mut k = n;
    while k >= 8 {
        // Number of non-overlapping subwindows of length k.
        let num = n / k;
        if num == 0 {
            break;
        }
        let mut rs_values = Vec::with_capacity(num);
        for i in 0..num {
            let start = i * k;
            let sub = &series[start..start + k];
            let mean = sub.iter().sum::<f64>() / k as f64;
            // Cumulative deviations.
            let mut cumdev = 0.0;
            let mut max_cd = f64::NEG_INFINITY;
            let mut min_cd = f64::INFINITY;
            for &x in sub {
                cumdev += x - mean;
                if cumdev > max_cd {
                    max_cd = cumdev;
                }
                if cumdev < min_cd {
                    min_cd = cumdev;
                }
            }
            let r = max_cd - min_cd;
            // Standard deviation (population).
            let var = sub.iter().map(|&x| (x - mean).powi(2)).sum::<f64>() / k as f64;
            let s = var.sqrt();
            if s > 1e-12 && r > 0.0 {
                rs_values.push(r / s);
            }
        }
        if !rs_values.is_empty() {
            let avg_rs = rs_values.iter().sum::<f64>() / rs_values.len() as f64;
            if avg_rs > 0.0 {
                log_k.push((k as f64).ln());
                log_rs.push(avg_rs.ln());
            }
        }
        k /= 2;
    }

    if log_k.len() < 3 {
        return None;
    }

    // Least-squares slope of log(R/S) vs log(k).
    let m: f64 = log_k.iter().sum::<f64>() / log_k.len() as f64;
    let r_mean: f64 = log_rs.iter().sum::<f64>() / log_rs.len() as f64;
    let mut num = 0.0;
    let mut den = 0.0;
    for i in 0..log_k.len() {
        let dk = log_k[i] - m;
        num += dk * (log_rs[i] - r_mean);
        den += dk * dk;
    }
    if den.abs() < 1e-15 {
        return None;
    }
    Some(num / den)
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
    fn adx_strong_trend_high_value() {
        let mut adx = Adx::new("adx_14", 14);
        // Monotonically rising series → strong uptrend → ADX should be high.
        let mut last_ready_adx = 0.0;
        for i in 0..200 {
            let base = 100.0 + i as f64 * 0.5;
            let b = bar_at(base, base + 0.5, base - 0.1, 100);
            let f = adx.update(&b);
            if f.ready {
                assert!(f.value >= 0.0 && f.value <= 100.0);
                last_ready_adx = f.value;
            }
        }
        assert!(
            last_ready_adx > 25.0,
            "ADX should be > 25 for strong trend, got {}",
            last_ready_adx
        );
    }

    #[test]
    fn adx_chop_low_value() {
        let mut adx = Adx::new("adx_14", 14);
        // Mean-reverting series → weak trend → ADX should be low.
        let mut last_ready_adx = 100.0;
        for i in 0..400 {
            let base = 100.0 + ((i as f64 * 0.3).sin() * 0.5);
            let b = bar_at(base, base + 0.05, base - 0.05, 100);
            let f = adx.update(&b);
            if f.ready {
                last_ready_adx = f.value;
            }
        }
        assert!(
            last_ready_adx < 30.0,
            "ADX should be relatively low for chop, got {}",
            last_ready_adx
        );
    }

    #[test]
    fn hurst_random_walk_near_half() {
        // Pure random walk: H should be ~0.5 (within tolerance for short series).
        use std::f64::consts::PI;
        let series: Vec<f64> = (0..256)
            .map(|i| {
                // Pseudo-random returns from a deterministic seed.
                let x = (i as f64 * 12.9898 + 78.233).sin();
                let frac = (x * 43758.5453).rem_euclid(1.0);
                (frac - 0.5) * 0.02 // ~symmetric around 0
            })
            .collect();
        let h = rescaled_range_hurst(&series).expect("should fit");
        // R/S has finite-sample bias above 0.5; tolerate a generous band.
        assert!(h > 0.3 && h < 0.85, "H out of range for random walk: {}", h);
        let _ = PI; // silence unused if reorganized
    }

    #[test]
    fn hurst_persistent_above_half() {
        // AR(1) with strong positive autocorrelation phi = 0.95 generates a
        // persistent series whose R/S exponent should be well above 0.5.
        let mut x = 0.0_f64;
        let mut series = Vec::with_capacity(512);
        for i in 0..512 {
            // Deterministic pseudo-noise.
            let n = (i as f64 * 12.9898 + 78.233).sin();
            let noise = ((n * 43758.5453).rem_euclid(1.0) - 0.5) * 0.02;
            x = 0.95 * x + noise;
            series.push(x);
        }
        let h = rescaled_range_hurst(&series).expect("R/S should fit");
        assert!(
            h > 0.55,
            "AR(1, phi=0.95) should yield H > 0.55, got {}",
            h
        );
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
