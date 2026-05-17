//! Probability of Backtest Overfitting (PBO).
//!
//! Implements the Bailey, Borwein, López de Prado, and Zhu (2017) method:
//!
//! 1. Run CPCV across `S` strategy configurations, collecting an OOS Sharpe
//!    for each (strategy, split) pair → an `S × C` performance matrix.
//! 2. For each split, rank the strategies by OOS Sharpe.
//! 3. The strategy selected in-sample (IS) is the one with the highest IS
//!    Sharpe. If its OOS rank is below the median, that split is classified
//!    as "overfit".
//! 4. PBO = fraction of splits where the IS-optimal strategy ranked below
//!    median OOS.
//!
//! A PBO > 0.5 is a strong signal that the strategy selection process is
//! overfitting to in-sample noise.
//!
//! At MVP scope we implement a simplified version that operates on a
//! pre-computed matrix of (strategy_id, split_id) → OOS Sharpe.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use serde::{Deserialize, Serialize};

/// Row in the performance matrix: one strategy's results across all CPCV splits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrategyRow {
    /// Human-readable strategy identifier.
    pub strategy_id: String,
    /// OOS Sharpe for each split, in the same order as the CPCV splits.
    pub oos_sharpes: Vec<f64>,
    /// IS (in-sample) Sharpe for each split.
    pub is_sharpes: Vec<f64>,
}

/// Result of the PBO calculation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PboResult {
    /// Number of strategy configurations evaluated.
    pub num_strategies: usize,
    /// Number of CPCV splits.
    pub num_splits: usize,
    /// Probability of Backtest Overfitting in [0, 1].
    pub pbo: f64,
    /// Per-split details.
    pub split_details: Vec<SplitDetail>,
    /// Index of the strategy selected by best mean IS Sharpe.
    pub is_best_strategy: usize,
    /// Mean OOS Sharpe of the IS-selected strategy.
    pub is_best_oos_mean: f64,
}

/// Per-split breakdown of the PBO analysis.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitDetail {
    /// Split index.
    pub split_id: usize,
    /// Strategy index with the highest IS Sharpe for this split.
    pub is_best: usize,
    /// OOS Sharpe of the IS-selected strategy for this split.
    pub is_best_oos_sharpe: f64,
    /// Rank of the IS-selected strategy in the OOS Sharpe ranking
    /// (0 = best). A rank >= `num_strategies / 2` is counted as overfit.
    pub oos_rank: usize,
    /// True if oos_rank >= num_strategies / 2 (i.e. below median).
    pub overfit: bool,
}

/// Compute PBO from a matrix of strategy results.
///
/// Each `StrategyRow` must have the same number of entries in `oos_sharpes`
/// and `is_sharpes`, equal to the number of CPCV splits.
///
/// Returns `None` if the input is degenerate (no strategies or no splits).
pub fn compute_pbo(strategies: &[StrategyRow]) -> Option<PboResult> {
    if strategies.is_empty() {
        return None;
    }
    let num_strategies = strategies.len();
    let num_splits = strategies[0].oos_sharpes.len();
    if num_splits == 0 {
        return None;
    }
    // Validate dimensions.
    for s in strategies {
        assert_eq!(s.oos_sharpes.len(), num_splits, "ragged OOS matrix");
        assert_eq!(s.is_sharpes.len(), num_splits, "ragged IS matrix");
    }

    let median_rank = num_strategies / 2;
    let mut overfit_count = 0u64;
    let mut split_details = Vec::with_capacity(num_splits);

    for split_id in 0..num_splits {
        // Find the strategy with the best IS Sharpe for this split.
        let is_best = (0..num_strategies)
            .max_by(|&a, &b| {
                strategies[a].is_sharpes[split_id]
                    .partial_cmp(&strategies[b].is_sharpes[split_id])
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap();

        // Rank all strategies by OOS Sharpe (descending).
        let mut oos_ranked: Vec<usize> = (0..num_strategies).collect();
        oos_ranked.sort_by(|&a, &b| {
            strategies[b].oos_sharpes[split_id]
                .partial_cmp(&strategies[a].oos_sharpes[split_id])
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // What rank does the IS-best strategy have in OOS?
        let oos_rank = oos_ranked
            .iter()
            .position(|&s| s == is_best)
            .unwrap();

        let overfit = oos_rank >= median_rank;
        if overfit {
            overfit_count += 1;
        }

        split_details.push(SplitDetail {
            split_id,
            is_best,
            is_best_oos_sharpe: strategies[is_best].oos_sharpes[split_id],
            oos_rank,
            overfit,
        });
    }

    let pbo = overfit_count as f64 / num_splits as f64;

    // Overall IS-best: strategy with the highest mean IS Sharpe across all splits.
    let is_best_strategy = (0..num_strategies)
        .max_by(|&a, &b| {
            let mean_a: f64 =
                strategies[a].is_sharpes.iter().sum::<f64>() / num_splits as f64;
            let mean_b: f64 =
                strategies[b].is_sharpes.iter().sum::<f64>() / num_splits as f64;
            mean_a
                .partial_cmp(&mean_b)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap();
    let is_best_oos_mean: f64 =
        strategies[is_best_strategy].oos_sharpes.iter().sum::<f64>() / num_splits as f64;

    Some(PboResult {
        num_strategies,
        num_splits,
        pbo,
        split_details,
        is_best_strategy,
        is_best_oos_mean,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbo_all_overfit() {
        // Two strategies, 4 splits. Strategy 0 always best IS but worst OOS.
        let strategies = vec![
            StrategyRow {
                strategy_id: "A".into(),
                is_sharpes: vec![3.0, 3.0, 3.0, 3.0],
                oos_sharpes: vec![-1.0, -1.0, -1.0, -1.0],
            },
            StrategyRow {
                strategy_id: "B".into(),
                is_sharpes: vec![1.0, 1.0, 1.0, 1.0],
                oos_sharpes: vec![2.0, 2.0, 2.0, 2.0],
            },
        ];
        let result = compute_pbo(&strategies).unwrap();
        // A always selected IS (higher IS Sharpe), but A always ranks last OOS.
        // With 2 strategies, median_rank = 1, so rank 1 >= 1 => overfit.
        assert!((result.pbo - 1.0).abs() < 1e-10, "expected PBO = 1.0 (full overfit)");
    }

    #[test]
    fn pbo_no_overfit() {
        // Strategy 0 is best both IS and OOS.
        let strategies = vec![
            StrategyRow {
                strategy_id: "A".into(),
                is_sharpes: vec![3.0, 3.0, 3.0, 3.0],
                oos_sharpes: vec![2.5, 2.5, 2.5, 2.5],
            },
            StrategyRow {
                strategy_id: "B".into(),
                is_sharpes: vec![1.0, 1.0, 1.0, 1.0],
                oos_sharpes: vec![0.5, 0.5, 0.5, 0.5],
            },
        ];
        let result = compute_pbo(&strategies).unwrap();
        // A is IS-best and OOS-best (rank 0). median_rank = 1. 0 < 1, not overfit.
        assert!((result.pbo - 0.0).abs() < 1e-10, "expected PBO = 0.0 (no overfit)");
    }

    #[test]
    fn pbo_partial_overfit() {
        // 3 strategies, 4 splits. Mixed outcome.
        let strategies = vec![
            StrategyRow {
                strategy_id: "A".into(),
                is_sharpes: vec![5.0, 5.0, 1.0, 1.0],
                oos_sharpes: vec![-1.0, -1.0, 2.0, 2.0],
            },
            StrategyRow {
                strategy_id: "B".into(),
                is_sharpes: vec![3.0, 3.0, 4.0, 4.0],
                oos_sharpes: vec![1.0, 1.0, 1.0, 1.0],
            },
            StrategyRow {
                strategy_id: "C".into(),
                is_sharpes: vec![1.0, 1.0, 3.0, 3.0],
                oos_sharpes: vec![3.0, 3.0, -2.0, -2.0],
            },
        ];
        let result = compute_pbo(&strategies).unwrap();
        // PBO should be between 0 and 1.
        assert!(result.pbo >= 0.0 && result.pbo <= 1.0);
        assert_eq!(result.num_strategies, 3);
        assert_eq!(result.num_splits, 4);
    }

    #[test]
    fn pbo_empty_returns_none() {
        assert!(compute_pbo(&[]).is_none());
    }
}
