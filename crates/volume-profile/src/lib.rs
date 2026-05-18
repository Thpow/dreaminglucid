//! Volume profile construction and analysis.
//!
//! Builds a discrete distribution of traded volume across price levels by
//! distributing each bar's volume across its high–low range (uniform bar-
//! based approximation). For tick data, prefer constructing the profile
//! directly from individual trades — the same primitives apply.
//!
//! Supports:
//!
//! - **Point of Control (POC)** — price level with the highest traded volume.
//! - **Value Area (VA)** — contiguous range around the POC containing
//!   `value_area_pct` (default 70%) of total volume.
//! - **Naked POC detection** — POCs from prior sessions that have not been
//!   re-traded since.
//! - **Volume gaps** — adjacent levels with zero volume (low-liquidity zones).
//! - **VWAP** — volume-weighted average price computed from the profile.
//! - **Session segmentation** — split bars into RTH (regular trading hours)
//!   and ETH (extended hours) profiles using a [`SessionWindow`].

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{Price, SessionWindow};
use event_model::Bar;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One bin of the volume profile (price level + volume).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct VolumeBin {
    /// Price (lower edge of the bin, in absolute units).
    pub price: f64,
    /// Volume traded at this level.
    pub volume: u64,
}

/// A volume profile built from a stream of bars (or trades).
///
/// Internally stores volume per integer level `level = round(price / tick)`.
/// Use [`VolumeProfile::bins`] for an ordered output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeProfile {
    tick_size: f64,
    levels: BTreeMap<i64, u64>,
    total_volume: u64,
    /// Highest traded price seen so far (in absolute units).
    pub max_price: f64,
    /// Lowest traded price seen so far (in absolute units).
    pub min_price: f64,
    /// Total notional volume sum (sum of `price * volume`) for VWAP.
    notional: f64,
}

/// Output of POC + Value Area computation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ValueAreaInfo {
    /// Point of Control price.
    pub poc: f64,
    /// Volume at the POC.
    pub poc_volume: u64,
    /// Value Area lower bound.
    pub val: f64,
    /// Value Area upper bound.
    pub vah: f64,
    /// Total volume captured in the value area.
    pub va_volume: u64,
}

impl VolumeProfile {
    /// Construct an empty profile with a given tick size (e.g. `0.25` for ES).
    pub fn new(tick_size: f64) -> Self {
        assert!(tick_size > 0.0, "tick_size must be positive");
        Self {
            tick_size,
            levels: BTreeMap::new(),
            total_volume: 0,
            max_price: f64::NEG_INFINITY,
            min_price: f64::INFINITY,
            notional: 0.0,
        }
    }

    fn price_to_level(&self, price: f64) -> i64 {
        (price / self.tick_size).round() as i64
    }

    fn level_to_price(&self, level: i64) -> f64 {
        level as f64 * self.tick_size
    }

    /// Record `volume` at `price` directly (used for trade-by-trade input).
    pub fn add_trade(&mut self, price: Price, volume: u64) {
        let p = price.value();
        if volume == 0 {
            return;
        }
        let level = self.price_to_level(p);
        *self.levels.entry(level).or_insert(0) += volume;
        self.total_volume += volume;
        self.notional += p * volume as f64;
        if p > self.max_price {
            self.max_price = p;
        }
        if p < self.min_price {
            self.min_price = p;
        }
    }

    /// Add an OHLCV bar by spreading its volume uniformly across the
    /// price levels covered by `[low, high]` (the standard "TPO/VBP-lite"
    /// approximation when tick data is unavailable).
    pub fn add_bar(&mut self, bar: &Bar) {
        let high = bar.high.value();
        let low = bar.low.value();
        let total_vol = bar.volume;
        if total_vol == 0 || high < low {
            return;
        }
        let high_level = self.price_to_level(high);
        let low_level = self.price_to_level(low);
        let n_levels = (high_level - low_level + 1).max(1) as u64;

        // Distribute as evenly as possible; place any remainder at the close.
        let base = total_vol / n_levels;
        let remainder = total_vol % n_levels;

        if base == 0 && remainder == 0 {
            return;
        }
        for level in low_level..=high_level {
            if base > 0 {
                *self.levels.entry(level).or_insert(0) += base;
                let p = self.level_to_price(level);
                self.notional += p * base as f64;
            }
        }
        if remainder > 0 {
            // Drop the leftover at the close (most-traded part of the bar).
            let close_level = self.price_to_level(bar.close.value());
            *self.levels.entry(close_level).or_insert(0) += remainder;
            let p = self.level_to_price(close_level);
            self.notional += p * remainder as f64;
        }
        self.total_volume += total_vol;
        if high > self.max_price {
            self.max_price = high;
        }
        if low < self.min_price {
            self.min_price = low;
        }
    }

    /// Total volume across all levels.
    pub fn total_volume(&self) -> u64 {
        self.total_volume
    }

    /// Number of price levels with non-zero volume.
    pub fn num_levels(&self) -> usize {
        self.levels.len()
    }

    /// Tick size used by this profile.
    pub fn tick_size(&self) -> f64 {
        self.tick_size
    }

    /// Volume-weighted average price across the entire profile.
    pub fn vwap(&self) -> Option<f64> {
        if self.total_volume == 0 {
            return None;
        }
        Some(self.notional / self.total_volume as f64)
    }

    /// Volume at the given price (rounded to the nearest tick).
    pub fn volume_at(&self, price: f64) -> u64 {
        let level = self.price_to_level(price);
        *self.levels.get(&level).unwrap_or(&0)
    }

    /// Iterate bins in ascending price order.
    pub fn bins(&self) -> Vec<VolumeBin> {
        self.levels
            .iter()
            .map(|(&level, &volume)| VolumeBin {
                price: self.level_to_price(level),
                volume,
            })
            .collect()
    }

    /// Point of Control (price level with the highest volume).
    pub fn point_of_control(&self) -> Option<(f64, u64)> {
        self.levels
            .iter()
            .max_by_key(|(_, &v)| v)
            .map(|(&level, &v)| (self.level_to_price(level), v))
    }

    /// Compute the [`ValueAreaInfo`] containing `value_area_pct` (e.g. 0.70)
    /// of total volume centered on the POC.
    ///
    /// Algorithm: standard "expand around POC" — at each step include the
    /// adjacent level (above or below the current VA) with the higher
    /// volume, until the cumulative VA volume reaches the target.
    pub fn value_area(&self, value_area_pct: f64) -> Option<ValueAreaInfo> {
        if self.total_volume == 0 || self.levels.is_empty() {
            return None;
        }
        let target = (self.total_volume as f64 * value_area_pct.clamp(0.0, 1.0)) as u64;

        // Materialise an ordered (level, volume) vector.
        let levels: Vec<(i64, u64)> =
            self.levels.iter().map(|(&l, &v)| (l, v)).collect();

        // Index of the POC.
        let poc_idx = levels
            .iter()
            .enumerate()
            .max_by_key(|(_, (_, v))| *v)
            .map(|(i, _)| i)
            .unwrap();

        let mut lo = poc_idx;
        let mut hi = poc_idx;
        let mut va_vol = levels[poc_idx].1;
        while va_vol < target {
            let above = if hi + 1 < levels.len() {
                Some(levels[hi + 1].1)
            } else {
                None
            };
            let below = if lo > 0 { Some(levels[lo - 1].1) } else { None };
            match (above, below) {
                (None, None) => break,
                (Some(_), None) => {
                    hi += 1;
                    va_vol += levels[hi].1;
                }
                (None, Some(_)) => {
                    lo -= 1;
                    va_vol += levels[lo].1;
                }
                (Some(a), Some(b)) => {
                    if a >= b {
                        hi += 1;
                        va_vol += levels[hi].1;
                    } else {
                        lo -= 1;
                        va_vol += levels[lo].1;
                    }
                }
            }
        }

        Some(ValueAreaInfo {
            poc: self.level_to_price(levels[poc_idx].0),
            poc_volume: levels[poc_idx].1,
            val: self.level_to_price(levels[lo].0),
            vah: self.level_to_price(levels[hi].0),
            va_volume: va_vol,
        })
    }

    /// Detect "volume gaps": price levels (between min and max) with zero
    /// traded volume. Returned as ordered `(price_lo, price_hi)` ranges.
    pub fn volume_gaps(&self) -> Vec<(f64, f64)> {
        if self.levels.is_empty() {
            return Vec::new();
        }
        let mut gaps = Vec::new();
        let levels: Vec<i64> = self.levels.keys().copied().collect();
        for w in levels.windows(2) {
            if w[1] - w[0] > 1 {
                gaps.push((self.level_to_price(w[0] + 1), self.level_to_price(w[1] - 1)));
            }
        }
        gaps
    }
}

/// Detect *naked POCs*: POC prices from prior profiles that have not been
/// touched (re-traded) by `current`. Returns the still-untouched POC prices.
pub fn naked_pocs(prior_pocs: &[f64], current: &VolumeProfile) -> Vec<f64> {
    prior_pocs
        .iter()
        .copied()
        .filter(|&p| current.volume_at(p) == 0)
        .collect()
}

/// Build separate RTH and ETH volume profiles from a stream of bars.
///
/// `session` defines the regular-trading-hours window. Bars whose timestamp
/// falls inside the window contribute to the RTH profile; all others go to
/// ETH.
pub fn segmented_profiles<'a, I>(
    bars: I,
    tick_size: f64,
    session: &SessionWindow,
) -> (VolumeProfile, VolumeProfile)
where
    I: IntoIterator<Item = &'a Bar>,
{
    let mut rth = VolumeProfile::new(tick_size);
    let mut eth = VolumeProfile::new(tick_size);
    for bar in bars {
        if session.contains(bar.ts) {
            rth.add_bar(bar);
        } else {
            eth.add_bar(bar);
        }
    }
    (rth, eth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{Price, Ts};
    use event_model::Bar;

    fn bar(open: f64, high: f64, low: f64, close: f64, vol: u64) -> Bar {
        Bar {
            ts: Ts::from_nanos(0),
            duration_ns: 60_000_000_000,
            open: Price::new(open),
            high: Price::new(high),
            low: Price::new(low),
            close: Price::new(close),
            volume: vol,
        }
    }

    #[test]
    fn poc_is_max_volume_level() {
        let mut vp = VolumeProfile::new(0.25);
        vp.add_trade(Price::new(100.0), 10);
        vp.add_trade(Price::new(100.25), 50);
        vp.add_trade(Price::new(100.5), 20);
        let (poc, vol) = vp.point_of_control().unwrap();
        assert!((poc - 100.25).abs() < 1e-9);
        assert_eq!(vol, 50);
    }

    #[test]
    fn value_area_contains_target_volume() {
        let mut vp = VolumeProfile::new(0.25);
        // 5 levels with volumes 10, 20, 50, 20, 10 → total 110, 70% ≈ 77.
        let prices = [100.0, 100.25, 100.5, 100.75, 101.0];
        let vols = [10u64, 20, 50, 20, 10];
        for (p, v) in prices.iter().zip(vols.iter()) {
            vp.add_trade(Price::new(*p), *v);
        }
        let va = vp.value_area(0.70).unwrap();
        assert!((va.poc - 100.5).abs() < 1e-9);
        assert!(va.va_volume >= (110.0 * 0.70) as u64);
        assert!(va.val <= va.poc && va.poc <= va.vah);
    }

    #[test]
    fn add_bar_distributes_volume_across_range() {
        let mut vp = VolumeProfile::new(0.25);
        vp.add_bar(&bar(100.0, 100.5, 100.0, 100.25, 200));
        // 3 levels: 100.00, 100.25, 100.50
        assert_eq!(vp.num_levels(), 3);
        assert_eq!(vp.total_volume(), 200);
    }

    #[test]
    fn vwap_matches_simple_case() {
        let mut vp = VolumeProfile::new(0.25);
        vp.add_trade(Price::new(100.0), 100);
        vp.add_trade(Price::new(101.0), 100);
        let v = vp.vwap().unwrap();
        assert!((v - 100.5).abs() < 1e-9);
    }

    #[test]
    fn volume_gaps_detected() {
        let mut vp = VolumeProfile::new(0.25);
        vp.add_trade(Price::new(100.0), 10);
        // skip 100.25, 100.50
        vp.add_trade(Price::new(100.75), 10);
        let gaps = vp.volume_gaps();
        assert_eq!(gaps.len(), 1);
        assert!((gaps[0].0 - 100.25).abs() < 1e-9);
        assert!((gaps[0].1 - 100.5).abs() < 1e-9);
    }

    #[test]
    fn naked_pocs_filtered() {
        let mut vp = VolumeProfile::new(0.25);
        vp.add_trade(Price::new(100.0), 10);
        let naked = naked_pocs(&[99.0, 100.0, 101.0], &vp);
        // 100.0 was traded, the other two were not.
        assert_eq!(naked.len(), 2);
        assert!(naked.contains(&99.0));
        assert!(naked.contains(&101.0));
    }
}
