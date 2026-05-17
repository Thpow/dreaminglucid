//! Risk engine.
//!
//! Owns:
//!
//! 1. Per-symbol position state (net qty, avg price, realized PnL).
//! 2. Account-level equity, peak equity, and drawdown tracking.
//! 3. Mark-to-market revaluation against the latest reference price.
//!
//! The risk engine is *passive* — it accepts fills and price updates and
//! returns updated state. The decision to *reject* an order intent based on
//! risk constraints lives in `prop-rules`, which queries this crate's
//! `RiskState` snapshots.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{InstrumentMeta, Price, Qty, Side, Symbol, Ts};
use event_model::{DrawdownStateEvt, OrderFilledEvt, PnLUpdateEvt, PositionUpdateEvt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Per-symbol position state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PositionState {
    /// Symbol the position is in.
    pub symbol: Symbol,
    /// Static instrument metadata.
    pub meta: InstrumentMeta,
    /// Net signed quantity.
    pub net_qty: Qty,
    /// Volume-weighted average entry price for the *open* lot only.
    pub avg_price: Price,
    /// Realized PnL accumulated for this symbol.
    pub realized_pnl: f64,
    /// Last seen reference price (mid / last trade), used for MTM.
    pub last_price: Price,
}

impl PositionState {
    /// Construct a flat position.
    pub fn flat(meta: InstrumentMeta) -> Self {
        Self {
            symbol: meta.symbol.clone(),
            meta,
            net_qty: Qty::ZERO,
            avg_price: Price::new(0.0),
            realized_pnl: 0.0,
            last_price: Price::new(0.0),
        }
    }

    /// Mark-to-market unrealized PnL.
    pub fn unrealized(&self) -> f64 {
        if self.net_qty == Qty::ZERO {
            0.0
        } else {
            self.meta.pnl(self.avg_price, self.last_price, self.net_qty)
        }
    }

    /// Apply a fill, updating average price, realized PnL, and net qty.
    pub fn apply_fill(&mut self, side: Side, qty: Qty, fill_price: Price, commission: f64) {
        // Realized commission is always a cost.
        self.realized_pnl -= commission;

        let signed_fill = qty.value() as i64 * side.sign();
        let prev_qty = self.net_qty.value();
        let new_qty = prev_qty + signed_fill;

        // Cases:
        //   1. Adding to / opening a position in the same direction.
        //   2. Reducing or fully closing the existing position.
        //   3. Reducing past zero -> opens an opposing position.
        if prev_qty == 0 || prev_qty.signum() == signed_fill.signum() {
            // Open / add: weighted-average new entry.
            let prev_notional = self.avg_price.value() * prev_qty.abs() as f64;
            let add_notional = fill_price.value() * signed_fill.abs() as f64;
            let new_abs = (prev_qty + signed_fill).abs() as f64;
            self.avg_price = if new_abs > 0.0 {
                Price::new((prev_notional + add_notional) / new_abs)
            } else {
                Price::new(0.0)
            };
        } else {
            // Reduction. Realize PnL on the closed quantity.
            //
            // Sign convention: meta.pnl(entry, exit, qty) = (exit - entry) * qty * mult.
            // To realize PnL for the *closed* lot we pass the position's
            // signed qty (so closing a long with exit > entry => +PnL, and
            // covering a short with exit < entry => +PnL).
            let close_qty = signed_fill.abs().min(prev_qty.abs()) as i64;
            let close_signed = prev_qty.signum() * close_qty;
            let pnl = self
                .meta
                .pnl(self.avg_price, fill_price, Qty::new(close_signed));
            self.realized_pnl += pnl;

            if signed_fill.abs() > prev_qty.abs() {
                // Flipped through zero: residual opens new position.
                self.avg_price = fill_price;
            } else if new_qty == 0 {
                self.avg_price = Price::new(0.0);
            }
            // If still same sign and reduced, avg_price unchanged.
        }

        self.net_qty = Qty::new(new_qty);
        self.last_price = fill_price;
    }

    /// Update the last reference price (used for MTM only, not for fills).
    pub fn mark(&mut self, price: Price) {
        self.last_price = price;
    }
}

/// Snapshot of account-level state, useful for risk decisions and reporting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiskSnapshot {
    /// Snapshot timestamp.
    pub ts: Ts,
    /// Sum of realized PnL across all symbols.
    pub realized: f64,
    /// Sum of unrealized PnL across all symbols (MTM at last reference price).
    pub unrealized: f64,
    /// Total account equity (starting cash + realized + unrealized).
    pub equity: f64,
    /// All-time peak equity.
    pub peak_equity: f64,
    /// Current drawdown (peak - equity, non-negative).
    pub drawdown: f64,
}

/// Risk engine.
pub struct RiskEngine {
    starting_cash: f64,
    positions: HashMap<Symbol, PositionState>,
    realized: f64,
    peak_equity: f64,
    last_equity: f64,
    last_ts: Ts,
}

impl RiskEngine {
    /// Construct a new risk engine.
    pub fn new(starting_cash: f64) -> Self {
        Self {
            starting_cash,
            positions: HashMap::new(),
            realized: 0.0,
            peak_equity: starting_cash,
            last_equity: starting_cash,
            last_ts: Ts::MIN,
        }
    }

    /// Register an instrument so positions can be tracked. Idempotent.
    pub fn register(&mut self, meta: InstrumentMeta) {
        self.positions
            .entry(meta.symbol.clone())
            .or_insert_with(|| PositionState::flat(meta));
    }

    /// Borrow the position state for a symbol, if registered.
    pub fn position(&self, symbol: &Symbol) -> Option<&PositionState> {
        self.positions.get(symbol)
    }

    /// All registered symbols, sorted for deterministic iteration order.
    pub fn symbols(&self) -> Vec<Symbol> {
        let mut v: Vec<Symbol> = self.positions.keys().cloned().collect();
        v.sort();
        v
    }

    /// Iterate over (symbol, position) pairs in deterministic order.
    pub fn iter_positions(&self) -> Vec<(&Symbol, &PositionState)> {
        let mut v: Vec<(&Symbol, &PositionState)> = self.positions.iter().collect();
        v.sort_by_key(|(sym, _)| sym.as_str());
        v
    }

    /// Apply a fill and return the resulting position-update payload.
    pub fn apply_fill(&mut self, fill: &OrderFilledEvt) -> Option<PositionUpdateEvt> {
        let pos = self.positions.get_mut(&fill.symbol)?;
        pos.apply_fill(fill.side, fill.fill_qty, fill.fill_price, fill.commission);
        // Extract fields before releasing the mutable borrow.
        let net_qty = pos.net_qty;
        let avg_price = pos.avg_price;
        let realized_pnl = pos.realized_pnl;
        // pos borrow ends here — now safe to iterate self.positions.
        self.realized = self.positions.values().map(|p| p.realized_pnl).sum();
        self.last_ts = fill.ts;
        Some(PositionUpdateEvt {
            ts: fill.ts,
            symbol: fill.symbol.clone(),
            net_qty,
            avg_price,
            realized_pnl,
        })
    }

    /// Update mark-to-market reference price for `symbol` and re-evaluate
    /// equity / peak / drawdown. Returns the updated PnL and drawdown events.
    pub fn mark(&mut self, ts: Ts, symbol: &Symbol, price: Price) -> (PnLUpdateEvt, DrawdownStateEvt) {
        if let Some(pos) = self.positions.get_mut(symbol) {
            pos.mark(price);
        }
        self.last_ts = ts;
        self.recompute(ts)
    }

    /// Recompute equity / drawdown without applying a new mark.
    pub fn recompute(&mut self, ts: Ts) -> (PnLUpdateEvt, DrawdownStateEvt) {
        let unrealized: f64 = self.positions.values().map(|p| p.unrealized()).sum();
        let equity = self.starting_cash + self.realized + unrealized;
        if equity > self.peak_equity {
            self.peak_equity = equity;
        }
        let drawdown = (self.peak_equity - equity).max(0.0);
        self.last_equity = equity;
        (
            PnLUpdateEvt {
                ts,
                realized: self.realized,
                unrealized,
                equity,
            },
            DrawdownStateEvt {
                ts,
                equity,
                peak_equity: self.peak_equity,
                drawdown,
                trailing_threshold: 0.0, // populated by prop-rules engine
            },
        )
    }

    /// Snapshot for risk-decision queries.
    pub fn snapshot(&self) -> RiskSnapshot {
        let unrealized: f64 = self.positions.values().map(|p| p.unrealized()).sum();
        let equity = self.starting_cash + self.realized + unrealized;
        RiskSnapshot {
            ts: self.last_ts,
            realized: self.realized,
            unrealized,
            equity,
            peak_equity: self.peak_equity,
            drawdown: (self.peak_equity - equity).max(0.0),
        }
    }

    /// Total absolute exposure in contracts across all symbols.
    pub fn total_abs_contracts(&self) -> i64 {
        self.positions
            .values()
            .map(|p| p.net_qty.abs().value())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{InstrumentMeta, Price, Qty, Side, Ts};
    use event_model::OrderFilledEvt;

    fn fill(side: Side, qty: i64, px: f64) -> OrderFilledEvt {
        OrderFilledEvt {
            ts: Ts::from_nanos(0),
            order_id: core_types::OrderId(1),
            symbol: InstrumentMeta::es_like().symbol,
            side,
            fill_qty: Qty::new(qty),
            fill_price: Price::new(px),
            commission: 0.0,
        }
    }

    #[test]
    fn round_trip_long_realizes_correct_pnl() {
        let meta = InstrumentMeta::es_like();
        let mut r = RiskEngine::new(50_000.0);
        r.register(meta.clone());

        r.apply_fill(&fill(Side::Buy, 2, 4500.0));
        r.apply_fill(&fill(Side::Sell, 2, 4510.0));

        let snap = r.snapshot();
        // 10 points * 2 contracts * 50 multiplier = 1000.
        assert!((snap.realized - 1000.0).abs() < 1e-6);
        assert!(snap.unrealized.abs() < 1e-6);
        assert!((snap.equity - 51_000.0).abs() < 1e-6);
    }

    #[test]
    fn flip_through_zero_opens_short() {
        let meta = InstrumentMeta::es_like();
        let mut r = RiskEngine::new(100_000.0);
        r.register(meta.clone());

        r.apply_fill(&fill(Side::Buy, 1, 4500.0));
        r.apply_fill(&fill(Side::Sell, 3, 4510.0));

        let pos = r.position(&meta.symbol).unwrap();
        assert_eq!(pos.net_qty, Qty::new(-2));
        // Avg price of remaining short = fill price of the flip.
        assert!((pos.avg_price.value() - 4510.0).abs() < 1e-9);
    }

    #[test]
    fn mark_updates_unrealized_and_drawdown() {
        let meta = InstrumentMeta::es_like();
        let mut r = RiskEngine::new(50_000.0);
        r.register(meta.clone());
        r.apply_fill(&fill(Side::Buy, 1, 4500.0));

        let (pnl, dd) = r.mark(Ts::from_nanos(1), &meta.symbol, Price::new(4490.0));
        // 10 points down * 50 = -500 unrealized.
        assert!((pnl.unrealized + 500.0).abs() < 1e-6);
        assert!((dd.drawdown - 500.0).abs() < 1e-6);
    }
}
