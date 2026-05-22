//! Strategy API.
//!
//! Strategies are pure functions over an event stream. They produce
//! `OrderIntent`s, which are then evaluated by the prop-rules engine and (if
//! approved) routed to execution. Strategies do **not** see fills directly —
//! they receive `PositionUpdate` events to keep their internal book in sync.
//!
//! At MVP scope we ship one baseline strategy: a moving-average crossover.
//! It exists to prove the wiring end-to-end and is *not* an alpha claim.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{InstrumentMeta, Qty, Side, StrategyId, Symbol, Ts};
use event_model::{Bar, OrderIntent, OrderType, PositionUpdateEvt};
use std::collections::VecDeque;

/// Runtime context handed to a strategy on every event.
#[derive(Debug)]
pub struct StrategyCtx<'a> {
    /// Current event timestamp.
    pub ts: Ts,
    /// Instrument the event pertains to (if applicable).
    pub meta: &'a InstrumentMeta,
    /// Current Point of Control (if available).
    pub poc: Option<f64>,
    /// Current Value Area High (if available).
    pub vah: Option<f64>,
    /// Current Value Area Low (if available).
    pub val: Option<f64>,
    /// Current VWAP (if available).
    pub vwap: Option<f64>,
}

/// Strategy trait. Methods default to no-ops so strategies only override the
/// hooks they care about.
pub trait Strategy: Send {
    /// Stable identifier.
    fn id(&self) -> &StrategyId;

    /// Called once at start.
    fn on_start(&mut self, _meta: &InstrumentMeta) {}

    /// Called on every bar event for the subscribed symbol.
    fn on_bar(&mut self, _ctx: &StrategyCtx<'_>, _bar: &Bar, _out: &mut Vec<OrderIntent>) {}

    /// Called whenever the runtime applies a fill to our position.
    fn on_position_update(&mut self, _evt: &PositionUpdateEvt) {}
}

// -- Sample strategy: MA-cross ----------------------------------------------

/// Plumbing-test strategy: crosses a fast and slow simple moving average over
/// closes. Goes long when fast crosses above slow, flat when it crosses back.
pub struct MaCross {
    id: StrategyId,
    symbol: Symbol,
    fast_n: usize,
    slow_n: usize,
    fast: VecDeque<f64>,
    slow: VecDeque<f64>,
    fast_sum: f64,
    slow_sum: f64,
    last_signal: i32, // -1, 0, +1
    qty: i64,
    net_qty: i64,
}

impl MaCross {
    /// Construct.
    ///
    /// * `fast_n` < `slow_n`
    /// * `qty` is the absolute target position size.
    pub fn new(id: impl Into<String>, symbol: Symbol, fast_n: usize, slow_n: usize, qty: i64) -> Self {
        assert!(fast_n > 0 && slow_n > fast_n, "require 0 < fast_n < slow_n");
        Self {
            id: StrategyId::new(id),
            symbol,
            fast_n,
            slow_n,
            fast: VecDeque::with_capacity(fast_n),
            slow: VecDeque::with_capacity(slow_n),
            fast_sum: 0.0,
            slow_sum: 0.0,
            last_signal: 0,
            qty,
            net_qty: 0,
        }
    }

    fn push(&mut self, px: f64) -> Option<(f64, f64)> {
        if self.fast.len() == self.fast_n {
            self.fast_sum -= self.fast.pop_front().unwrap();
        }
        self.fast.push_back(px);
        self.fast_sum += px;
        if self.slow.len() == self.slow_n {
            self.slow_sum -= self.slow.pop_front().unwrap();
        }
        self.slow.push_back(px);
        self.slow_sum += px;

        if self.slow.len() < self.slow_n {
            return None;
        }
        Some((
            self.fast_sum / self.fast.len() as f64,
            self.slow_sum / self.slow.len() as f64,
        ))
    }
}

impl Strategy for MaCross {
    fn id(&self) -> &StrategyId {
        &self.id
    }

    fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar, out: &mut Vec<OrderIntent>) {
        if ctx.meta.symbol != self.symbol {
            return;
        }
        let Some((fast_ma, slow_ma)) = self.push(bar.close.value()) else {
            return;
        };
        let signal = if fast_ma > slow_ma {
            1
        } else if fast_ma < slow_ma {
            -1
        } else {
            0
        };
        if signal == self.last_signal {
            return;
        }
        self.last_signal = signal;

        // Target net position: +qty when long signal, 0 when flat/short signal
        // (we deliberately do not allow shorts in this baseline to keep prop-
        // rule interactions easier to reason about).
        let target: i64 = if signal == 1 { self.qty } else { 0 };
        let delta = target - self.net_qty;
        if delta == 0 {
            return;
        }
        let side = if delta > 0 { Side::Buy } else { Side::Sell };
        out.push(OrderIntent {
            ts: ctx.ts,
            strategy: self.id.clone(),
            symbol: self.symbol.clone(),
            side,
            qty: Qty::new(delta.abs()),
            order_type: OrderType::Market,
            client_tag: format!("ma-cross-{}", signal),
        });
    }

    fn on_position_update(&mut self, evt: &PositionUpdateEvt) {
        if evt.symbol == self.symbol {
            self.net_qty = evt.net_qty.value();
        }
    }
}

// -- Enhanced strategy: Volume Profile MA-cross ------------------------------

/// Enhanced plumbing-test strategy: crosses a fast and slow simple moving average,
/// but gates entries based on proximity to the Point of Control (POC) or Value Area.
/// Goes long only if the fast crosses above the slow AND the price is within the Value Area.
pub struct VolumeProfileMaCross {
    id: StrategyId,
    symbol: Symbol,
    fast_n: usize,
    slow_n: usize,
    fast: VecDeque<f64>,
    slow: VecDeque<f64>,
    fast_sum: f64,
    slow_sum: f64,
    last_signal: i32, // -1, 0, +1
    qty: i64,
    net_qty: i64,
}

impl VolumeProfileMaCross {
    /// Construct.
    pub fn new(id: impl Into<String>, symbol: Symbol, fast_n: usize, slow_n: usize, qty: i64) -> Self {
        assert!(fast_n > 0 && slow_n > fast_n, "require 0 < fast_n < slow_n");
        Self {
            id: StrategyId::new(id),
            symbol,
            fast_n,
            slow_n,
            fast: VecDeque::with_capacity(fast_n),
            slow: VecDeque::with_capacity(slow_n),
            fast_sum: 0.0,
            slow_sum: 0.0,
            last_signal: 0,
            qty,
            net_qty: 0,
        }
    }

    fn push(&mut self, px: f64) -> Option<(f64, f64)> {
        if self.fast.len() == self.fast_n {
            self.fast_sum -= self.fast.pop_front().unwrap();
        }
        self.fast.push_back(px);
        self.fast_sum += px;
        if self.slow.len() == self.slow_n {
            self.slow_sum -= self.slow.pop_front().unwrap();
        }
        self.slow.push_back(px);
        self.slow_sum += px;

        if self.slow.len() < self.slow_n {
            return None;
        }
        Some((
            self.fast_sum / self.fast.len() as f64,
            self.slow_sum / self.slow.len() as f64,
        ))
    }
}

impl Strategy for VolumeProfileMaCross {
    fn id(&self) -> &StrategyId {
        &self.id
    }

    fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar, out: &mut Vec<OrderIntent>) {
        if ctx.meta.symbol != self.symbol {
            return;
        }
        let Some((fast_ma, slow_ma)) = self.push(bar.close.value()) else {
            return;
        };
        let signal = if fast_ma > slow_ma {
            1
        } else if fast_ma < slow_ma {
            -1
        } else {
            0
        };
        if signal == self.last_signal {
            return;
        }
        self.last_signal = signal;

        let mut target = if signal == 1 { self.qty } else { 0 };

        // Volume Profile gating: only go long if price is within the Value Area
        if target > 0 {
            let in_va = match (ctx.val, ctx.vah) {
                (Some(val), Some(vah)) => bar.close.value() >= val && bar.close.value() <= vah,
                _ => true, // Default to true if VP is still priming
            };
            if !in_va {
                target = 0; // Filter out signal
            }
        }

        let delta = target - self.net_qty;
        if delta == 0 {
            return;
        }
        let side = if delta > 0 { Side::Buy } else { Side::Sell };
        out.push(OrderIntent {
            ts: ctx.ts,
            strategy: self.id.clone(),
            symbol: self.symbol.clone(),
            side,
            qty: Qty::new(delta.abs()),
            order_type: OrderType::Market,
            client_tag: format!("vp-ma-cross-{}", signal),
        });
    }

    fn on_position_update(&mut self, evt: &PositionUpdateEvt) {
        if evt.symbol == self.symbol {
            self.net_qty = evt.net_qty.value();
        }
    }
}

// -- RSI Mean Reversion Strategy ---------------------------------------------

/// Wilder's RSI mean-reversion strategy.
///
/// Buys when RSI drops below `oversold` (e.g. 30) — price is stretched to the
/// downside and likely to revert. Sells when RSI rises above `overbought`
/// (e.g. 70). Exits when RSI crosses back to neutral zone.
pub struct RsiMeanReversion {
    id: StrategyId,
    symbol: Symbol,
    period: usize,
    oversold: f64,
    overbought: f64,
    qty: i64,
    net_qty: i64,
    avg_gain: f64,
    avg_loss: f64,
    prev_close: f64,
    count: usize,
    last_signal: i32,
}

impl RsiMeanReversion {
    /// Construct an RSI mean-reversion strategy.
    ///
    /// * `period` — RSI lookback (typically 14).
    /// * `oversold` — RSI level below which we buy (e.g. 30.0).
    /// * `overbought` — RSI level above which we sell (e.g. 70.0).
    pub fn new(
        id: impl Into<String>,
        symbol: Symbol,
        period: usize,
        oversold: f64,
        overbought: f64,
        qty: i64,
    ) -> Self {
        assert!(period > 0, "RSI period must be > 0");
        assert!(oversold < overbought, "oversold must be < overbought");
        Self {
            id: StrategyId::new(id),
            symbol,
            period,
            oversold,
            overbought,
            qty,
            net_qty: 0,
            avg_gain: 0.0,
            avg_loss: 0.0,
            prev_close: 0.0,
            count: 0,
            last_signal: 0,
        }
    }

    fn compute_rsi(&mut self, close: f64) -> Option<f64> {
        if self.count == 0 {
            self.prev_close = close;
            self.count += 1;
            return None;
        }

        let change = close - self.prev_close;
        self.prev_close = close;
        self.count += 1;

        let gain = if change > 0.0 { change } else { 0.0 };
        let loss = if change < 0.0 { -change } else { 0.0 };

        if self.count <= self.period {
            // Accumulate initial window
            self.avg_gain += gain / self.period as f64;
            self.avg_loss += loss / self.period as f64;
            return None;
        } else if self.count == self.period + 1 {
            // First RSI value uses simple average already accumulated
            self.avg_gain = (self.avg_gain * self.period as f64 + gain) / self.period as f64;
            self.avg_loss = (self.avg_loss * self.period as f64 + loss) / self.period as f64;
        } else {
            // Wilder's smoothing
            self.avg_gain = (self.avg_gain * (self.period - 1) as f64 + gain) / self.period as f64;
            self.avg_loss = (self.avg_loss * (self.period - 1) as f64 + loss) / self.period as f64;
        }

        if self.avg_loss == 0.0 {
            return Some(100.0);
        }
        let rs = self.avg_gain / self.avg_loss;
        Some(100.0 - (100.0 / (1.0 + rs)))
    }
}

impl Strategy for RsiMeanReversion {
    fn id(&self) -> &StrategyId {
        &self.id
    }

    fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar, out: &mut Vec<OrderIntent>) {
        if ctx.meta.symbol != self.symbol {
            return;
        }
        let Some(rsi) = self.compute_rsi(bar.close.value()) else {
            return;
        };

        let signal = if rsi < self.oversold {
            1 // oversold -> buy
        } else if rsi > self.overbought {
            -1 // overbought -> sell/exit
        } else {
            0
        };

        if signal == self.last_signal {
            return;
        }
        self.last_signal = signal;

        let target: i64 = if signal == 1 { self.qty } else { 0 };
        let delta = target - self.net_qty;
        if delta == 0 {
            return;
        }
        let side = if delta > 0 { Side::Buy } else { Side::Sell };
        out.push(OrderIntent {
            ts: ctx.ts,
            strategy: self.id.clone(),
            symbol: self.symbol.clone(),
            side,
            qty: Qty::new(delta.abs()),
            order_type: OrderType::Market,
            client_tag: format!("rsi-revert-{}", signal),
        });
    }

    fn on_position_update(&mut self, evt: &PositionUpdateEvt) {
        if evt.symbol == self.symbol {
            self.net_qty = evt.net_qty.value();
        }
    }
}

// -- Bollinger Band Breakout Strategy ----------------------------------------

/// Bollinger Band breakout strategy.
///
/// Tracks the N-period SMA and standard deviation of closes. When price
/// closes above the upper band (SMA + `num_std` * sigma), goes long expecting
/// momentum continuation. Exits when price retreats to the middle band.
pub struct BollingerBreakout {
    id: StrategyId,
    symbol: Symbol,
    period: usize,
    num_std: f64,
    qty: i64,
    net_qty: i64,
    closes: VecDeque<f64>,
    last_signal: i32,
}

impl BollingerBreakout {
    /// Construct a Bollinger Band breakout strategy.
    ///
    /// * `period` — SMA lookback for the middle band (typically 20).
    /// * `num_std` — Number of standard deviations for the bands (typically 2.0).
    pub fn new(
        id: impl Into<String>,
        symbol: Symbol,
        period: usize,
        num_std: f64,
        qty: i64,
    ) -> Self {
        assert!(period >= 2, "BB period must be >= 2");
        Self {
            id: StrategyId::new(id),
            symbol,
            period,
            num_std,
            qty,
            net_qty: 0,
            closes: VecDeque::with_capacity(period),
            last_signal: 0,
        }
    }

    fn bands(&self) -> Option<(f64, f64, f64)> {
        if self.closes.len() < self.period {
            return None;
        }
        let sum: f64 = self.closes.iter().sum();
        let mean = sum / self.period as f64;
        let variance: f64 =
            self.closes.iter().map(|&x| (x - mean).powi(2)).sum::<f64>() / self.period as f64;
        let std_dev = variance.sqrt();
        Some((
            mean - self.num_std * std_dev, // lower band
            mean,                          // middle band (SMA)
            mean + self.num_std * std_dev,  // upper band
        ))
    }
}

impl Strategy for BollingerBreakout {
    fn id(&self) -> &StrategyId {
        &self.id
    }

    fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar, out: &mut Vec<OrderIntent>) {
        if ctx.meta.symbol != self.symbol {
            return;
        }
        let close = bar.close.value();
        if self.closes.len() == self.period {
            self.closes.pop_front();
        }
        self.closes.push_back(close);

        let Some((lower, middle, upper)) = self.bands() else {
            return;
        };

        let signal = if close > upper {
            1 // breakout above upper band -> long
        } else if close < lower {
            -1 // breakdown below lower band -> short exit
        } else if close < middle && self.last_signal == 1 {
            0 // retreated to mean -> flatten
        } else if close > middle && self.last_signal == -1 {
            0 // retreated to mean -> flatten
        } else {
            self.last_signal
        };

        if signal == self.last_signal {
            return;
        }
        self.last_signal = signal;

        let target: i64 = if signal == 1 { self.qty } else { 0 };
        let delta = target - self.net_qty;
        if delta == 0 {
            return;
        }
        let side = if delta > 0 { Side::Buy } else { Side::Sell };
        out.push(OrderIntent {
            ts: ctx.ts,
            strategy: self.id.clone(),
            symbol: self.symbol.clone(),
            side,
            qty: Qty::new(delta.abs()),
            order_type: OrderType::Market,
            client_tag: format!("bb-breakout-{}", signal),
        });
    }

    fn on_position_update(&mut self, evt: &PositionUpdateEvt) {
        if evt.symbol == self.symbol {
            self.net_qty = evt.net_qty.value();
        }
    }
}

// -- VWAP Deviation Strategy -------------------------------------------------

/// VWAP deviation mean-reversion strategy.
///
/// Computes a running session VWAP and standard deviation of price around it.
/// Buys when price drops more than `entry_std` deviations below VWAP (oversold
/// relative to volume-weighted fair value). Exits when price returns to VWAP.
pub struct VwapDeviation {
    id: StrategyId,
    symbol: Symbol,
    entry_std: f64,
    qty: i64,
    net_qty: i64,
    cum_vol: f64,
    cum_pv: f64,
    cum_pv2: f64,
    count: usize,
    last_signal: i32,
}

impl VwapDeviation {
    /// Construct a VWAP deviation strategy.
    ///
    /// * `entry_std` — Number of standard deviations from VWAP to trigger entry (e.g. 1.5).
    pub fn new(
        id: impl Into<String>,
        symbol: Symbol,
        entry_std: f64,
        qty: i64,
    ) -> Self {
        assert!(entry_std > 0.0, "entry_std must be positive");
        Self {
            id: StrategyId::new(id),
            symbol,
            entry_std,
            qty,
            net_qty: 0,
            cum_vol: 0.0,
            cum_pv: 0.0,
            cum_pv2: 0.0,
            count: 0,
            last_signal: 0,
        }
    }

    fn update_vwap(&mut self, typical_price: f64, volume: f64) -> Option<(f64, f64)> {
        self.cum_vol += volume;
        self.cum_pv += typical_price * volume;
        self.cum_pv2 += typical_price * typical_price * volume;
        self.count += 1;

        if self.cum_vol <= 0.0 || self.count < 20 {
            return None;
        }
        let vwap = self.cum_pv / self.cum_vol;
        let variance = (self.cum_pv2 / self.cum_vol) - vwap * vwap;
        let std_dev = if variance > 0.0 { variance.sqrt() } else { 0.0 };
        Some((vwap, std_dev))
    }
}

impl Strategy for VwapDeviation {
    fn id(&self) -> &StrategyId {
        &self.id
    }

    fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar, out: &mut Vec<OrderIntent>) {
        if ctx.meta.symbol != self.symbol {
            return;
        }
        let typical = (bar.high.value() + bar.low.value() + bar.close.value()) / 3.0;
        let vol = bar.volume as f64;

        let Some((vwap, std_dev)) = self.update_vwap(typical, vol) else {
            return;
        };

        if std_dev < 0.001 {
            return; // avoid signals when volatility is negligible
        }

        let z_score = (bar.close.value() - vwap) / std_dev;

        let signal = if z_score < -self.entry_std {
            1 // oversold relative to VWAP -> buy
        } else if z_score > self.entry_std {
            -1 // overbought relative to VWAP -> sell signal
        } else if z_score.abs() < 0.5 && self.last_signal != 0 {
            0 // returned to fair value -> flatten
        } else {
            self.last_signal
        };

        if signal == self.last_signal {
            return;
        }
        self.last_signal = signal;

        let target: i64 = if signal == 1 { self.qty } else { 0 };
        let delta = target - self.net_qty;
        if delta == 0 {
            return;
        }
        let side = if delta > 0 { Side::Buy } else { Side::Sell };
        out.push(OrderIntent {
            ts: ctx.ts,
            strategy: self.id.clone(),
            symbol: self.symbol.clone(),
            side,
            qty: Qty::new(delta.abs()),
            order_type: OrderType::Market,
            client_tag: format!("vwap-dev-{}", signal),
        });
    }

    fn on_position_update(&mut self, evt: &PositionUpdateEvt) {
        if evt.symbol == self.symbol {
            self.net_qty = evt.net_qty.value();
        }
    }
}
