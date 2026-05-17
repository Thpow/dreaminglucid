//! Execution simulator (MVP).
//!
//! This is the *minimum-credible* fill model:
//!
//! * Market orders fill immediately against the next bar's open with
//!   half-spread + linear-impact slippage proportional to qty / typical-vol.
//! * Limit orders only fill if the next bar's price range crosses the limit.
//!
//! It is **not** a queue-position model. Phase 6 of the blueprint replaces
//! this with order-book reconstruction and queue-aware fills. The interface
//! `ExecutionSim` is what later models will implement.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{InstrumentMeta, Price, Side};
use event_model::{Bar, OrderFilledEvt, OrderSubmittedEvt, OrderType};
use serde::{Deserialize, Serialize};

/// Slippage / impact parameters.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SlippageModel {
    /// Half-spread cost in price ticks.
    pub half_spread_ticks: f64,
    /// Linear impact coefficient: extra slip = `impact_per_contract * qty`.
    /// Expressed in price ticks per contract.
    pub impact_ticks_per_contract: f64,
    /// Per-contract commission, in instrument currency.
    pub commission_per_contract: f64,
}

impl Default for SlippageModel {
    fn default() -> Self {
        // Modest assumptions for an ES-like product on a retail / prop-firm-
        // grade gateway. *Verify against measured fill quality before live.*
        Self {
            half_spread_ticks: 0.5,
            impact_ticks_per_contract: 0.05,
            commission_per_contract: 4.0,
        }
    }
}

/// Trait for execution simulators. Implementors must be deterministic
/// w.r.t. the inputs they receive in the order they receive them.
pub trait ExecutionSim {
    /// Notify the simulator of a new submitted order. The simulator queues
    /// the order until the next call to `on_bar` for that symbol.
    fn submit(&mut self, order: OrderSubmittedEvt);

    /// Process a bar event. Resolves any queued orders for `meta.symbol` and
    /// emits zero or more `OrderFilledEvt`s into `out`.
    fn on_bar(&mut self, bar: &Bar, meta: &InstrumentMeta, out: &mut Vec<OrderFilledEvt>);

    /// Number of orders currently queued (untestable internal state for
    /// verification only).
    fn pending(&self) -> usize;
}

/// MVP simulator.
#[derive(Debug, Default)]
pub struct BarFillSim {
    queue: Vec<OrderSubmittedEvt>,
    slippage: SlippageModel,
}

impl BarFillSim {
    /// Construct with the given slippage model.
    pub fn new(slippage: SlippageModel) -> Self {
        Self {
            queue: Vec::new(),
            slippage,
        }
    }
}

impl ExecutionSim for BarFillSim {
    fn submit(&mut self, order: OrderSubmittedEvt) {
        self.queue.push(order);
    }

    fn on_bar(&mut self, bar: &Bar, meta: &InstrumentMeta, out: &mut Vec<OrderFilledEvt>) {
        if self.queue.is_empty() {
            return;
        }
        let tick = meta.tick_size.value();
        let mut remaining = Vec::with_capacity(self.queue.len());
        for order in self.queue.drain(..) {
            if order.symbol != meta.symbol {
                remaining.push(order);
                continue;
            }
            // The fill timestamp is the bar's close timestamp, which is also
            // the time the next bar would start. This keeps "no peeking" at
            // intra-bar information honest.
            let fill_ts = bar.ts;
            match order.order_type {
                OrderType::Market => {
                    // Slippage in price units, applied against the order side.
                    let slip = (self.slippage.half_spread_ticks
                        + self.slippage.impact_ticks_per_contract
                            * order.qty.value() as f64)
                        * tick;
                    let mid = bar.open.value();
                    let px = match order.side {
                        Side::Buy => mid + slip,
                        Side::Sell => mid - slip,
                    };
                    let commission =
                        self.slippage.commission_per_contract * order.qty.value() as f64;
                    out.push(OrderFilledEvt {
                        ts: fill_ts,
                        order_id: order.order_id,
                        symbol: order.symbol,
                        side: order.side,
                        fill_qty: order.qty,
                        fill_price: Price::new(px),
                        commission,
                    });
                }
                OrderType::Limit { price } => {
                    let crossed = match order.side {
                        Side::Buy => bar.low.value() <= price.value(),
                        Side::Sell => bar.high.value() >= price.value(),
                    };
                    if crossed {
                        let commission = self.slippage.commission_per_contract
                            * order.qty.value() as f64;
                        out.push(OrderFilledEvt {
                            ts: fill_ts,
                            order_id: order.order_id,
                            symbol: order.symbol,
                            side: order.side,
                            fill_qty: order.qty,
                            fill_price: price,
                            commission,
                        });
                    } else {
                        // Carry forward; in a real broker we'd model TIF.
                        remaining.push(order);
                    }
                }
            }
        }
        self.queue = remaining;
    }

    fn pending(&self) -> usize {
        self.queue.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{InstrumentMeta, Price, Qty, Side, Ts};
    use event_model::{Bar, OrderSubmittedEvt, OrderType};

    fn bar(o: f64, h: f64, l: f64, c: f64) -> Bar {
        Bar {
            ts: Ts::from_nanos(1),
            duration_ns: 1,
            open: Price::new(o),
            high: Price::new(h),
            low: Price::new(l),
            close: Price::new(c),
            volume: 100,
        }
    }

    fn submit(side: Side, qty: i64, ot: OrderType) -> OrderSubmittedEvt {
        OrderSubmittedEvt {
            ts: Ts::from_nanos(0),
            order_id: core_types::OrderId(1),
            strategy: core_types::StrategyId::new("t"),
            symbol: InstrumentMeta::es_like().symbol,
            side,
            qty: Qty::new(qty),
            order_type: ot,
        }
    }

    #[test]
    fn market_buy_fills_with_positive_slippage() {
        let meta = InstrumentMeta::es_like();
        let mut sim = BarFillSim::new(SlippageModel::default());
        sim.submit(submit(Side::Buy, 2, OrderType::Market));
        let mut out = Vec::new();
        sim.on_bar(&bar(4500.0, 4505.0, 4499.0, 4503.0), &meta, &mut out);
        assert_eq!(out.len(), 1);
        let f = &out[0];
        assert!(f.fill_price.value() > 4500.0); // buy slips up
        assert!((f.commission - 8.0).abs() < 1e-9);
    }

    #[test]
    fn limit_buy_fills_only_when_low_crosses() {
        let meta = InstrumentMeta::es_like();
        let mut sim = BarFillSim::new(SlippageModel::default());
        sim.submit(submit(
            Side::Buy,
            1,
            OrderType::Limit {
                price: Price::new(4490.0),
            },
        ));
        let mut out = Vec::new();
        // High-only bar: shouldn't fill.
        sim.on_bar(&bar(4500.0, 4510.0, 4495.0, 4508.0), &meta, &mut out);
        assert!(out.is_empty());
        assert_eq!(sim.pending(), 1);

        // Bar with a low below 4490: fills at limit.
        sim.on_bar(&bar(4500.0, 4505.0, 4488.0, 4495.0), &meta, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].fill_price, Price::new(4490.0));
    }
}
