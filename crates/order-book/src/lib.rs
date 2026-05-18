//! Limit Order Book reconstruction, queue position tracking, and market impact simulation.

use databento::{BookLevel, MboMsg};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// High-fidelity reconstructed limit order book from MBO records.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LimitOrderBook {
    /// Bids sorted in descending price order (BTreeMap with negative keys for reverse sort).
    pub bids: BTreeMap<ordered_float::OrderedFloat<f64>, u32>,
    /// Asks sorted in ascending price order.
    pub asks: BTreeMap<ordered_float::OrderedFloat<f64>, u32>,
    /// Tracking of individual order sizes by order_id.
    pub orders: std::collections::HashMap<u64, (f64, u32, char)>, // (price, size, side)
}

impl Default for LimitOrderBook {
    fn default() -> Self {
        Self::new()
    }
}

impl LimitOrderBook {
    pub fn new() -> Self {
        Self {
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            orders: std::collections::HashMap::new(),
        }
    }

    /// Process a Market-by-Order message to update book depth.
    pub fn apply_mbo(&mut self, msg: &MboMsg) {
        let price_key = ordered_float::OrderedFloat(msg.price);
        match msg.action {
            'A' => { // Add order
                self.orders.insert(msg.order_id, (msg.price, msg.size, msg.side));
                if msg.side == 'B' {
                    *self.bids.entry(price_key).or_insert(0) += msg.size;
                } else {
                    *self.asks.entry(price_key).or_insert(0) += msg.size;
                }
            }
            'C' => { // Cancel order
                if let Some((price, size, side)) = self.orders.remove(&msg.order_id) {
                    let key = ordered_float::OrderedFloat(price);
                    if side == 'B' {
                        if let Some(vol) = self.bids.get_mut(&key) {
                            *vol = vol.saturating_sub(size);
                            if *vol == 0 {
                                self.bids.remove(&key);
                            }
                        }
                    } else if side == 'A' {
                        if let Some(vol) = self.asks.get_mut(&key) {
                            *vol = vol.saturating_sub(size);
                            if *vol == 0 {
                                self.asks.remove(&key);
                            }
                        }
                    }
                }
            }
            'M' => { // Modify order size/price
                if let Some((old_price, old_size, side)) = self.orders.get_mut(&msg.order_id) {
                    let old_key = ordered_float::OrderedFloat(*old_price);
                    let new_key = price_key;

                    // Remove old volume
                    if *side == 'B' {
                        if let Some(vol) = self.bids.get_mut(&old_key) {
                            *vol = vol.saturating_sub(*old_size);
                            if *vol == 0 {
                                self.bids.remove(&old_key);
                            }
                        }
                    } else if let Some(vol) = self.asks.get_mut(&old_key) {
                        *vol = vol.saturating_sub(*old_size);
                        if *vol == 0 {
                            self.asks.remove(&old_key);
                        }
                    }

                    // Assign new parameters
                    *old_price = msg.price;
                    *old_size = msg.size;

                    // Add new volume
                    if *side == 'B' {
                        *self.bids.entry(new_key).or_insert(0) += msg.size;
                    } else {
                        *self.asks.entry(new_key).or_insert(0) += msg.size;
                    }
                }
            }
            'F' => { // Fill order (trade execution)
                if let Some((price, size, side)) = self.orders.get_mut(&msg.order_id) {
                    let key = ordered_float::OrderedFloat(*price);
                    let filled_size = msg.size.min(*size);
                    *size = size.saturating_sub(filled_size);

                    if *side == 'B' {
                        if let Some(vol) = self.bids.get_mut(&key) {
                            *vol = vol.saturating_sub(filled_size);
                            if *vol == 0 {
                                self.bids.remove(&key);
                            }
                        }
                    } else if let Some(vol) = self.asks.get_mut(&key) {
                        *vol = vol.saturating_sub(filled_size);
                        if *vol == 0 {
                            self.asks.remove(&key);
                        }
                    }

                    if *size == 0 {
                        self.orders.remove(&msg.order_id);
                    }
                }
            }
            _ => {}
        }
    }

    /// Calculate limit order book imbalance index ($[-1.0, 1.0]$).
    /// Positive implies buy pressure; negative implies sell pressure.
    pub fn imbalance(&self) -> f64 {
        let bid_depth: u32 = self.bids.values().take(5).sum();
        let ask_depth: u32 = self.asks.values().take(5).sum();
        let total = bid_depth + ask_depth;
        if total == 0 {
            0.0
        } else {
            (bid_depth as f64 - ask_depth as f64) / total as f64
        }
    }

    /// Fetch LOB depth snapshots formatted as a 10-level MBP package.
    pub fn get_depth_levels(&self) -> [BookLevel; 10] {
        let mut levels = [BookLevel { bid_px: 0.0, ask_px: 0.0, bid_sz: 0, ask_sz: 0 }; 10];
        let mut bids_iter = self.bids.iter().rev(); // highest price first
        let mut asks_iter = self.asks.iter();       // lowest price first

        for i in 0..10 {
            if let Some((px, sz)) = bids_iter.next() {
                levels[i].bid_px = px.into_inner();
                levels[i].bid_sz = *sz;
            }
            if let Some((px, sz)) = asks_iter.next() {
                levels[i].ask_px = px.into_inner();
                levels[i].ask_sz = *sz;
            }
        }
        levels
    }
}

/// Tracks our simulated order's position inside the limit queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueEstimator {
    pub price: f64,
    pub volume_ahead: u32,
    pub qty: i64,
}

impl QueueEstimator {
    pub fn new(price: f64, volume_ahead: u32, qty: i64) -> Self {
        Self {
            price,
            volume_ahead,
            qty,
        }
    }

    /// Process a trade occurrence at our queue price level.
    pub fn on_trade(&mut self, trade_sz: u32) -> bool {
        if self.volume_ahead >= trade_sz {
            self.volume_ahead -= trade_sz;
            false
        } else {
            let remainder = trade_sz - self.volume_ahead;
            self.volume_ahead = 0;
            // Return true if remainder fills our size
            remainder >= self.qty.unsigned_abs() as u32
        }
    }

    /// Process cancellations occurring ahead of us (simulated as 50% probability).
    pub fn on_cancel(&mut self, cancel_sz: u32) {
        let cancel_ahead = (cancel_sz as f64 * 0.5) as u32;
        self.volume_ahead = self.volume_ahead.saturating_sub(cancel_ahead);
    }
}

/// Almgren-Chriss linear-temporary and quadratic-permanent market impact estimation.
/// Ref: Almgren, R. and Chriss, N. (2000). Optimal execution of portfolio transactions.
pub fn almgren_chriss_impact(
    qty: i64,
    daily_vol: f64,
    bid_ask_spread: f64,
    participation_rate: f64,
) -> f64 {
    if qty == 0 {
        return 0.0;
    }
    // Permanent impact parameter (gamma)
    let permanent_coefficient = 0.5 * bid_ask_spread;
    let permanent_impact = permanent_coefficient * (qty as f64).signum() * (qty.abs() as f64 / daily_vol).sqrt();

    // Temporary impact parameter (eta)
    let temporary_coefficient = 0.1 * bid_ask_spread;
    let temporary_impact = temporary_coefficient * (qty as f64).signum() * (participation_rate / 0.05).powf(0.5);

    permanent_impact + temporary_impact
}
