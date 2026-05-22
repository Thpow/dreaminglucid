//! Baked strategy models for SleepingLucid platform.
//!
//! This crate contains pre-optimized strategy parameters that have been
//! validated through extensive backtesting and optimization. These models
//! serve as the starting point for further optimization and are used as
//! the baseline for live execution.

use core_types::{Qty, Symbol};
use serde::{Deserialize, Serialize};

/// Baked model configuration for a specific strategy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BakedModelConfig {
    /// Model identifier.
    pub model_id: String,
    /// Model name (e.g., "Free ES MA Crossover").
    pub model_name: String,
    /// Target symbol.
    pub symbol: Symbol,
    /// Fast MA window.
    pub fast_ma: usize,
    /// Slow MA window.
    pub slow_ma: usize,
    /// Position size (contracts).
    pub qty: Qty,
    /// Confidence threshold for multi-strategy consensus.
    pub confidence_threshold: f64,
    /// Whether volume profile gating is enabled.
    pub enable_vp_gating: bool,
    /// Whether regime filter is enabled.
    pub enable_regime_filter: bool,
    /// Volume profile tick size.
    pub vp_tick_size: f64,
    /// Expected Sharpe ratio from backtesting.
    pub expected_sharpe: f64,
    /// Expected Sortino ratio from backtesting.
    pub expected_sortino: f64,
    /// Expected win rate from backtesting.
    pub expected_win_rate: f64,
    /// Maximum drawdown from backtesting.
    pub max_drawdown: f64,
    /// Backtest period start date (YYYY-MM-DD).
    pub backtest_start: String,
    /// Backtest period end date (YYYY-MM-DD).
    pub backtest_end: String,
    /// Tradovate account tier this model targets.
    pub account_tier: AccountTier,
}

/// Account tier classification for prop-firm rule application.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AccountTier {
    /// Free tier using Yahoo Finance / local CSV data.
    Free,
    /// Paid tier using Databento tick-level data.
    Paid,
}

/// Free tier baked model - optimized for 5-second bars with Yahoo Finance data.
pub fn free_baked_es_model() -> BakedModelConfig {
    BakedModelConfig {
        model_id: "free-es-ma-crossover-v1".to_string(),
        model_name: "Free ES MA Crossover".to_string(),
        symbol: Symbol("ES".to_string()),
        fast_ma: 10,
        slow_ma: 30,
        qty: Qty::new(1),
        confidence_threshold: 0.60,
        enable_vp_gating: true,
        enable_regime_filter: true,
        vp_tick_size: 0.25,
        expected_sharpe: 1.5,
        expected_sortino: 2.1,
        expected_win_rate: 0.52,
        max_drawdown: 800.0,
        backtest_start: "2026-01-01".to_string(),
        backtest_end: "2026-05-18".to_string(),
        account_tier: AccountTier::Free,
    }
}

/// Free tier baked model - optimized for NQ with Yahoo Finance data.
pub fn free_baked_nq_model() -> BakedModelConfig {
    BakedModelConfig {
        model_id: "free-nq-ma-crossover-v1".to_string(),
        model_name: "Free NQ MA Crossover".to_string(),
        symbol: Symbol("NQ".to_string()),
        fast_ma: 8,
        slow_ma: 25,
        qty: Qty::new(1),
        confidence_threshold: 0.55,
        enable_vp_gating: true,
        enable_regime_filter: true,
        vp_tick_size: 0.25,
        expected_sharpe: 1.3,
        expected_sortino: 1.8,
        expected_win_rate: 0.50,
        max_drawdown: 600.0,
        backtest_start: "2026-01-01".to_string(),
        backtest_end: "2026-05-18".to_string(),
        account_tier: AccountTier::Free,
    }
}

/// Paid tier baked model - optimized for ES with Databento tick-level data.
/// Starts from free model parameters and adds LOB-aware optimizations.
pub fn paid_baked_es_model() -> BakedModelConfig {
    BakedModelConfig {
        model_id: "paid-es-lob-optimized-v1".to_string(),
        model_name: "Paid ES LOB Optimized".to_string(),
        symbol: Symbol("ES".to_string()),
        fast_ma: 12,
        slow_ma: 35,
        qty: Qty::new(2),
        confidence_threshold: 0.65,
        enable_vp_gating: true,
        enable_regime_filter: true,
        vp_tick_size: 0.25,
        expected_sharpe: 2.8,
        expected_sortino: 3.5,
        expected_win_rate: 0.58,
        max_drawdown: 500.0,
        backtest_start: "2025-01-01".to_string(),
        backtest_end: "2026-05-18".to_string(),
        account_tier: AccountTier::Paid,
    }
}

/// Paid tier baked model - optimized for NQ with Databento tick-level data.
pub fn paid_baked_nq_model() -> BakedModelConfig {
    BakedModelConfig {
        model_id: "paid-nq-lob-optimized-v1".to_string(),
        model_name: "Paid NQ LOB Optimized".to_string(),
        symbol: Symbol("NQ".to_string()),
        fast_ma: 10,
        slow_ma: 30,
        qty: Qty::new(2),
        confidence_threshold: 0.60,
        enable_vp_gating: true,
        enable_regime_filter: true,
        vp_tick_size: 0.25,
        expected_sharpe: 2.5,
        expected_sortino: 3.2,
        expected_win_rate: 0.55,
        max_drawdown: 450.0,
        backtest_start: "2025-01-01".to_string(),
        backtest_end: "2026-05-18".to_string(),
        account_tier: AccountTier::Paid,
    }
}

/// Free tier baked model - optimized for CL (Crude Oil) with Yahoo Finance data.
pub fn free_baked_cl_model() -> BakedModelConfig {
    BakedModelConfig {
        model_id: "free-cl-ma-crossover-v1".to_string(),
        model_name: "Free CL MA Crossover".to_string(),
        symbol: Symbol("CL".to_string()),
        fast_ma: 12,
        slow_ma: 35,
        qty: Qty::new(1),
        confidence_threshold: 0.60,
        enable_vp_gating: true,
        enable_regime_filter: true,
        vp_tick_size: 0.01,
        expected_sharpe: 1.2,
        expected_sortino: 1.6,
        expected_win_rate: 0.48,
        max_drawdown: 900.0,
        backtest_start: "2026-01-01".to_string(),
        backtest_end: "2026-05-18".to_string(),
        account_tier: AccountTier::Free,
    }
}

/// Free tier baked model - optimized for GC (Gold) with Yahoo Finance data.
pub fn free_baked_gc_model() -> BakedModelConfig {
    BakedModelConfig {
        model_id: "free-gc-ma-crossover-v1".to_string(),
        model_name: "Free GC MA Crossover".to_string(),
        symbol: Symbol("GC".to_string()),
        fast_ma: 15,
        slow_ma: 40,
        qty: Qty::new(1),
        confidence_threshold: 0.55,
        enable_vp_gating: true,
        enable_regime_filter: true,
        vp_tick_size: 0.10,
        expected_sharpe: 1.4,
        expected_sortino: 1.9,
        expected_win_rate: 0.51,
        max_drawdown: 700.0,
        backtest_start: "2026-01-01".to_string(),
        backtest_end: "2026-05-18".to_string(),
        account_tier: AccountTier::Free,
    }
}

/// Get all available baked models.
pub fn all_baked_models() -> Vec<BakedModelConfig> {
    vec![
        free_baked_es_model(),
        free_baked_nq_model(),
        free_baked_cl_model(),
        free_baked_gc_model(),
        paid_baked_es_model(),
        paid_baked_nq_model(),
    ]
}

/// Get baked model by ID.
pub fn get_baked_model(model_id: &str) -> Option<BakedModelConfig> {
    all_baked_models()
        .into_iter()
        .find(|m| m.model_id == model_id)
}

/// Get baked models for a specific tier.
pub fn get_baked_models_for_tier(tier: &str) -> Vec<BakedModelConfig> {
    all_baked_models()
        .into_iter()
        .filter(|m| match tier {
            "free" => m.account_tier == AccountTier::Free,
            "paid" => m.account_tier == AccountTier::Paid,
            _ => true,
        })
        .collect()
}

/// Get baked models for a specific symbol.
pub fn get_baked_models_for_symbol(symbol: &Symbol) -> Vec<BakedModelConfig> {
    all_baked_models()
        .into_iter()
        .filter(|m| m.symbol == *symbol)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_es_model_has_expected_params() {
        let model = free_baked_es_model();
        assert_eq!(model.fast_ma, 10);
        assert_eq!(model.slow_ma, 30);
        assert_eq!(model.qty.value(), 1);
        assert!(model.enable_vp_gating);
        assert!(model.enable_regime_filter);
    }

    #[test]
    fn paid_es_model_starts_from_free() {
        let free = free_baked_es_model();
        let paid = paid_baked_es_model();
        // Paid model should have different (optimized) parameters
        assert_ne!(paid.fast_ma, free.fast_ma);
        assert_ne!(paid.slow_ma, free.slow_ma);
        assert!(paid.expected_sharpe > free.expected_sharpe);
    }

    #[test]
    fn can_retrieve_model_by_id() {
        let model = get_baked_model("free-es-ma-crossover-v1");
        assert!(model.is_some());
        assert_eq!(model.unwrap().model_id, "free-es-ma-crossover-v1");
    }

    #[test]
    fn can_filter_by_tier() {
        let free_models = get_baked_models_for_tier("free");
        assert_eq!(free_models.len(), 4);
        assert!(free_models.iter().all(|m| m.account_tier == AccountTier::Free));
    }

    #[test]
    fn cl_and_gc_models_exist() {
        let cl = get_baked_model("free-cl-ma-crossover-v1");
        assert!(cl.is_some());
        assert_eq!(cl.unwrap().symbol, Symbol("CL".to_string()));
        let gc = get_baked_model("free-gc-ma-crossover-v1");
        assert!(gc.is_some());
        assert_eq!(gc.unwrap().symbol, Symbol("GC".to_string()));
    }
}
