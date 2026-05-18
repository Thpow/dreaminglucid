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

// ---------------------------------------------------------------------------
// Trade-level analytics
// ---------------------------------------------------------------------------

/// One closed trade (round-trip: entry → exit).
///
/// `mfe` (maximum favorable excursion) is the largest unrealized profit
/// reached during the trade; `mae` (maximum adverse excursion) is the
/// largest unrealized loss. Both are stored as positive numbers in the
/// trade's PnL units.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedTrade {
    /// Entry timestamp (nanoseconds since epoch).
    pub entry_ts_ns: i64,
    /// Exit timestamp.
    pub exit_ts_ns: i64,
    /// Symbol traded.
    pub symbol: String,
    /// `+1` for long, `-1` for short.
    pub side_sign: i8,
    /// Quantity traded.
    pub qty: i64,
    /// Average entry price.
    pub entry_price: f64,
    /// Average exit price.
    pub exit_price: f64,
    /// Realized PnL in account currency.
    pub pnl: f64,
    /// Maximum favorable excursion (>= 0).
    pub mfe: f64,
    /// Maximum adverse excursion (>= 0).
    pub mae: f64,
    /// Bars held.
    pub bars_held: u32,
}

/// Aggregate trade-level statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeStats {
    /// Number of closed trades.
    pub n: usize,
    /// Number of winning trades.
    pub wins: usize,
    /// Number of losing trades.
    pub losses: usize,
    /// Win rate (wins / n).
    pub win_rate: f64,
    /// Average winner PnL.
    pub avg_win: f64,
    /// Average loser PnL.
    pub avg_loss: f64,
    /// Largest winner.
    pub largest_win: f64,
    /// Largest loser.
    pub largest_loss: f64,
    /// Profit factor (gross profit / gross loss).
    pub profit_factor: f64,
    /// Expectancy per trade (mean trade PnL).
    pub expectancy: f64,
    /// Reward-to-risk ratio (|avg_win| / |avg_loss|).
    pub reward_risk: f64,
    /// Maximum consecutive winning streak.
    pub max_win_streak: u32,
    /// Maximum consecutive losing streak.
    pub max_loss_streak: u32,
    /// Average MFE across all trades.
    pub avg_mfe: f64,
    /// Average MAE across all trades.
    pub avg_mae: f64,
    /// Average bars held per trade.
    pub avg_bars_held: f64,
}

impl TradeStats {
    /// Build trade statistics from a slice of closed trades.
    pub fn from_trades(trades: &[ClosedTrade]) -> Self {
        if trades.is_empty() {
            return Self {
                n: 0,
                wins: 0,
                losses: 0,
                win_rate: 0.0,
                avg_win: 0.0,
                avg_loss: 0.0,
                largest_win: 0.0,
                largest_loss: 0.0,
                profit_factor: 0.0,
                expectancy: 0.0,
                reward_risk: 0.0,
                max_win_streak: 0,
                max_loss_streak: 0,
                avg_mfe: 0.0,
                avg_mae: 0.0,
                avg_bars_held: 0.0,
            };
        }
        let n = trades.len();
        let mut wins = 0usize;
        let mut losses = 0usize;
        let mut gross_profit = 0.0f64;
        let mut gross_loss = 0.0f64;
        let mut largest_win = f64::NEG_INFINITY;
        let mut largest_loss = f64::INFINITY;
        let mut sum_pnl = 0.0f64;
        let mut sum_mfe = 0.0f64;
        let mut sum_mae = 0.0f64;
        let mut sum_bars = 0u64;
        let mut cur_w_streak = 0u32;
        let mut cur_l_streak = 0u32;
        let mut max_w_streak = 0u32;
        let mut max_l_streak = 0u32;

        for t in trades {
            sum_pnl += t.pnl;
            sum_mfe += t.mfe;
            sum_mae += t.mae;
            sum_bars += t.bars_held as u64;
            if t.pnl > largest_win {
                largest_win = t.pnl;
            }
            if t.pnl < largest_loss {
                largest_loss = t.pnl;
            }
            if t.pnl > 0.0 {
                wins += 1;
                gross_profit += t.pnl;
                cur_w_streak += 1;
                cur_l_streak = 0;
                if cur_w_streak > max_w_streak {
                    max_w_streak = cur_w_streak;
                }
            } else if t.pnl < 0.0 {
                losses += 1;
                gross_loss += -t.pnl;
                cur_l_streak += 1;
                cur_w_streak = 0;
                if cur_l_streak > max_l_streak {
                    max_l_streak = cur_l_streak;
                }
            } else {
                // Break-even trade resets both streaks.
                cur_w_streak = 0;
                cur_l_streak = 0;
            }
        }

        if largest_win == f64::NEG_INFINITY {
            largest_win = 0.0;
        }
        if largest_loss == f64::INFINITY {
            largest_loss = 0.0;
        }
        let avg_win = if wins > 0 { gross_profit / wins as f64 } else { 0.0 };
        let avg_loss = if losses > 0 {
            -gross_loss / losses as f64
        } else {
            0.0
        };
        let profit_factor = if gross_loss > 1e-12 {
            gross_profit / gross_loss
        } else if gross_profit > 0.0 {
            f64::INFINITY
        } else {
            0.0
        };
        let expectancy = sum_pnl / n as f64;
        let reward_risk = if avg_loss.abs() > 1e-12 {
            avg_win.abs() / avg_loss.abs()
        } else {
            0.0
        };
        Self {
            n,
            wins,
            losses,
            win_rate: wins as f64 / n as f64,
            avg_win,
            avg_loss,
            largest_win,
            largest_loss,
            profit_factor,
            expectancy,
            reward_risk,
            max_win_streak: max_w_streak,
            max_loss_streak: max_l_streak,
            avg_mfe: sum_mfe / n as f64,
            avg_mae: sum_mae / n as f64,
            avg_bars_held: sum_bars as f64 / n as f64,
        }
    }
}

// ---------------------------------------------------------------------------
// Drawdown analytics
// ---------------------------------------------------------------------------

/// Ulcer Index: RMS of percentage drawdowns from running peaks.
///
/// Lower = smoother equity curve. Useful as a risk-adjusted denominator
/// (Martin Ratio = annualized return / Ulcer Index).
pub fn ulcer_index(equity: &[f64]) -> f64 {
    if equity.len() < 2 {
        return 0.0;
    }
    let mut peak = f64::NEG_INFINITY;
    let mut sum_sq = 0.0_f64;
    for &eq in equity {
        if eq > peak {
            peak = eq;
        }
        if peak > 0.0 {
            let dd_pct = ((peak - eq) / peak) * 100.0;
            sum_sq += dd_pct * dd_pct;
        }
    }
    (sum_sq / equity.len() as f64).sqrt()
}

/// Maximum drawdown duration (in bars): the longest stretch during which
/// the equity curve was below its prior peak.
pub fn max_drawdown_duration(equity: &[f64]) -> usize {
    if equity.is_empty() {
        return 0;
    }
    let mut peak = f64::NEG_INFINITY;
    let mut current_dur = 0usize;
    let mut max_dur = 0usize;
    for &eq in equity {
        if eq >= peak {
            peak = eq;
            current_dur = 0;
        } else {
            current_dur += 1;
            if current_dur > max_dur {
                max_dur = current_dur;
            }
        }
    }
    max_dur
}

/// Total bars during which equity was below the running peak.
pub fn time_under_water(equity: &[f64]) -> usize {
    let mut peak = f64::NEG_INFINITY;
    let mut count = 0usize;
    for &eq in equity {
        if eq > peak {
            peak = eq;
        } else if eq < peak {
            count += 1;
        }
    }
    count
}

// ---------------------------------------------------------------------------
// Distribution helpers
// ---------------------------------------------------------------------------

/// PnL distribution histogram (simple bin counts).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Histogram {
    /// Bin edges (length = `n_bins + 1`).
    pub edges: Vec<f64>,
    /// Bin counts (length = `n_bins`).
    pub counts: Vec<u64>,
}

/// Build an evenly-spaced histogram of `xs` with `n_bins` bins.
pub fn histogram(xs: &[f64], n_bins: usize) -> Histogram {
    if xs.is_empty() || n_bins == 0 {
        return Histogram {
            edges: Vec::new(),
            counts: Vec::new(),
        };
    }
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for &x in xs {
        if x < min {
            min = x;
        }
        if x > max {
            max = x;
        }
    }
    if (max - min).abs() < 1e-12 {
        // Degenerate: all values identical → put them in a single bin.
        return Histogram {
            edges: vec![min, min + 1.0],
            counts: vec![xs.len() as u64],
        };
    }
    let width = (max - min) / n_bins as f64;
    let mut edges = Vec::with_capacity(n_bins + 1);
    for i in 0..=n_bins {
        edges.push(min + width * i as f64);
    }
    let mut counts = vec![0u64; n_bins];
    for &x in xs {
        let mut idx = ((x - min) / width).floor() as i64;
        if idx < 0 {
            idx = 0;
        }
        if idx as usize >= n_bins {
            idx = (n_bins - 1) as i64;
        }
        counts[idx as usize] += 1;
    }
    Histogram { edges, counts }
}

/// Group trade PnLs into a 24-hour-of-day heatmap (UTC). Returns total PnL
/// per UTC hour (0..23). For ET grouping, convert timestamps before calling.
pub fn hourly_pnl_heatmap(trades: &[ClosedTrade]) -> [f64; 24] {
    let mut buckets = [0.0_f64; 24];
    const NS_PER_HOUR: i64 = 3_600_000_000_000;
    const NS_PER_DAY: i64 = 86_400_000_000_000;
    for t in trades {
        let ns_of_day = t.exit_ts_ns.rem_euclid(NS_PER_DAY);
        let hour = ((ns_of_day / NS_PER_HOUR) as usize).min(23);
        buckets[hour] += t.pnl;
    }
    buckets
}

/// Rolling Sharpe over a moving window. Returns one value per bar after
/// the window is filled (length = `returns.len() - window + 1`).
pub fn rolling_sharpe(returns: &[f64], window: usize) -> Vec<f64> {
    if window == 0 || returns.len() < window {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(returns.len() - window + 1);
    for w in returns.windows(window) {
        out.push(sharpe(w));
    }
    out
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

    fn fake_trade(pnl: f64) -> ClosedTrade {
        ClosedTrade {
            entry_ts_ns: 0,
            exit_ts_ns: 0,
            symbol: "ES".to_string(),
            side_sign: 1,
            qty: 1,
            entry_price: 100.0,
            exit_price: 100.0 + pnl,
            pnl,
            mfe: pnl.max(0.0),
            mae: (-pnl).max(0.0),
            bars_held: 10,
        }
    }

    #[test]
    fn trade_stats_basic_metrics() {
        let trades = vec![
            fake_trade(100.0),
            fake_trade(-50.0),
            fake_trade(200.0),
            fake_trade(-30.0),
            fake_trade(150.0),
        ];
        let s = TradeStats::from_trades(&trades);
        assert_eq!(s.n, 5);
        assert_eq!(s.wins, 3);
        assert_eq!(s.losses, 2);
        assert!((s.win_rate - 0.6).abs() < 1e-9);
        assert!((s.largest_win - 200.0).abs() < 1e-9);
        assert!((s.largest_loss - (-50.0)).abs() < 1e-9);
        // gross_profit = 450, gross_loss = 80, PF = 5.625
        assert!((s.profit_factor - 5.625).abs() < 1e-9);
        assert!((s.expectancy - 74.0).abs() < 1e-9);
    }

    #[test]
    fn trade_stats_streak_detection() {
        // W W L W L L L W
        let trades: Vec<ClosedTrade> = [10.0, 20.0, -5.0, 30.0, -3.0, -4.0, -1.0, 50.0]
            .iter()
            .map(|&p| fake_trade(p))
            .collect();
        let s = TradeStats::from_trades(&trades);
        assert_eq!(s.max_win_streak, 2);
        assert_eq!(s.max_loss_streak, 3);
    }

    #[test]
    fn trade_stats_empty_safe() {
        let s = TradeStats::from_trades(&[]);
        assert_eq!(s.n, 0);
        assert_eq!(s.profit_factor, 0.0);
    }

    #[test]
    fn ulcer_index_zero_when_only_up() {
        let eq = vec![100.0, 101.0, 102.0, 103.0];
        assert!(ulcer_index(&eq).abs() < 1e-9);
    }

    #[test]
    fn ulcer_index_positive_with_drawdown() {
        let eq = vec![100.0, 110.0, 90.0, 100.0];
        assert!(ulcer_index(&eq) > 0.0);
    }

    #[test]
    fn drawdown_duration_correct() {
        let eq = vec![100.0, 110.0, 105.0, 100.0, 95.0, 115.0];
        // Peak at 110 idx 1; drawdown bars 2,3,4 (3 bars) before new high at idx 5.
        assert_eq!(max_drawdown_duration(&eq), 3);
    }

    #[test]
    fn time_under_water_counts() {
        let eq = vec![100.0, 110.0, 105.0, 100.0, 115.0];
        // Below peak: bars 2 and 3 → 2.
        assert_eq!(time_under_water(&eq), 2);
    }

    #[test]
    fn histogram_basic() {
        let xs: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let h = histogram(&xs, 10);
        assert_eq!(h.counts.len(), 10);
        let total: u64 = h.counts.iter().sum();
        assert_eq!(total, 100);
    }

    #[test]
    fn rolling_sharpe_correct_length() {
        let r = vec![0.01_f64; 50];
        let rs = rolling_sharpe(&r, 20);
        assert_eq!(rs.len(), 50 - 20 + 1);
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
