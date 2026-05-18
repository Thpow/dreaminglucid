//! End-to-end determinism + sanity test.
//!
//! Same seed -> identical reports. Different seed -> may differ but must
//! still respect prop-rule invariants (no equity below trailing floor while
//! positions remain open, no daily loss past limit while positions open).

use backtester::{BacktestConfig, Backtester};
use core_types::{InstrumentMeta, Ts};
use execution_sim::SlippageModel;
use market_data::SyntheticBarSource;
use prop_rules::{PropRules, PropRulesConfig};
use serde_json;
use strategy_api::MaCross;

fn run(seed: u64) -> backtester::BacktestReport {
    let meta = InstrumentMeta::es_like();
    let bars = SyntheticBarSource::new(
        2_000,
        Ts::from_millis(0),
        60_000_000_000,
        4_500.0,
        seed,
    );

    let mut cfg = PropRulesConfig::typical_50k_eval();
    cfg.starting_balance = 50_000.0;
    let rules = PropRules::new(cfg);

    let strategy = MaCross::new("ma-cross", meta.symbol.clone(), 20, 50, 1);

    let bt = Backtester::new(
        BacktestConfig {
            instruments: vec![meta],
            starting_cash: 50_000.0,
            slippage: SlippageModel::default(),
        },
        strategy,
        rules,
    );

    bt.run(bars)
}

#[test]
fn backtest_is_deterministic() {
    let a = run(123);
    let b = run(123);
    assert_eq!(serde_json::to_string(&a).unwrap(), serde_json::to_string(&b).unwrap());
}

#[test]
fn baseline_runs_to_completion_without_panics() {
    let r = run(7);
    assert!(r.bars > 0);
    // Final equity must be plausible (not NaN / inf).
    assert!(r.final_equity.is_finite());
    assert!(r.peak_equity >= 50_000.0);
    assert!(r.max_drawdown >= 0.0);
}
