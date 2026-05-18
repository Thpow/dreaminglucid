//! Signal quality analysis.
//!
//! Evaluates the raw predictive power of entry signals independently of
//! position sizing and exit logic. Provides forward-return calculations
//! and ATR-normalized Maximum Favorable / Adverse Excursion curves.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::Side;
use event_model::Bar;
use serde::{Deserialize, Serialize};

/// Quality metrics for a single entry signal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalMetrics {
    /// Timestamp of the entry signal (nanoseconds).
    pub ts: i64,
    /// Side of the signal (+1 for Long, -1 for Short).
    pub side_sign: i8,
    /// The entry price.
    pub entry_price: f64,
    /// ATR at the time of entry (for normalization).
    pub atr: f64,
    /// Forward returns (in absolute price diff * side) at standard horizons.
    pub fwd_returns: ForwardReturns,
    /// Maximum favorable excursion at standard horizons.
    pub mfe: ForwardExcursions,
    /// Maximum adverse excursion at standard horizons.
    pub mae: ForwardExcursions,
}

/// Forward returns (unrealized PnL per contract) at fixed bar horizons.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ForwardReturns {
    /// Return after 1 bar.
    pub bar_1: Option<f64>,
    /// Return after 5 bars.
    pub bar_5: Option<f64>,
    /// Return after 15 bars.
    pub bar_15: Option<f64>,
    /// Return after 30 bars.
    pub bar_30: Option<f64>,
}

/// Maximum excursions at fixed bar horizons.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ForwardExcursions {
    /// Max excursion within 1 bar.
    pub bar_1: Option<f64>,
    /// Max excursion within 5 bars.
    pub bar_5: Option<f64>,
    /// Max excursion within 15 bars.
    pub bar_15: Option<f64>,
    /// Max excursion within 30 bars.
    pub bar_30: Option<f64>,
}

/// Computes signal quality metrics for a given entry index in a bar series.
///
/// Returns `None` if the entry index is out of bounds or `atr` is <= 0.
pub fn compute_metrics(
    bars: &[Bar],
    entry_idx: usize,
    side: Side,
    atr: f64,
) -> Option<SignalMetrics> {
    if entry_idx >= bars.len() || atr <= 0.0 {
        return None;
    }

    let entry_bar = &bars[entry_idx];
    // Entry price is assumed to be the open of the *next* bar (bar after the signal).
    // If there is no next bar, we can't measure forward returns.
    if entry_idx + 1 >= bars.len() {
        return None;
    }
    
    let fill_idx = entry_idx + 1;
    let entry_price = bars[fill_idx].open.value();
    let side_sign = if side == Side::Buy { 1.0 } else { -1.0 };

    let mut metrics = SignalMetrics {
        ts: entry_bar.ts.nanos(),
        side_sign: side_sign as i8,
        entry_price,
        atr,
        fwd_returns: ForwardReturns::default(),
        mfe: ForwardExcursions::default(),
        mae: ForwardExcursions::default(),
    };

    let horizons = [1, 5, 15, 30];
    
    for &h in &horizons {
        let end_idx = fill_idx + h;
        if end_idx < bars.len() {
            let ret = (bars[end_idx].close.value() - entry_price) * side_sign;
            match h {
                1 => metrics.fwd_returns.bar_1 = Some(ret),
                5 => metrics.fwd_returns.bar_5 = Some(ret),
                15 => metrics.fwd_returns.bar_15 = Some(ret),
                30 => metrics.fwd_returns.bar_30 = Some(ret),
                _ => {}
            }
        }

        // Calculate MFE/MAE
        let mut max_fav = 0.0;
        let mut max_adv = 0.0;
        let limit = (fill_idx + h).min(bars.len() - 1);
        
        if fill_idx <= limit {
            for i in fill_idx..=limit {
                let bar = &bars[i];
                let (fav, adv) = if side == Side::Buy {
                    (bar.high.value() - entry_price, entry_price - bar.low.value())
                } else {
                    (entry_price - bar.low.value(), bar.high.value() - entry_price)
                };
                if fav > max_fav {
                    max_fav = fav;
                }
                if adv > max_adv {
                    max_adv = adv;
                }
            }
            match h {
                1 => {
                    metrics.mfe.bar_1 = Some(max_fav);
                    metrics.mae.bar_1 = Some(max_adv);
                }
                5 => {
                    metrics.mfe.bar_5 = Some(max_fav);
                    metrics.mae.bar_5 = Some(max_adv);
                }
                15 => {
                    metrics.mfe.bar_15 = Some(max_fav);
                    metrics.mae.bar_15 = Some(max_adv);
                }
                30 => {
                    metrics.mfe.bar_30 = Some(max_fav);
                    metrics.mae.bar_30 = Some(max_adv);
                }
                _ => {}
            }
        }
    }

    Some(metrics)
}
