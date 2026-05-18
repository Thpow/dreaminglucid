//! Stress-testing simulations under extreme macro regimes (Lehman, COVID, Custom Shocks).

use core_types::Price;
use event_model::Bar;
use serde::{Deserialize, Serialize};

/// Extreme macro stress testing scenarios.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum StressScenario {
    Lehman2008,
    Covid2020,
    RateHikes2022,
    FlashCrash,
    CustomShock { vol_mult: f64, liquidity_mult: f64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StressReport {
    pub scenario: StressScenario,
    pub original_trades: usize,
    pub stressed_trades: usize,
    pub original_pnl: f64,
    pub stressed_pnl: f64,
    pub original_max_dd: f64,
    pub stressed_max_dd: f64,
}

/// Modifies price feeds to simulate extreme market events.
pub fn apply_stress_scenario(bars: &[Bar], scenario: StressScenario) -> Vec<Bar> {
    let mut stressed = Vec::with_capacity(bars.len());
    let mut rng = rand::thread_rng();
    use rand::Rng;

    for (i, bar) in bars.iter().enumerate() {
        let mut b = *bar;
        match scenario {
            StressScenario::Lehman2008 => {
                // Lehman 2008: Sharp downward trend with extreme intraday volatility
                let trend = -0.002 * (i as f64);
                let vol_shock = 3.0; // 300% vol spike
                let noise: f64 = rng.gen_range(-10.0..10.0) * vol_shock;
                b.open = Price::new((bar.open.value() * (1.0 + trend)) + noise);
                b.high = Price::new((bar.high.value() * (1.0 + trend)) + noise.abs());
                b.low = Price::new((bar.low.value() * (1.0 + trend)) - noise.abs());
                b.close = Price::new((bar.close.value() * (1.0 + trend)) + noise * 0.5);
                b.volume *= 2; // Volume surge
            }
            StressScenario::Covid2020 => {
                // COVID 2020: Enormous 400% intraday volatility swings
                let vol_shock = 4.0;
                let noise: f64 = rng.gen_range(-25.0..25.0) * vol_shock;
                b.open = Price::new(bar.open.value() + noise);
                b.high = Price::new(bar.high.value() + noise.abs() + 5.0);
                b.low = Price::new(bar.low.value() - noise.abs() - 5.0);
                b.close = Price::new(bar.close.value() + noise * 0.5);
                b.volume *= 3;
            }
            StressScenario::RateHikes2022 => {
                // Rate Hikes 2022: Persistent mean-reverting chop
                let wave = (i as f64 * 0.1).sin() * 8.0;
                b.open = Price::new(bar.open.value() + wave);
                b.high = Price::new(bar.high.value() + wave + 2.0);
                b.low = Price::new(bar.low.value() + wave - 2.0);
                b.close = Price::new(bar.close.value() + wave);
            }
            StressScenario::FlashCrash => {
                // Flash Crash: Sudden 15% price drop over 15 bars, then V-shaped recovery
                let is_crash_zone = i >= 300 && i <= 315;
                let is_recovery_zone = i > 315 && i <= 335;
                if is_crash_zone {
                    let factor = 1.0 - 0.01 * (i - 300) as f64;
                    b.open = Price::new(bar.open.value() * factor);
                    b.high = Price::new(bar.high.value() * factor);
                    b.low = Price::new(bar.low.value() * factor - 10.0); // deep spikes
                    b.close = Price::new(bar.close.value() * factor);
                    b.volume *= 5;
                } else if is_recovery_zone {
                    let factor = 0.85 + 0.0075 * (i - 315) as f64;
                    b.open = Price::new(bar.open.value() * factor);
                    b.high = Price::new(bar.high.value() * factor);
                    b.low = Price::new(bar.low.value() * factor);
                    b.close = Price::new(bar.close.value() * factor);
                }
            }
            StressScenario::CustomShock { vol_mult, liquidity_mult } => {
                let diff = bar.close.value() - bar.open.value();
                let shocked_diff = diff * vol_mult;
                let noise: f64 = rng.gen_range(-2.0..2.0) * vol_mult;
                b.open = Price::new(bar.open.value() + noise);
                b.close = Price::new(b.open.value() + shocked_diff + noise);
                let high_val = b.open.value().max(b.close.value()) + (bar.high.value() - bar.open.value().max(b.close.value())) * vol_mult;
                let low_val = b.open.value().min(b.close.value()) - (bar.open.value().min(b.close.value()) - bar.low.value()) * vol_mult;
                b.high = Price::new(high_val);
                b.low = Price::new(low_val);
                b.volume = (b.volume as f64 * liquidity_mult) as u64;
            }
        }
        stressed.push(b);
    }
    stressed
}
