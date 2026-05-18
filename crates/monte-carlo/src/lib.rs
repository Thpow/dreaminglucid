//! Monte Carlo simulation for backtest robustness analysis.
//!
//! This module provides utilities for:
//!
//! 1. **Trade sequence randomization** - Shuffles trade order to assess
//!    whether strategy performance depends on specific trade sequences.
//! 2. **Equity curve bootstrapping** - Resamples equity curve to generate
//!    confidence intervals for performance metrics.
//! 3. **Return distribution analysis** - Computes statistics on simulated
//!    equity curves to assess strategy robustness.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use rand::Rng;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use stats::ClosedTrade;

/// Configuration for Monte Carlo simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloConfig {
    /// Number of simulation runs.
    pub n_simulations: usize,
    /// Random seed for reproducibility.
    pub seed: u64,
    /// Whether to randomize trade sequence.
    pub randomize_trades: bool,
    /// Whether to use bootstrapping (resampling with replacement).
    pub bootstrap: bool,
}

impl Default for MonteCarloConfig {
    fn default() -> Self {
        Self {
            n_simulations: 1000,
            seed: 42,
            randomize_trades: true,
            bootstrap: false,
        }
    }
}

/// Result of a single Monte Carlo simulation run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulationResult {
    /// Final equity.
    pub final_equity: f64,
    /// Total return.
    pub total_return: f64,
    /// Maximum drawdown.
    pub max_drawdown: f64,
    /// Sharpe ratio.
    pub sharpe: f64,
}

/// Aggregate Monte Carlo results.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonteCarloResults {
    /// Configuration used.
    pub config: MonteCarloConfig,
    /// Individual simulation results.
    pub simulations: Vec<SimulationResult>,
    /// Mean final equity.
    pub mean_equity: f64,
    /// Median final equity.
    pub median_equity: f64,
    /// 5th percentile equity (VaR 95%).
    pub equity_p5: f64,
    /// 95th percentile equity.
    pub equity_p95: f64,
    /// Probability of positive return.
    pub prob_positive: f64,
}

impl MonteCarloResults {
    /// Compute Monte Carlo simulation results from closed trades.
    ///
    /// This function simulates different equity curve outcomes by:
    /// - Randomizing the order of trades (if configured)
    /// - Bootstrapping trades (sampling with replacement, if configured)
    /// - Computing performance metrics for each simulation
    pub fn simulate(
        trades: &[ClosedTrade],
        starting_equity: f64,
        config: MonteCarloConfig,
    ) -> Self {
        let mut rng = ChaCha8Rng::seed_from_u64(config.seed);
        let mut simulations = Vec::with_capacity(config.n_simulations);

        for _ in 0..config.n_simulations {
            let sim_trades = if config.bootstrap {
                // Resample trades with replacement
                let n = trades.len();
                (0..n)
                    .map(|_| {
                        let idx = rng.gen_range(0..n);
                        trades[idx].clone()
                    })
                    .collect()
            } else if config.randomize_trades {
                // Shuffle trades
                let mut shuffled = trades.to_vec();
                for i in (1..shuffled.len()).rev() {
                    let j = rng.gen_range(0..=i);
                    shuffled.swap(i, j);
                }
                shuffled
            } else {
                trades.to_vec()
            };

            let result = simulate_single_run(&sim_trades, starting_equity);
            simulations.push(result);
        }

        // Compute statistics
        let final_equities: Vec<f64> = simulations.iter().map(|s| s.final_equity).collect();
        let mean = final_equities.iter().sum::<f64>() / final_equities.len() as f64;
        
        let mut sorted = final_equities.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = if sorted.is_empty() {
            0.0
        } else if sorted.len() % 2 == 0 {
            (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
        } else {
            sorted[sorted.len() / 2]
        };
        
        let p5_idx = (sorted.len() as f64 * 0.05) as usize;
        let p95_idx = (sorted.len() as f64 * 0.95) as usize;
        let p5 = sorted.get(p5_idx).copied().unwrap_or(0.0);
        let p95 = sorted.get(p95_idx).copied().unwrap_or(0.0);

        let prob_positive = simulations
            .iter()
            .filter(|s| s.total_return > 0.0)
            .count() as f64
            / simulations.len() as f64;

        Self {
            config,
            simulations,
            mean_equity: mean,
            median_equity: median,
            equity_p5: p5,
            equity_p95: p95,
            prob_positive,
        }
    }

    /// Get the worst-case scenario (lowest final equity).
    pub fn worst_case(&self) -> Option<&SimulationResult> {
        self.simulations
            .iter()
            .min_by(|a, b| a.final_equity.partial_cmp(&b.final_equity).unwrap())
    }

    /// Get the best-case scenario (highest final equity).
    pub fn best_case(&self) -> Option<&SimulationResult> {
        self.simulations
            .iter()
            .max_by(|a, b| a.final_equity.partial_cmp(&b.final_equity).unwrap())
    }

    /// Compute the probability of achieving at least a target return.
    pub fn prob_target_return(&self, target_return: f64) -> f64 {
        self.simulations
            .iter()
            .filter(|s| s.total_return >= target_return)
            .count() as f64
            / self.simulations.len() as f64
    }
}

/// Simulate a single run with the given trades.
fn simulate_single_run(trades: &[ClosedTrade], starting_equity: f64) -> SimulationResult {
    let mut equity = starting_equity;
    let mut peak_equity = starting_equity;
    let mut max_drawdown = 0.0;
    let mut returns = Vec::with_capacity(trades.len());

    for trade in trades {
        equity += trade.pnl;
        returns.push(trade.pnl / starting_equity);

        if equity > peak_equity {
            peak_equity = equity;
        }
        let drawdown = peak_equity - equity;
        if drawdown > max_drawdown {
            max_drawdown = drawdown;
        }
    }

    let total_return = (equity - starting_equity) / starting_equity;

    // Compute Sharpe ratio (simplified, assumes daily returns)
    let sharpe = if returns.is_empty() {
        0.0
    } else {
        let mean_return = returns.iter().sum::<f64>() / returns.len() as f64;
        let variance = returns
            .iter()
            .map(|&r| (r - mean_return).powi(2))
            .sum::<f64>()
            / returns.len() as f64;
        let std_dev = variance.sqrt();
        if std_dev > 0.0 {
            mean_return / std_dev * (365.0_f64).sqrt() // Annualized
        } else {
            0.0
        }
    };

    SimulationResult {
        final_equity: equity,
        total_return,
        max_drawdown,
        sharpe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_trade(pnl: f64) -> ClosedTrade {
        ClosedTrade {
            entry_ts_ns: 1000,
            exit_ts_ns: 2000,
            symbol: "TEST".to_string(),
            side_sign: 1,
            qty: 1,
            entry_price: 100.0,
            exit_price: 100.0,
            pnl,
            mfe: 10.0,
            mae: -5.0,
            bars_held: 10,
        }
    }

    #[test]
    fn monte_carlo_basic_simulation() {
        let trades = vec![
            create_test_trade(100.0),
            create_test_trade(-50.0),
            create_test_trade(75.0),
            create_test_trade(-25.0),
        ];

        let config = MonteCarloConfig {
            n_simulations: 100,
            seed: 42,
            randomize_trades: true,
            bootstrap: false,
        };

        let results = MonteCarloResults::simulate(&trades, 10_000.0, config);

        assert_eq!(results.simulations.len(), 100);
        assert!(results.mean_equity > 0.0);
        assert!(results.prob_positive >= 0.0 && results.prob_positive <= 1.0);
    }

    #[test]
    fn monte_carlo_bootstrap() {
        let trades = vec![
            create_test_trade(100.0),
            create_test_trade(-50.0),
            create_test_trade(75.0),
        ];

        let config = MonteCarloConfig {
            n_simulations: 50,
            seed: 42,
            randomize_trades: false,
            bootstrap: true,
        };

        let results = MonteCarloResults::simulate(&trades, 10_000.0, config);

        assert_eq!(results.simulations.len(), 50);
        assert!(results.best_case().is_some());
        assert!(results.worst_case().is_some());
    }

    #[test]
    fn monte_carlo_prob_target_return() {
        let trades = vec![
            create_test_trade(100.0),
            create_test_trade(100.0),
            create_test_trade(100.0),
        ];

        let config = MonteCarloConfig::default();
        let results = MonteCarloResults::simulate(&trades, 10_000.0, config);

        // All trades are profitable, so probability of positive return should be 1.0
        assert!((results.prob_positive - 1.0).abs() < 1e-9);

        // Probability of achieving at least 2% return should be high
        let prob = results.prob_target_return(0.02);
        assert!(prob > 0.9);
    }
}
