//! Statistical analysis and validation metrics for backtest results.
//!
//! This crate computes:
//!
//! - **Equity curve** from a series of per-bar PnL deltas.
//! - **Simple & annualized Sharpe ratio**.
//! - **Deflated Sharpe Ratio (DSR)** — adjusts the observed Sharpe for
//!   the number of independent trials, skewness, and kurtosis of the
//!   return series (Bailey & López de Prado, 2014).
//! - **Maximum drawdown** and **Calmar ratio** (annualized return / max DD).
//! - **Sortino ratio** (downside-deviation-adjusted return).
//!
//! All computations are pure functions over `&[f64]` slices so they can be
//! used both in single-run reporting and inside the walk-forward / PBO
//! framework.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use serde::{Deserialize, Serialize};
use statrs::distribution::{ContinuousCDF, Normal};

/// Annualization factor: sqrt(252 trading days).
const SQRT_252: f64 = 15.874507866387544;

/// Full statistics report for a return series.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceReport {
    /// Number of return observations.
    pub n: usize,
    /// Annualized Sharpe ratio (excess return / vol, assuming Rf = 0).
    pub sharpe: f64,
    /// Deflated Sharpe Ratio (DSR) — p-value-adjusted Sharpe.
    pub dsr: f64,
    /// Maximum drawdown as a positive dollar amount.
    pub max_drawdown: f64,
    /// Maximum drawdown as a fraction of peak equity.
    pub max_drawdown_pct: f64,
    /// Calmar ratio: annualized return / max drawdown.
    pub calmar: f64,
    /// Sortino ratio: annualized return / downside deviation.
    pub sortino: f64,
    /// Skewness of the return series.
    pub skewness: f64,
    /// Excess kurtosis of the return series.
    pub kurtosis: f64,
    /// Total return (sum of all returns).
    pub total_return: f64,
    /// Annualized return.
    pub annualized_return: f64,
    /// Annualized volatility.
    pub annualized_vol: f64,
}

/// Build an equity curve from a starting balance and a series of per-period
/// PnL deltas (not returns — absolute dollar changes).
pub fn equity_curve(starting_balance: f64, pnl_deltas: &[f64]) -> Vec<f64> {
    let mut curve = Vec::with_capacity(pnl_deltas.len() + 1);
    curve.push(starting_balance);
    let mut eq = starting_balance;
    for &d in pnl_deltas {
        eq += d;
        curve.push(eq);
    }
    curve
}

/// Convert an equity curve to simple returns: `r[i] = (eq[i+1] - eq[i]) / eq[i]`.
/// Returns a vector of length `curve.len() - 1`.
pub fn returns_from_equity(curve: &[f64]) -> Vec<f64> {
    if curve.len() < 2 {
        return Vec::new();
    }
    curve
        .windows(2)
        .map(|w| {
            if w[0].abs() < 1e-15 {
                0.0
            } else {
                (w[1] - w[0]) / w[0]
            }
        })
        .collect()
}

/// Mean of a slice.
pub fn mean(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.iter().sum::<f64>() / xs.len() as f64
}

/// Sample standard deviation (Bessel-corrected, N-1).
pub fn std_dev(xs: &[f64]) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let m = mean(xs);
    let var = xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (xs.len() - 1) as f64;
    var.sqrt()
}

/// Downside deviation (semi-deviation below `threshold`, default 0).
pub fn downside_deviation(xs: &[f64], threshold: f64) -> f64 {
    if xs.len() < 2 {
        return 0.0;
    }
    let sum_sq: f64 = xs
        .iter()
        .map(|&x| {
            let d = x - threshold;
            if d < 0.0 { d * d } else { 0.0 }
        })
        .sum();
    (sum_sq / (xs.len() - 1) as f64).sqrt()
}

/// Sample skewness (Fisher).
pub fn skewness(xs: &[f64]) -> f64 {
    let n = xs.len();
    if n < 3 {
        return 0.0;
    }
    let m = mean(xs);
    let s = std_dev(xs);
    if s < 1e-15 {
        return 0.0;
    }
    let nf = n as f64;
    let m3: f64 = xs.iter().map(|x| ((x - m) / s).powi(3)).sum::<f64>() / nf;
    // Fisher adjustment
    let adj = (nf * (nf - 1.0)).sqrt() / (nf - 2.0);
    adj * m3
}

/// Excess kurtosis (Fisher).
pub fn kurtosis(xs: &[f64]) -> f64 {
    let n = xs.len();
    if n < 4 {
        return 0.0;
    }
    let m = mean(xs);
    let s = std_dev(xs);
    if s < 1e-15 {
        return 0.0;
    }
    let nf = n as f64;
    let m4: f64 = xs.iter().map(|x| ((x - m) / s).powi(4)).sum::<f64>() / nf;
    // Excess kurtosis with bias correction
    let num = (nf - 1.0) * ((nf + 1.0) * m4 - 3.0 * (nf - 1.0));
    let den = (nf - 2.0) * (nf - 3.0);
    num / den
}

/// Annualized Sharpe ratio (daily returns assumed, Rf = 0).
pub fn sharpe(returns: &[f64]) -> f64 {
    let s = std_dev(returns);
    if s < 1e-15 {
        return 0.0;
    }
    mean(returns) / s * SQRT_252
}

/// Sortino ratio (annualized, daily returns, threshold = 0).
pub fn sortino(returns: &[f64]) -> f64 {
    let dd = downside_deviation(returns, 0.0);
    if dd < 1e-15 {
        return 0.0;
    }
    mean(returns) / dd * SQRT_252
}

/// Maximum drawdown from an equity curve. Returns `(max_dd_dollars, max_dd_pct)`.
pub fn max_drawdown(equity: &[f64]) -> (f64, f64) {
    let mut peak = f64::NEG_INFINITY;
    let mut max_dd = 0.0f64;
    let mut max_dd_pct = 0.0f64;
    for &eq in equity {
        if eq > peak {
            peak = eq;
        }
        let dd = peak - eq;
        if dd > max_dd {
            max_dd = dd;
        }
        if peak > 0.0 {
            let pct = dd / peak;
            if pct > max_dd_pct {
                max_dd_pct = pct;
            }
        }
    }
    (max_dd, max_dd_pct)
}

/// Deflated Sharpe Ratio.
///
/// Tests whether the observed Sharpe `sr_hat` is significantly above the
/// expected maximum Sharpe from `num_trials` independent strategies with
/// zero true Sharpe, given the skewness and kurtosis of the return series.
///
/// Returns a value in [0, 1] representing the probability that the observed
/// Sharpe is *not* a false positive. Values > 0.95 are typically required.
///
/// Reference: Bailey & López de Prado (2014), "The Deflated Sharpe Ratio".
pub fn deflated_sharpe(sr_hat: f64, n: usize, skew: f64, kurt: f64, num_trials: u64) -> f64 {
    if n < 2 || num_trials == 0 {
        return 0.0;
    }
    let nf = n as f64;
    let trials = num_trials as f64;

    // Expected maximum Sharpe under the null (all strategies have SR = 0):
    // E[max(SR)] ≈ sqrt(V[SR]) * { (1 - γ) * Φ^{-1}(1 - 1/N) + γ * Φ^{-1}(1 - 1/(N*e)) }
    // Simplified Euler–Mascheroni approximation:
    //   E[max(SR)] ≈ sqrt(2 * ln(N)) - (γ + ln(π/2)) / (2 * sqrt(2 * ln(N)))
    let sr0 = expected_max_sr(trials);

    // Variance of the Sharpe ratio estimator (Lo, 2002 + skew/kurt correction):
    // V[SR^] = (1 + 0.5*SR^2 - skew*SR + (kurt/4)*SR^2) / (n - 1)
    let var_sr = (1.0 + 0.5 * sr_hat.powi(2) - skew * sr_hat
        + (kurt / 4.0) * sr_hat.powi(2))
        / (nf - 1.0);

    if var_sr <= 0.0 {
        return 0.0;
    }

    let z = (sr_hat - sr0) / var_sr.sqrt();
    let normal = Normal::new(0.0, 1.0).unwrap();
    normal.cdf(z)
}

/// Expected maximum Sharpe ratio from `n` independent zero-SR trials
/// (Euler–Mascheroni approximation).
fn expected_max_sr(n: f64) -> f64 {
    if n <= 1.0 {
        return 0.0;
    }
    let ln_n = n.ln();
    let gamma = 0.5772156649015329; // Euler–Mascheroni
    (2.0 * ln_n).sqrt()
        - (gamma + (std::f64::consts::PI / 2.0).ln()) / (2.0 * (2.0 * ln_n).sqrt())
}

/// Calmar ratio: annualized return / max drawdown (dollars).
pub fn calmar(annualized_ret: f64, max_dd: f64) -> f64 {
    if max_dd < 1e-15 {
        return 0.0;
    }
    annualized_ret / max_dd
}

/// Build a full [`PerformanceReport`] from daily returns and the corresponding
/// equity curve.
///
/// `num_trials` is the number of strategy variants tested (for DSR adjustment).
/// If you only tested one strategy, pass 1.
pub fn performance_report(
    returns: &[f64],
    equity: &[f64],
    num_trials: u64,
) -> PerformanceReport {
    let n = returns.len();
    let sr = sharpe(returns);
    let sk = skewness(returns);
    let kt = kurtosis(returns);
    let dsr = deflated_sharpe(sr, n, sk, kt, num_trials.max(1));
    let (mdd, mdd_pct) = max_drawdown(equity);
    let total_ret: f64 = returns.iter().sum();
    let ann_ret = mean(returns) * 252.0;
    let ann_vol = std_dev(returns) * SQRT_252;
    let cal = calmar(ann_ret, mdd);
    let sort = sortino(returns);

    PerformanceReport {
        n,
        sharpe: sr,
        dsr,
        max_drawdown: mdd,
        max_drawdown_pct: mdd_pct,
        calmar: cal,
        sortino: sort,
        skewness: sk,
        kurtosis: kt,
        total_return: total_ret,
        annualized_return: ann_ret,
        annualized_vol: ann_vol,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equity_curve_basic() {
        let curve = equity_curve(100.0, &[10.0, -5.0, 20.0]);
        assert_eq!(curve, vec![100.0, 110.0, 105.0, 125.0]);
    }

    #[test]
    fn returns_from_equity_basic() {
        let curve = vec![100.0, 110.0, 105.0];
        let r = returns_from_equity(&curve);
        assert!((r[0] - 0.1).abs() < 1e-10);
        assert!((r[1] - (-5.0 / 110.0)).abs() < 1e-10);
    }

    #[test]
    fn sharpe_of_constant_returns_is_huge() {
        // Constant positive returns -> zero vol -> sharpe returns 0 (our guard)
        let r = vec![0.01; 100];
        assert_eq!(sharpe(&r), 0.0);
    }

    #[test]
    fn sharpe_positive_for_upward_drift() {
        // Returns with drift + noise
        let r: Vec<f64> = (0..500)
            .map(|i| 0.001 + 0.01 * ((i as f64 * 0.1).sin()))
            .collect();
        assert!(sharpe(&r) > 0.0);
    }

    #[test]
    fn max_drawdown_basic() {
        let eq = vec![100.0, 110.0, 95.0, 105.0, 90.0];
        let (dd, pct) = max_drawdown(&eq);
        // Peak 110, trough 90 = 20
        assert!((dd - 20.0).abs() < 1e-10);
        assert!((pct - 20.0 / 110.0).abs() < 1e-10);
    }

    #[test]
    fn deflated_sharpe_penalizes_many_trials() {
        // Same observed Sharpe but many trials -> lower DSR
        let dsr_1 = deflated_sharpe(2.0, 252, 0.0, 0.0, 1);
        let dsr_100 = deflated_sharpe(2.0, 252, 0.0, 0.0, 100);
        assert!(dsr_1 > dsr_100, "DSR should decrease with more trials");
    }

    #[test]
    fn sortino_ignores_upside() {
        // All positive returns -> downside dev = 0 -> sortino = 0 (guard)
        let r = vec![0.01, 0.02, 0.03, 0.01, 0.02];
        assert_eq!(sortino(&r), 0.0);
    }

    #[test]
    fn performance_report_smoke() {
        let eq = equity_curve(50_000.0, &[100.0, -50.0, 200.0, -30.0, 150.0]);
        let ret = returns_from_equity(&eq);
        let report = performance_report(&ret, &eq, 1);
        assert_eq!(report.n, ret.len());
        assert!(report.max_drawdown >= 0.0);
        assert!(report.sharpe.is_finite());
        assert!(report.dsr.is_finite());
    }
}
