//! Walk-forward validation with purged k-fold cross-validation.
//!
//! Implements:
//!
//! 1. **Purged K-Fold** — splits a bar series into `N` contiguous groups with a
//!    configurable *embargo* (purge gap) between train and test to prevent
//!    information leakage from overlapping labels / look-ahead in feature
//!    windows.
//!
//! 2. **Combinatorial Purged Cross-Validation (CPCV)** — evaluates all
//!    `C(N, k)` test-fold combinations and collects the out-of-sample (OOS)
//!    Sharpe ratio for each. The resulting Sharpe *distribution* feeds into
//!    the PBO (Probability of Backtest Overfitting) test.
//!
//! Reference: López de Prado, *Advances in Financial Machine Learning* (2018),
//! Chapters 7 and 12.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use event_model::Bar;
use serde::{Deserialize, Serialize};

/// A single fold: indices [start, end) into the bar array.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fold {
    /// Inclusive start index.
    pub start: usize,
    /// Exclusive end index.
    pub end: usize,
}

impl Fold {
    /// Number of bars in this fold.
    pub fn len(&self) -> usize {
        self.end - self.start
    }

    /// True if the fold is empty.
    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

/// A train/test split with embargo metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Split {
    /// Train bar indices (sorted).
    pub train: Vec<usize>,
    /// Test bar indices (sorted).
    pub test: Vec<usize>,
    /// Number of bars removed as embargo (purge gap).
    pub embargo_count: usize,
}

/// Configuration for purged k-fold splitting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurgedKFoldConfig {
    /// Number of contiguous folds (groups).
    pub n_folds: usize,
    /// Number of folds to use as test in each split.
    pub test_folds: usize,
    /// Embargo: number of bars to drop at the boundary between train and
    /// test folds to prevent look-ahead leakage (e.g. from overlapping
    /// feature windows or label horizons).
    pub embargo_bars: usize,
}

impl Default for PurgedKFoldConfig {
    fn default() -> Self {
        Self {
            n_folds: 5,
            test_folds: 1,
            embargo_bars: 10,
        }
    }
}

/// Partition `n_bars` into `n_folds` contiguous groups (as evenly sized as
/// possible). Returns a vector of `Fold` ranges.
pub fn make_folds(n_bars: usize, n_folds: usize) -> Vec<Fold> {
    assert!(n_folds > 0, "n_folds must be > 0");
    let base = n_bars / n_folds;
    let remainder = n_bars % n_folds;
    let mut folds = Vec::with_capacity(n_folds);
    let mut start = 0;
    for i in 0..n_folds {
        let extra = if i < remainder { 1 } else { 0 };
        let end = start + base + extra;
        folds.push(Fold { start, end });
        start = end;
    }
    folds
}

/// Generate all `C(n_folds, test_folds)` combinations of test-fold indices.
fn combinations(n: usize, k: usize) -> Vec<Vec<usize>> {
    let mut result = Vec::new();
    let mut combo = Vec::with_capacity(k);
    fn gen(start: usize, n: usize, k: usize, combo: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if combo.len() == k {
            out.push(combo.clone());
            return;
        }
        let remaining = k - combo.len();
        for i in start..=(n - remaining) {
            combo.push(i);
            gen(i + 1, n, k, combo, out);
            combo.pop();
        }
    }
    gen(0, n, k, &mut combo, &mut result);
    result
}

/// Generate all purged train/test splits for the given configuration.
///
/// For each combination of `test_folds` folds chosen as test:
/// - Test indices = bars in the selected folds.
/// - Train indices = all other bars, *minus* `embargo_bars` on each side of
///   every test fold boundary (the purge gap).
pub fn generate_splits(n_bars: usize, cfg: &PurgedKFoldConfig) -> Vec<Split> {
    assert!(cfg.test_folds < cfg.n_folds, "test_folds must be < n_folds");
    let folds = make_folds(n_bars, cfg.n_folds);
    let combos = combinations(cfg.n_folds, cfg.test_folds);

    let mut splits = Vec::with_capacity(combos.len());
    for test_fold_ids in &combos {
        let mut is_test = vec![false; n_bars];
        let mut is_embargo = vec![false; n_bars];

        // Mark test bars.
        for &fi in test_fold_ids {
            for idx in folds[fi].start..folds[fi].end {
                is_test[idx] = true;
            }
        }

        // Mark embargo zones around each test fold boundary.
        for &fi in test_fold_ids {
            let fold = &folds[fi];
            // Embargo before test fold (end of preceding train bars).
            let embargo_start = fold.start.saturating_sub(cfg.embargo_bars);
            for idx in embargo_start..fold.start {
                if !is_test[idx] {
                    is_embargo[idx] = true;
                }
            }
            // Embargo after test fold (start of following train bars).
            let embargo_end = (fold.end + cfg.embargo_bars).min(n_bars);
            for idx in fold.end..embargo_end {
                if !is_test[idx] {
                    is_embargo[idx] = true;
                }
            }
        }

        let embargo_count = is_embargo.iter().filter(|&&b| b).count();
        let train: Vec<usize> = (0..n_bars)
            .filter(|&i| !is_test[i] && !is_embargo[i])
            .collect();
        let test: Vec<usize> = (0..n_bars).filter(|&i| is_test[i]).collect();

        splits.push(Split {
            train,
            test,
            embargo_count,
        });
    }
    splits
}

/// Extract bars at the given indices from a full bar array.
pub fn select_bars(bars: &[Bar], indices: &[usize]) -> Vec<Bar> {
    indices.iter().map(|&i| bars[i]).collect()
}

/// Result of a single OOS (out-of-sample) split evaluation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OosSplitResult {
    /// Which fold indices were used as test.
    pub test_fold_ids: Vec<usize>,
    /// OOS Sharpe ratio.
    pub oos_sharpe: f64,
    /// OOS total return.
    pub oos_total_return: f64,
    /// Number of train bars (after embargo).
    pub train_bars: usize,
    /// Number of test bars.
    pub test_bars: usize,
    /// Embargo bars removed.
    pub embargo_bars: usize,
}

/// Aggregate CPCV result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CpcvResult {
    /// Configuration used.
    pub config: PurgedKFoldConfig,
    /// Per-split results.
    pub splits: Vec<OosSplitResult>,
    /// Distribution of OOS Sharpes (same order as `splits`).
    pub oos_sharpes: Vec<f64>,
    /// Mean OOS Sharpe.
    pub mean_oos_sharpe: f64,
    /// Median OOS Sharpe.
    pub median_oos_sharpe: f64,
    /// Parameter stability score (0-1, higher is more stable).
    pub stability_score: f64,
    /// Standard deviation of OOS Sharpes across splits.
    pub sharpe_std: f64,
}

impl CpcvResult {
    /// Compute aggregate statistics from the split results.
    pub fn from_splits(config: PurgedKFoldConfig, splits: Vec<OosSplitResult>) -> Self {
        let oos_sharpes: Vec<f64> = splits.iter().map(|s| s.oos_sharpe).collect();
        let mean = if oos_sharpes.is_empty() {
            0.0
        } else {
            oos_sharpes.iter().sum::<f64>() / oos_sharpes.len() as f64
        };
        let median = {
            let mut sorted = oos_sharpes.clone();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            if sorted.is_empty() {
                0.0
            } else if sorted.len() % 2 == 0 {
                (sorted[sorted.len() / 2 - 1] + sorted[sorted.len() / 2]) / 2.0
            } else {
                sorted[sorted.len() / 2]
            }
        };

        // Compute standard deviation.
        let variance = if oos_sharpes.is_empty() {
            0.0
        } else {
            oos_sharpes
                .iter()
                .map(|&x| (x - mean).powi(2))
                .sum::<f64>()
                / oos_sharpes.len() as f64
        };
        let sharpe_std = variance.sqrt();

        // Compute stability score: 1 - (std_dev / mean), normalized to 0-1.
        // A stable parameter set has low coefficient of variation.
        let stability_score = if mean.abs() < 1e-9 {
            0.0
        } else {
            let cv = sharpe_std / mean.abs();
            (1.0 - cv.min(1.0)).max(0.0)
        };

        Self {
            config,
            splits,
            oos_sharpes,
            mean_oos_sharpe: mean,
            median_oos_sharpe: median,
            stability_score,
            sharpe_std,
        }
    }

    /// Compute parameter stability score for a given metric across splits.
    ///
    /// Returns a score between 0 and 1, where 1 indicates perfect stability
    /// (no variation across splits) and 0 indicates high instability.
    pub fn compute_stability_score(values: &[f64]) -> f64 {
        if values.is_empty() {
            return 0.0;
        }

        let mean = values.iter().sum::<f64>() / values.len() as f64;
        if mean.abs() < 1e-9 {
            return 0.0;
        }

        let variance = values
            .iter()
            .map(|&x| (x - mean).powi(2))
            .sum::<f64>()
            / values.len() as f64;
        let std_dev = variance.sqrt();

        // Coefficient of variation (CV)
        let cv = std_dev / mean.abs();
        (1.0 - cv.min(1.0)).max(0.0)
    }

    /// Get the best split (highest OOS Sharpe).
    pub fn best_split(&self) -> Option<&OosSplitResult> {
        self.splits.iter().max_by(|a, b| {
            a.oos_sharpe
                .partial_cmp(&b.oos_sharpe)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    /// Get the worst split (lowest OOS Sharpe).
    pub fn worst_split(&self) -> Option<&OosSplitResult> {
        self.splits.iter().min_by(|a, b| {
            a.oos_sharpe
                .partial_cmp(&b.oos_sharpe)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    }

    /// Get the range of OOS Sharpes (max - min).
    pub fn sharpe_range(&self) -> f64 {
        if self.oos_sharpes.is_empty() {
            return 0.0;
        }
        let max = self.oos_sharpes.iter().fold(f64::NEG_INFINITY, |a, &b| a.max(b));
        let min = self.oos_sharpes.iter().fold(f64::INFINITY, |a, &b| a.min(b));
        max - min
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_folds_covers_all_bars() {
        let folds = make_folds(100, 5);
        assert_eq!(folds.len(), 5);
        assert_eq!(folds[0].start, 0);
        assert_eq!(folds[4].end, 100);
        let total: usize = folds.iter().map(|f| f.len()).sum();
        assert_eq!(total, 100);
    }

    #[test]
    fn make_folds_uneven_distribution() {
        // 103 bars / 5 folds => 3 folds of 21, 2 folds of 20
        let folds = make_folds(103, 5);
        let total: usize = folds.iter().map(|f| f.len()).sum();
        assert_eq!(total, 103);
        assert!(folds.iter().all(|f| f.len() == 20 || f.len() == 21));
    }

    #[test]
    fn combinations_c_5_2() {
        let combos = combinations(5, 2);
        assert_eq!(combos.len(), 10); // C(5,2) = 10
    }

    #[test]
    fn generate_splits_no_overlap() {
        let cfg = PurgedKFoldConfig {
            n_folds: 5,
            test_folds: 1,
            embargo_bars: 2,
        };
        let splits = generate_splits(100, &cfg);
        assert_eq!(splits.len(), 5); // C(5,1) = 5

        for split in &splits {
            // No index in both train and test.
            for &ti in &split.test {
                assert!(!split.train.contains(&ti), "test idx in train");
            }
            // Train + test + embargo = total bars.
            assert_eq!(
                split.train.len() + split.test.len() + split.embargo_count,
                100
            );
        }
    }

    #[test]
    fn embargo_removes_boundary_bars() {
        let cfg = PurgedKFoldConfig {
            n_folds: 5,
            test_folds: 1,
            embargo_bars: 3,
        };
        let splits = generate_splits(100, &cfg);
        // The middle fold (fold 2: bars 40..60) should embargo bars 37..40 and 60..63.
        let mid_split = &splits[2];
        // Bars immediately before and after test fold should be embargoed.
        assert!(!mid_split.train.contains(&39));
        assert!(!mid_split.train.contains(&38));
        assert!(!mid_split.train.contains(&37));
        assert!(!mid_split.train.contains(&60));
        assert!(!mid_split.train.contains(&61));
        assert!(!mid_split.train.contains(&62));
    }

    #[test]
    fn stability_score_perfect_stability() {
        // No variation = perfect stability
        let values = vec![1.0, 1.0, 1.0, 1.0];
        let score = CpcvResult::compute_stability_score(&values);
        assert!((score - 1.0).abs() < 1e-9);
    }

    #[test]
    fn stability_score_high_instability() {
        // High variation relative to mean
        let values = vec![0.0, 10.0, 0.0, 10.0];
        let score = CpcvResult::compute_stability_score(&values);
        assert!(score < 0.5); // Should be low due to high CV
    }

    #[test]
    fn cpcv_result_stability_metrics() {
        let splits = vec![
            OosSplitResult {
                test_fold_ids: vec![0],
                oos_sharpe: 1.0,
                oos_total_return: 0.1,
                train_bars: 100,
                test_bars: 20,
                embargo_bars: 5,
            },
            OosSplitResult {
                test_fold_ids: vec![1],
                oos_sharpe: 1.2,
                oos_total_return: 0.12,
                train_bars: 100,
                test_bars: 20,
                embargo_bars: 5,
            },
            OosSplitResult {
                test_fold_ids: vec![2],
                oos_sharpe: 0.9,
                oos_total_return: 0.09,
                train_bars: 100,
                test_bars: 20,
                embargo_bars: 5,
            },
        ];

        let cfg = PurgedKFoldConfig::default();
        let result = CpcvResult::from_splits(cfg, splits);

        // Stability score should be computed
        assert!(result.stability_score >= 0.0 && result.stability_score <= 1.0);
        // Standard deviation should be computed
        assert!(result.sharpe_std >= 0.0);
        // Best and worst splits should be identifiable
        assert!(result.best_split().is_some());
        assert!(result.worst_split().is_some());
        assert_eq!(result.best_split().unwrap().oos_sharpe, 1.2);
        assert_eq!(result.worst_split().unwrap().oos_sharpe, 0.9);
        // Range should be correct
        assert!((result.sharpe_range() - 0.3).abs() < 1e-9);
    }
}
