//! Simulated brokerage account models, margin checks, commissions, and PDT rules.

use core_types::{Side, Symbol};
use event_model::OrderFilledEvt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Order states in a live/paper environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderState {
    PendingSubmit,
    Submitted,
    Filled,
    Cancelled,
    Rejected,
}

/// Simulated paper brokerage account tracking margin and buying power.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperAccount {
    pub account_id: String,
    pub balance: f64,
    pub cash: f64,
    pub initial_margin_requirement: f64,
    pub maintenance_margin_requirement: f64,
    pub realized_pnl: f64,
    pub day_trade_dates: Vec<i64>, // Timestamps of day trades to track PDT
    pub positions: HashMap<Symbol, PaperPosition>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PaperPosition {
    pub symbol: Symbol,
    pub qty: i64,
    pub entry_price: f64,
    pub current_price: f64,
}

impl PaperPosition {
    pub fn unrealized_pnl(&self) -> f64 {
        let multiplier = if self.symbol.as_str().contains("ES") { 50.0 } else { 1.0 };
        (self.current_price - self.entry_price) * self.qty as f64 * multiplier
    }
}

impl PaperAccount {
    pub fn new(account_id: String, initial_cash: f64) -> Self {
        Self {
            account_id,
            balance: initial_cash,
            cash: initial_cash,
            initial_margin_requirement: 0.0,
            maintenance_margin_requirement: 0.0,
            realized_pnl: 0.0,
            day_trade_dates: Vec::new(),
            positions: HashMap::new(),
        }
    }

    /// Calculate total equity (cash + unrealized P&L).
    pub fn equity(&self) -> f64 {
        let mut u_pnl = 0.0;
        for pos in self.positions.values() {
            u_pnl += pos.unrealized_pnl();
        }
        self.cash + u_pnl
    }

    /// Check for Pattern Day Trader (PDT) status violations.
    /// PDT is triggered if a trader executes 4 or more day trades within 5 rolling business days.
    pub fn check_pdt_violation(&self, current_ts_ns: i64) -> bool {
        let rolling_5d_ns = 5 * 24 * 60 * 60 * 1_000_000_000i64;
        let limit_ts = current_ts_ns - rolling_5d_ns;
        let recent_trades = self.day_trade_dates.iter().filter(|&&t| t >= limit_ts).count();
        recent_trades >= 4 && self.equity() < 25000.0
    }

    /// Execute commission calculation ($2.01 flat per ES contract, $0.005 per share for stocks).
    pub fn calculate_commission(&self, symbol: &Symbol, qty: i64) -> f64 {
        if symbol.as_str().contains("ES") || symbol.as_str().contains("NQ") {
            2.01 * qty.abs() as f64
        } else {
            (0.005 * qty.abs() as f64).max(1.0)
        }
    }

    /// Update position pricing.
    pub fn mark_to_market(&mut self, symbol: &Symbol, price: f64) {
        if let Some(pos) = self.positions.get_mut(symbol) {
            pos.current_price = price;
        }
    }

    /// Process a filled order event to adjust positions, commissions, and realized cash bounds.
    pub fn process_fill(&mut self, fill: &OrderFilledEvt, ts_ns: i64) {
        let fill_qty = fill.fill_qty.value();
        let fill_price = fill.fill_price.value();
        let signed_qty = if fill.side == Side::Buy { fill_qty } else { -fill_qty };

        let comm = self.calculate_commission(&fill.symbol, fill_qty);
        self.cash -= comm;

        let multiplier = if fill.symbol.as_str().contains("ES") { 50.0 } else { 1.0 };

        if let Some(pos) = self.positions.get(&fill.symbol).cloned() {
            let new_qty = pos.qty + signed_qty;
            if new_qty == 0 {
                // Position closed -> realize P&L
                let realized = (fill_price - pos.entry_price) * signed_qty.abs().min(pos.qty.abs()) as f64 * multiplier;
                self.cash += realized;
                self.realized_pnl += realized;
                self.positions.remove(&fill.symbol);

                // Log day trade timestamp
                self.day_trade_dates.push(ts_ns);
            } else if pos.qty.signum() == signed_qty.signum() {
                // Position added
                let total_cost = (pos.qty as f64 * pos.entry_price) + (signed_qty as f64 * fill_price);
                let avg_price = total_cost / new_qty as f64;
                self.positions.insert(fill.symbol.clone(), PaperPosition {
                    symbol: fill.symbol.clone(),
                    qty: new_qty,
                    entry_price: avg_price,
                    current_price: fill_price,
                });
            } else {
                // Partial close -> realize proportional P&L
                let closed_qty = signed_qty.abs().min(pos.qty.abs());
                let realized = (fill_price - pos.entry_price) * (closed_qty as f64) * pos.qty.signum() as f64 * multiplier;
                self.cash += realized;
                self.realized_pnl += realized;

                self.positions.insert(fill.symbol.clone(), PaperPosition {
                    symbol: fill.symbol.clone(),
                    qty: new_qty,
                    entry_price: pos.entry_price,
                    current_price: fill_price,
                });
            }
        } else {
            // New position opened
            self.positions.insert(fill.symbol.clone(), PaperPosition {
                symbol: fill.symbol.clone(),
                qty: signed_qty,
                entry_price: fill_price,
                current_price: fill_price,
            });
        }

        self.balance = self.equity();
    }
}
