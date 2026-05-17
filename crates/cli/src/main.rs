//! `tp` CLI binary.
//!
//! Subcommands:
//!
//! * `run-backtest` — synthesizes a deterministic price path and runs the
//!   bundled MA-cross plumbing strategy through the full pipeline.
//! * `dump-rules`   — prints the active prop-firm rule configuration.
//! * `validate`     — runs purged combinatorial cross-validation (CPCV)
//!   over multiple MA-cross parameter sets and computes DSR + PBO.
//!
//! This binary is intentionally thin. All logic lives in the workspace
//! crates; the CLI just wires arguments and prints the report.

use anyhow::Result;
use backtester::{BacktestConfig, Backtester};
use clap::{Parser, Subcommand};
use core_types::{InstrumentMeta, Ts};
use execution_sim::SlippageModel;
use event_model::Bar;
use market_data::SyntheticBarSource;
use prop_rules::{PropRules, PropRulesConfig};
use signal_model::SignalAction;
use signal_server::discord;
use strategy_api::MaCross;

#[derive(Parser, Debug)]
#[command(name = "tp", about = "Trading platform CLI", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run a synthetic-data backtest end-to-end.
    RunBacktest {
        /// Number of bars to synthesize.
        #[arg(long, default_value_t = 5_000)]
        bars: usize,

        /// RNG seed (same seed -> same path).
        #[arg(long, default_value_t = 42)]
        seed: u64,

        /// Bar duration in seconds.
        #[arg(long, default_value_t = 60)]
        bar_seconds: i64,

        /// Starting price.
        #[arg(long, default_value_t = 4500.0)]
        start_price: f64,

        /// Fast MA window.
        #[arg(long, default_value_t = 20)]
        fast: usize,

        /// Slow MA window.
        #[arg(long, default_value_t = 50)]
        slow: usize,

        /// Position size (contracts).
        #[arg(long, default_value_t = 1)]
        qty: i64,

        /// Starting account cash.
        #[arg(long, default_value_t = 50_000.0)]
        cash: f64,
    },

    /// Print the default prop-rules config as JSON.
    DumpRules,

    /// Run CPCV validation over a parameter grid and compute PBO.
    Validate {
        /// Number of bars to synthesize.
        #[arg(long, default_value_t = 5_000)]
        bars: usize,

        /// RNG seed.
        #[arg(long, default_value_t = 42)]
        seed: u64,

        /// Bar duration in seconds.
        #[arg(long, default_value_t = 60)]
        bar_seconds: i64,

        /// Starting price.
        #[arg(long, default_value_t = 4500.0)]
        start_price: f64,

        /// Starting cash.
        #[arg(long, default_value_t = 50_000.0)]
        cash: f64,

        /// Number of CV folds.
        #[arg(long, default_value_t = 6)]
        folds: usize,

        /// Embargo bars between train/test.
        #[arg(long, default_value_t = 10)]
        embargo: usize,
    },

    /// Start the live signal server (feed → features → signals → WebSocket).
    Serve {
        /// Path to runtime config JSON. If omitted, uses defaults.
        #[arg(long)]
        config: Option<String>,

        /// Override: WebSocket bind address.
        #[arg(long)]
        ws_addr: Option<String>,

        /// Override: number of synthetic bars (mock mode).
        #[arg(long)]
        bars: Option<usize>,

        /// Override: delay between bars in ms (mock mode, 0 = full speed).
        #[arg(long)]
        delay_ms: Option<u64>,

        /// Override: RNG seed (mock mode).
        #[arg(long)]
        seed: Option<u64>,

        /// Override: Discord webhook URL for signal notifications.
        #[arg(long)]
        discord_webhook: Option<String>,
    },

    /// Print the default runtime config as JSON.
    DumpConfig,

    /// Run a backtest and post results to Discord backtest channel.
    BacktestReport {
        /// Path to runtime config JSON.
        #[arg(long)]
        config: Option<String>,

        /// RNG seed for deterministic backtest.
        #[arg(long)]
        seed: Option<u64>,

        /// Number of bars to backtest (default from config).
        #[arg(long)]
        bars: Option<usize>,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .compact()
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Cmd::RunBacktest {
            bars,
            seed,
            bar_seconds,
            start_price,
            fast,
            slow,
            qty,
            cash,
        } => run_backtest(bars, seed, bar_seconds, start_price, fast, slow, qty, cash),
        Cmd::DumpRules => {
            let cfg = PropRulesConfig::typical_50k_eval();
            println!("{}", serde_json::to_string_pretty(&cfg)?);
            Ok(())
        }
        Cmd::Validate {
            bars,
            seed,
            bar_seconds,
            start_price,
            cash,
            folds,
            embargo,
        } => run_validate(bars, seed, bar_seconds, start_price, cash, folds, embargo),
        Cmd::Serve {
            config,
            ws_addr,
            bars,
            delay_ms,
            seed,
            discord_webhook,
        } => run_serve(config, ws_addr, bars, delay_ms, seed, discord_webhook),
        Cmd::DumpConfig => {
            let cfg = runtime::RuntimeConfig::default();
            println!("{}", serde_json::to_string_pretty(&cfg)?);
            Ok(())
        }
        Cmd::BacktestReport { config, seed, bars } => run_backtest_report(config, seed, bars),
    }
}

fn run_backtest(
    bars: usize,
    seed: u64,
    bar_seconds: i64,
    start_price: f64,
    fast: usize,
    slow: usize,
    qty: i64,
    cash: f64,
) -> Result<()> {
    let meta = InstrumentMeta::es_like();
    let source = SyntheticBarSource::new(
        bars,
        Ts::from_millis(0),
        bar_seconds * 1_000_000_000,
        start_price,
        seed,
    );

    let mut rules_cfg = PropRulesConfig::typical_50k_eval();
    rules_cfg.starting_balance = cash;
    let rules = PropRules::new(rules_cfg);

    let strategy = MaCross::new("ma-cross", meta.symbol.clone(), fast, slow, qty);

    let cfg = BacktestConfig {
        instrument: meta,
        starting_cash: cash,
        slippage: SlippageModel::default(),
    };
    let bt = Backtester::new(cfg, strategy, rules);
    let report = bt.run(source);

    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn run_validate(
    bars: usize,
    seed: u64,
    bar_seconds: i64,
    start_price: f64,
    cash: f64,
    folds: usize,
    embargo: usize,
) -> Result<()> {
    use walk_forward::{PurgedKFoldConfig, generate_splits, select_bars};

    let meta = InstrumentMeta::es_like();
    let all_bars: Vec<Bar> = SyntheticBarSource::new(
        bars,
        Ts::from_millis(0),
        bar_seconds * 1_000_000_000,
        start_price,
        seed,
    )
    .collect();

    let cv_cfg = PurgedKFoldConfig {
        n_folds: folds,
        test_folds: 1,
        embargo_bars: embargo,
    };
    let splits = generate_splits(all_bars.len(), &cv_cfg);
    println!("Running {} CPCV splits over {} bars ({} folds, {} embargo)",
        splits.len(), all_bars.len(), folds, embargo);

    // Parameter grid: vary fast/slow MA windows.
    let param_grid: Vec<(usize, usize)> = vec![
        (5, 20), (10, 30), (15, 40), (20, 50), (25, 60), (30, 80),
    ];

    let mut pbo_rows: Vec<pbo::StrategyRow> = Vec::with_capacity(param_grid.len());

    for &(fast, slow) in &param_grid {
        let mut is_sharpes = Vec::with_capacity(splits.len());
        let mut oos_sharpes = Vec::with_capacity(splits.len());

        for split in &splits {
            // Train backtest.
            let train_bars = select_bars(&all_bars, &split.train);
            let is_report = run_single_bt(&meta, &train_bars, fast, slow, cash);
            let is_eq = stats::equity_curve(cash, &[is_report.realized_pnl]);
            let is_ret = stats::returns_from_equity(&is_eq);
            let is_sr = if is_ret.is_empty() {
                // Fallback: use raw return as a Sharpe proxy.
                is_report.realized_pnl / cash.max(1.0)
            } else {
                stats::sharpe(&is_ret)
            };

            // Test backtest.
            let test_bars = select_bars(&all_bars, &split.test);
            let oos_report = run_single_bt(&meta, &test_bars, fast, slow, cash);
            let oos_eq = stats::equity_curve(cash, &[oos_report.realized_pnl]);
            let oos_ret = stats::returns_from_equity(&oos_eq);
            let oos_sr = if oos_ret.is_empty() {
                oos_report.realized_pnl / cash.max(1.0)
            } else {
                stats::sharpe(&oos_ret)
            };

            is_sharpes.push(is_sr);
            oos_sharpes.push(oos_sr);
        }

        println!("  MA({},{}) — IS Sharpes: {:?}", fast, slow,
            is_sharpes.iter().map(|s| format!("{:.3}", s)).collect::<Vec<_>>());

        pbo_rows.push(pbo::StrategyRow {
            strategy_id: format!("MA({},{})", fast, slow),
            is_sharpes,
            oos_sharpes,
        });
    }

    let pbo_result = pbo::compute_pbo(&pbo_rows)
        .ok_or_else(|| anyhow::anyhow!("PBO computation failed (degenerate input)"))?;

    println!("\n{}", serde_json::to_string_pretty(&pbo_result)?);
    println!("\nPBO = {:.3} (probability of backtest overfitting)", pbo_result.pbo);
    if pbo_result.pbo > 0.5 {
        println!("⚠  High PBO — strategy selection likely overfit to in-sample noise.");
    } else {
        println!("✓  PBO below 0.5 — no strong evidence of overfitting.");
    }

    Ok(())
}

fn run_single_bt(
    meta: &InstrumentMeta,
    bars: &[Bar],
    fast: usize,
    slow: usize,
    cash: f64,
) -> backtester::BacktestReport {
    let mut rules_cfg = PropRulesConfig::typical_50k_eval();
    rules_cfg.starting_balance = cash;
    let rules = PropRules::new(rules_cfg);
    let strategy = MaCross::new(
        format!("ma-{}-{}", fast, slow),
        meta.symbol.clone(),
        fast,
        slow,
        1,
    );
    let cfg = BacktestConfig {
        instrument: meta.clone(),
        starting_cash: cash,
        slippage: SlippageModel::default(),
    };
    Backtester::new(cfg, strategy, rules).run(bars.iter().copied())
}

fn run_serve(
    config_path: Option<String>,
    ws_addr: Option<String>,
    bars: Option<usize>,
    delay_ms: Option<u64>,
    seed: Option<u64>,
    discord_webhook: Option<String>,
) -> Result<()> {
    let mut cfg = if let Some(path) = config_path {
        let contents = std::fs::read_to_string(&path)?;
        serde_json::from_str(&contents)?
    } else {
        runtime::RuntimeConfig::default()
    };

    // Apply overrides.
    if let Some(addr) = ws_addr {
        cfg.ws_addr = addr;
    }
    if let Some(b) = bars {
        cfg.feed.mock_bars = b;
    }
    if let Some(d) = delay_ms {
        cfg.feed.mock_delay_ms = d;
    }
    if let Some(s) = seed {
        cfg.feed.mock_seed = s;
    }
    if let Some(webhook) = discord_webhook {
        cfg.discord_webhook = webhook;
    }

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let runtime = runtime::Runtime::new(cfg);
        runtime.run().await
    })
}

fn run_backtest_report(
    config_path: Option<String>,
    seed: Option<u64>,
    bars: Option<usize>,
) -> Result<()> {
    let mut cfg = if let Some(path) = config_path {
        let contents = std::fs::read_to_string(&path)?;
        serde_json::from_str(&contents)?
    } else {
        runtime::RuntimeConfig::default()
    };

    // Apply overrides.
    if let Some(b) = bars {
        cfg.feed.mock_bars = b;
    }
    if let Some(s) = seed {
        cfg.feed.mock_seed = s;
    }

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let signals = runtime::run_headless(&cfg).await?;

        if signals.is_empty() {
            println!("No signals generated in backtest.");
            return Ok(());
        }

        // Calculate P&L from entry/exit pairs.
        let mut positions: std::collections::HashMap<String, (f64, i64)> = std::collections::HashMap::new(); // symbol -> (entry_price, qty)
        let mut trades = Vec::new();
        let mut total_pnl = 0.0;
        let mut win_count = 0;
        let mut best_trade = f64::NEG_INFINITY;
        let mut worst_trade = f64::INFINITY;

        for sig in &signals {
            let info = match cfg.symbol.to_uppercase().as_str() {
                "ES" => 50.0,
                "NQ" => 20.0,
                "YM" => 5.0,
                "RTY" => 50.0,
                "CL" => 1000.0,
                "GC" => 100.0,
                "MES" => 5.0,
                "MNQ" => 2.0,
                _ => 50.0,
            };

            if sig.action.is_entry() {
                let entry_price = sig.targets.entry.map(|p| p.value()).unwrap_or(0.0);
                let qty = sig.targets.suggested_qty.map(|q| q.value()).unwrap_or(1);
                positions.insert(sig.symbol.as_str().to_string(), (entry_price, qty));
            } else if sig.action.is_exit() {
                if let Some((entry_price, qty)) = positions.remove(sig.symbol.as_str()) {
                    let exit_price = sig.targets.entry.map(|p| p.value()).unwrap_or(0.0);
                    let direction_mult = match sig.action {
                        SignalAction::ExitLong => 1.0,
                        SignalAction::ExitShort => -1.0,
                        _ => 1.0,
                    };
                    let points = (exit_price - entry_price) * direction_mult;
                    let pnl = points * info * qty as f64;
                    trades.push(pnl);
                    total_pnl += pnl;
                    if pnl >= 0.0 {
                        win_count += 1;
                    }
                    if pnl > best_trade {
                        best_trade = pnl;
                    }
                    if pnl < worst_trade {
                        worst_trade = pnl;
                    }
                }
            }
        }

        let signal_count = signals.len();
        let win_rate = if !trades.is_empty() {
            win_count as f64 / trades.len() as f64
        } else {
            0.0
        };
        let best_trade = if trades.is_empty() { 0.0 } else { *trades.iter().max_by(|a, b| a.total_cmp(b)).unwrap() };
        let worst_trade = if trades.is_empty() { 0.0 } else { *trades.iter().min_by(|a, b| a.total_cmp(b)).unwrap() };

        println!("Backtest complete:");
        println!("  Signals: {}", signal_count);
        println!("  Trades: {}", trades.len());
        println!("  Total P&L: ${:.2}", total_pnl);
        println!("  Win Rate: {:.1}%", win_rate * 100.0);
        println!("  Best Trade: ${:.2}", best_trade);
        println!("  Worst Trade: ${:.2}", worst_trade);

        // Post to Discord.
        discord::post_backtest_report(
            &cfg.backtest_webhook,
            &cfg.symbol,
            cfg.feed.mock_seed,
            total_pnl,
            win_rate,
            signal_count,
            best_trade,
            worst_trade,
        ).await;

        Ok(())
    })
}
