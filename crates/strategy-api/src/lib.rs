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
