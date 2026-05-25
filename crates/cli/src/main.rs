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
use backtester::{BacktestConfig, Backtester, BacktestReport};
use clap::{Parser, Subcommand};
use core_types::{InstrumentMeta, Ts};
use execution_sim::SlippageModel;
use event_model::Bar;
use market_data::{CsvBarSource, SyntheticBarSource};
use prop_rules::{PropRules, PropRulesConfig};
use signal_model::SignalAction;
use signal_server::discord;
use strategy_api::{MaCross, Strategy, StrategyCtx};
use event_model::{OrderIntent, PositionUpdateEvt};
use core_types::StrategyId;
use regime_filter::{RegimeClassifier, MarketRegime, RegimeSnapshot};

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

    /// Run a backtest with CSV data (real historical data).
    RunCsvBacktest {
        /// Path to CSV file with bar data.
        #[arg(long)]
        csv: String,

        /// Fast MA window.
        #[arg(long, default_value_t = 10)]
        fast: usize,

        /// Slow MA window.
        #[arg(long, default_value_t = 30)]
        slow: usize,

        /// Position size (contracts).
        #[arg(long, default_value_t = 1)]
        qty: i64,

        /// Starting account cash.
        #[arg(long, default_value_t = 50_000.0)]
        cash: f64,
    },

    /// Extract entry signals and evaluate forward returns and MFE/MAE (signal quality analysis).
    DumpSignals {
        /// Path to CSV file with bar data.
        #[arg(long)]
        csv: String,

        /// Fast MA window.
        #[arg(long, default_value_t = 10)]
        fast: usize,

        /// Slow MA window.
        #[arg(long, default_value_t = 30)]
        slow: usize,

        /// Path to output CSV file for signals. If omitted, writes to stdout.
        #[arg(long)]
        out: Option<String>,
    },

    /// Run a free end-to-end backtest using historical data from CSV or public API sources.
    FreeBacktest {
        /// Symbol to backtest (e.g. AAPL, BTCUSD, or path to CSV file if source is csv).
        #[arg(long)]
        symbol: String,

        /// Data source (csv, alpaca, twelvedata, yahoo).
        #[arg(long, default_value = "yahoo")]
        source: String,

        /// Number of days of historical data to fetch/use.
        #[arg(long, default_value_t = 30)]
        days: usize,

        /// Fast MA window.
        #[arg(long, default_value_t = 10)]
        fast: usize,

        /// Slow MA window.
        #[arg(long, default_value_t = 30)]
        slow: usize,

        /// Position size (contracts/shares).
        #[arg(long, default_value_t = 1)]
        qty: i64,

        /// Starting account cash.
        #[arg(long, default_value_t = 50_000.0)]
        cash: f64,

        /// Enable Volume Profile-aware execution.
        #[arg(long)]
        use_volume_profile: bool,

        /// Enable Regime Filter-aware execution.
        #[arg(long)]
        use_regime_filter: bool,

        /// Run a param sweep (grid search) instead of a single backtest.
        #[arg(long)]
        param_sweep: bool,

        /// Run a Monte Carlo stress test on the results.
        #[arg(long)]
        monte_carlo: bool,

        /// Run a walk-forward analysis.
        #[arg(long)]
        walk_forward: bool,

        /// Path to export trades CSV.
        #[arg(long)]
        export_trades: Option<String>,

        /// Path to export equity curve CSV.
        #[arg(long)]
        export_equity: Option<String>,

        /// Path to export signals/regimes CSV.
        #[arg(long)]
        export_signals: Option<String>,
        
        /// Optional Alpaca API Key ID (or APCA_API_KEY_ID env var).
        #[arg(long)]
        alpaca_key: Option<String>,

        /// Optional Alpaca API Secret Key (or APCA_API_SECRET_KEY env var).
        #[arg(long)]
        alpaca_secret: Option<String>,

        /// Optional Twelve Data API Key (or TD_API_KEY env var).
        #[arg(long)]
        twelvedata_key: Option<String>,
    },

    /// Start the Bloomberg-terminal aesthetic dashboard server.
    ServeDashboard {
        /// Host to bind dashboard server.
        #[arg(long, default_value = "127.0.0.1")]
        host: String,

        /// Port to bind dashboard server.
        #[arg(long, default_value_t = 8080)]
        port: u16,
    },
}

fn main() -> Result<()> {
    // Load secrets from .env file (gitignored)
    let _ = dotenvy::dotenv();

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
        Cmd::RunCsvBacktest { csv, fast, slow, qty, cash } => run_csv_backtest(csv, fast, slow, qty, cash),
        Cmd::DumpSignals { csv, fast, slow, out } => run_dump_signals(csv, fast, slow, out),
        Cmd::FreeBacktest {
            symbol,
            source,
            days,
            fast,
            slow,
            qty,
            cash,
            use_volume_profile,
            use_regime_filter,
            param_sweep,
            monte_carlo,
            walk_forward,
            export_trades,
            export_equity,
            export_signals,
            alpaca_key,
            alpaca_secret,
            twelvedata_key,
        } => run_free_backtest(
            symbol,
            source,
            days,
            fast,
            slow,
            qty,
            cash,
            use_volume_profile,
            use_regime_filter,
            param_sweep,
            monte_carlo,
            walk_forward,
            export_trades,
            export_equity,
            export_signals,
            alpaca_key,
            alpaca_secret,
            twelvedata_key,
        ),
        Cmd::ServeDashboard { host, port } => run_serve_dashboard(host, port),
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

    let cfg = BacktestConfig::single(meta, cash, SlippageModel::default());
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
    let cfg = BacktestConfig::single(meta.clone(), cash, SlippageModel::default());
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

struct RegimeAwareStrategy {
    inner: MaCross,
    regimes: std::sync::Arc<Vec<RegimeSnapshot>>,
    idx: usize,
}

impl Strategy for RegimeAwareStrategy {
    fn id(&self) -> &StrategyId {
        self.inner.id()
    }

    fn on_start(&mut self, meta: &InstrumentMeta) {
        self.inner.on_start(meta);
    }

    fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar, out: &mut Vec<OrderIntent>) {
        let mut inner_out = Vec::new();
        self.inner.on_bar(ctx, bar, &mut inner_out);

        let snap = self.regimes.get(self.idx);
        self.idx += 1;

        for intent in inner_out {
            if intent.side == core_types::Side::Buy {
                if let Some(s) = snap {
                    if s.regime == MarketRegime::Inactive || s.regime == MarketRegime::Chop {
                        continue; // Gate entry
                    }
                }
            }
            out.push(intent);
        }
    }

    fn on_position_update(&mut self, evt: &PositionUpdateEvt) {
        self.inner.on_position_update(evt);
    }
}

fn run_csv_backtest(
    csv_path: String,
    fast: usize,
    slow: usize,
    qty: i64,
    cash: f64,
) -> Result<()> {
    let meta = InstrumentMeta::es_like();
    
    // Load CSV data
    let source = CsvBarSource::open(&csv_path)?;
    let bars: Vec<Bar> = source.filter_map(Result::ok).collect();

    if bars.is_empty() {
        anyhow::bail!("No bars loaded from CSV file: {}", csv_path);
    }
    
    println!("Loaded {} bars from {}", bars.len(), csv_path);
    println!("Date range: {} to {}", 
        bars.first().unwrap().ts,
        bars.last().unwrap().ts
    );
    
    let mut rules_cfg = PropRulesConfig::typical_50k_eval();
    rules_cfg.starting_balance = cash;
    let rules = PropRules::new(rules_cfg);
    
    // Compute regimes
    let mut classifier = RegimeClassifier::default_es();
    let mut regimes = Vec::with_capacity(bars.len());
    for bar in &bars {
        regimes.push(classifier.on_bar(bar, None));
    }
    let regimes_arc = std::sync::Arc::new(regimes.clone());
    
    let inner_strategy = MaCross::new("ma-cross", meta.symbol.clone(), fast, slow, qty);
    let strategy = RegimeAwareStrategy {
        inner: inner_strategy,
        regimes: regimes_arc,
        idx: 0,
    };
    
    let cfg = BacktestConfig::single(meta, cash, SlippageModel::default());
    let bt = Backtester::new(cfg, strategy, rules);
    let mut report = bt.run(bars.iter().copied());
    
    // Attach regime timeline to report
    report.regimes = regimes;
    
    println!("\n{}", serde_json::to_string_pretty(&report)?);
    
    // Print summary
    println!("\n{}", "=".repeat(70));
    println!("BACKTEST SUMMARY");
    println!("{}", "=".repeat(70));
    println!("Strategy: MA Crossover (Fast={}, Slow={})", fast, slow);
    println!("Bars Processed: {}", report.bars);
    println!("Signals Generated: {}", report.intents);
    println!("Signals Approved: {}", report.intents_approved);
    println!("Fills: {}", report.fills);
    println!("\nP&L:");
    println!("  Realized: ${:.2}", report.realized_pnl);
    println!("  Unrealized: ${:.2}", report.unrealized_pnl);
    println!("  Total: ${:.2}", report.realized_pnl + report.unrealized_pnl);
    println!("\nRisk:");
    println!("  Max Drawdown: ${:.2}", report.max_drawdown);
    println!("  Peak Equity: ${:.2}", report.peak_equity);
    println!("{}", "=".repeat(70));
    
    Ok(())
}

fn run_dump_signals(
    csv_path: String,
    fast: usize,
    slow: usize,
    out_path: Option<String>,
) -> Result<()> {
    let meta = InstrumentMeta::es_like();
    
    // Load CSV data
    let source = CsvBarSource::open(&csv_path)?;
    let bars: Vec<Bar> = source.filter_map(Result::ok).collect();

    if bars.is_empty() {
        anyhow::bail!("No bars loaded from CSV file: {}", csv_path);
    }
    
    // Compute regimes
    let mut classifier = RegimeClassifier::default_es();
    let mut regimes = Vec::with_capacity(bars.len());
    for bar in &bars {
        regimes.push(classifier.on_bar(bar, None));
    }
    let regimes_arc = std::sync::Arc::new(regimes.clone());
    
    let inner_strategy = MaCross::new("ma-cross", meta.symbol.clone(), fast, slow, 1);
    let mut strategy = RegimeAwareStrategy {
        inner: inner_strategy,
        regimes: regimes_arc,
        idx: 0,
    };
    
    strategy.on_start(&meta);
    
    use feature_engine::Indicator;
    let mut atr_indicator = feature_engine::Atr::new("atr", 14);
    
    let mut signals = Vec::new();
    
    for (i, bar) in bars.iter().enumerate() {
        let feat = atr_indicator.update(bar);
        let current_atr = if feat.ready { feat.value } else { 0.0 };
        
        let ctx = StrategyCtx {
            ts: bar.ts,
            meta: &meta,
            poc: None,
            vah: None,
            val: None,
            vwap: None,
        };
        
        let mut intents = Vec::new();
        strategy.on_bar(&ctx, bar, &mut intents);
        
        for intent in intents {
            if intent.side == core_types::Side::Buy {
                if let Some(metrics) = signal_quality::compute_metrics(&bars, i, intent.side, current_atr) {
                    signals.push(metrics);
                }
            }
        }
    }
    
    let mut writer: csv::Writer<Box<dyn std::io::Write>> = match out_path {
        Some(path) => csv::Writer::from_writer(Box::new(std::fs::File::create(path)?)),
        None => csv::Writer::from_writer(Box::new(std::io::stdout())),
    };
    
    for sig in signals {
        writer.serialize(sig)?;
    }
    writer.flush()?;
    
    Ok(())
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

fn run_free_backtest(
    symbol: String,
    source: String,
    days: usize,
    fast: usize,
    slow: usize,
    qty: i64,
    cash: f64,
    _use_volume_profile: bool,
    use_regime_filter: bool,
    param_sweep: bool,
    monte_carlo: bool,
    walk_forward: bool,
    export_trades: Option<String>,
    export_equity: Option<String>,
    export_signals: Option<String>,
    alpaca_key: Option<String>,
    alpaca_secret: Option<String>,
    twelvedata_key: Option<String>,
) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let bars: Vec<Bar> = rt.block_on(async {
        match source.to_lowercase().as_str() {
            "csv" => {
                let path = if std::path::Path::new(&symbol).exists() {
                    symbol.clone()
                } else {
                    format!("data/{}", symbol)
                };
                let csv_source = CsvBarSource::open(&path)?;
                let bars: Vec<Bar> = csv_source.filter_map(Result::ok).collect();
                Ok::<Vec<Bar>, anyhow::Error>(bars)
            }
            "yahoo" => {
                let yahoo_source = market_data::YahooBarSource::fetch(&symbol, days).await?;
                let bars: Vec<Bar> = yahoo_source.collect();
                Ok(bars)
            }
            "alpaca" => {
                let key = alpaca_key.or_else(|| std::env::var("APCA_API_KEY_ID").ok())
                    .ok_or_else(|| anyhow::anyhow!("Missing Alpaca API key"))?;
                let secret = alpaca_secret.or_else(|| std::env::var("APCA_API_SECRET_KEY").ok())
                    .ok_or_else(|| anyhow::anyhow!("Missing Alpaca API secret"))?;
                
                let mut alpaca_source = market_data::AlpacaBarSource::new(key, secret, symbol.clone());
                let end = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
                let start = end - (days as i64) * 24 * 60 * 60 * 1_000_000_000;
                alpaca_source.fetch_bars(start, end, "1Min").await?;
                let bars: Vec<Bar> = alpaca_source.collect();
                Ok(bars)
            }
            "twelvedata" => {
                let key = twelvedata_key.or_else(|| std::env::var("TD_API_KEY").ok())
                    .ok_or_else(|| anyhow::anyhow!("Missing Twelve Data API key"))?;
                
                let mut td_source = market_data::TwelveDataBarSource::new(key, symbol.clone());
                let end = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
                let start = end - (days as i64) * 24 * 60 * 60 * 1_000_000_000;
                td_source.fetch_bars(start, end, "1min", 5000).await?;
                let bars: Vec<Bar> = td_source.collect();
                Ok(bars)
            }
            _ => Err(anyhow::anyhow!("Unknown data source: {}", source)),
        }
    })?;

    if bars.is_empty() {
        return Err(anyhow::anyhow!("No historical bars loaded/fetched. Cannot run backtest."));
    }

    println!("Loaded {} bars for {}", bars.len(), symbol);

    let mut regimes = Vec::new();
    if use_regime_filter || export_signals.is_some() {
        let mut classifier = RegimeClassifier::default_es();
        for bar in &bars {
            regimes.push(classifier.on_bar(bar, None));
        }
    }
    let regimes_arc = std::sync::Arc::new(regimes.clone());

    let meta = InstrumentMeta::es_like();
    let rules_cfg = PropRulesConfig::typical_50k_eval();
    let rules = PropRules::new(rules_cfg);

    let run_backtest_with_params = |fast: usize, slow: usize| -> BacktestReport {
        let inner_strategy = MaCross::new("ma-cross", meta.symbol.clone(), fast, slow, qty);
        let cfg = BacktestConfig::single(meta.clone(), cash, SlippageModel::default());
        
        if use_regime_filter {
            let strategy = RegimeAwareStrategy {
                inner: inner_strategy,
                regimes: regimes_arc.clone(),
                idx: 0,
            };
            let bt = Backtester::new(cfg, strategy, rules.clone());
            bt.run(bars.iter().copied())
        } else {
            let bt = Backtester::new(cfg, inner_strategy, rules.clone());
            bt.run(bars.iter().copied())
        }
    };

    if param_sweep {
        println!("Running Parameter Sweep (Grid Search)...");
        let grid = param_sweep::ParamGrid::new()
            .add("fast", vec![5.0, 10.0, 15.0, 20.0, 25.0, 30.0])
            .add("slow", vec![20.0, 30.0, 40.0, 50.0, 60.0, 80.0, 100.0]);
            
        let backtest_cfg = BacktestConfig::single(meta.clone(), cash, SlippageModel::default());
        
        let strategy_factory = |params: &std::collections::HashMap<String, f64>| -> Option<MaCross> {
            let f = *params.get("fast").unwrap() as usize;
            let s = *params.get("slow").unwrap() as usize;
            if f >= s || f == 0 {
                None
            } else {
                Some(MaCross::new("ma-sweep", meta.symbol.clone(), f, s, qty))
            }
        };
        
        let sweep_cfg = param_sweep::SweepConfig {
            grid,
            backtest_cfg,
            rules: rules.clone(),
            strategy_factory,
            bars: bars.clone(),
        };
        
        let results = param_sweep::run_sweep(sweep_cfg);
        println!("Parameter Sweep Completed. Top 5 Results by Sharpe:");
        let mut sorted_results = results;
        sorted_results.sort_by(|a, b| {
            let a_ret = stats::returns_from_equity(&a.report.equity_curve.iter().map(|(_, e)| *e).collect::<Vec<_>>());
            let b_ret = stats::returns_from_equity(&b.report.equity_curve.iter().map(|(_, e)| *e).collect::<Vec<_>>());
            stats::sharpe(&b_ret).partial_cmp(&stats::sharpe(&a_ret)).unwrap_or(std::cmp::Ordering::Equal)
        });
        
        for (i, res) in sorted_results.iter().take(5).enumerate() {
            let res_ret = stats::returns_from_equity(&res.report.equity_curve.iter().map(|(_, e)| *e).collect::<Vec<_>>());
            let sr = stats::sharpe(&res_ret);
            println!(
                "  {}. Fast={}, Slow={} => Sharpe: {:.3}, Trades: {}, Realized PnL: ${:.2}",
                i + 1,
                res.params.get("fast").unwrap(),
                res.params.get("slow").unwrap(),
                sr,
                res.report.fills,
                res.report.realized_pnl
            );
        }
        return Ok(());
    }

    if walk_forward {
        println!("Running Walk-Forward Purged Cross-Validation (CPCV)...");
        let kfold_cfg = walk_forward::PurgedKFoldConfig {
            n_folds: 5,
            test_folds: 1,
            embargo_bars: 10,
        };
        
        let splits = walk_forward::generate_splits(bars.len(), &kfold_cfg);
        let mut oos_results = Vec::new();
        
        for (split_idx, split) in splits.iter().enumerate() {
            let train_bars = walk_forward::select_bars(&bars, &split.train);
            let test_bars = walk_forward::select_bars(&bars, &split.test);
            
            let inner_strategy = MaCross::new("ma-cross", meta.symbol.clone(), fast, slow, qty);
            let cfg = BacktestConfig::single(meta.clone(), cash, SlippageModel::default());
            let bt = Backtester::new(cfg, inner_strategy, rules.clone());
            let report = bt.run(test_bars.iter().copied());
            
            let oos_eq = report.equity_curve.iter().map(|(_, e)| *e).collect::<Vec<_>>();
            let oos_ret = stats::returns_from_equity(&oos_eq);
            let oos_sr = stats::sharpe(&oos_ret);
            
            oos_results.push(walk_forward::OosSplitResult {
                test_fold_ids: vec![split_idx],
                oos_sharpe: oos_sr,
                oos_total_return: report.realized_pnl / cash,
                train_bars: train_bars.len(),
                test_bars: test_bars.len(),
                embargo_bars: split.embargo_count,
            });
        }
        
        let cpcv_res = walk_forward::CpcvResult::from_splits(kfold_cfg, oos_results);
        println!("Walk-Forward CPCV Results:");
        println!("  Mean OOS Sharpe: {:.3}", cpcv_res.mean_oos_sharpe);
        println!("  Median OOS Sharpe: {:.3}", cpcv_res.median_oos_sharpe);
        println!("  Parameter Stability Score: {:.2}%", cpcv_res.stability_score * 100.0);
        return Ok(());
    }

    let mut report = run_backtest_with_params(fast, slow);
    
    if use_regime_filter || export_signals.is_some() {
        report.regimes = regimes;
    }

    println!("\n{}", serde_json::to_string_pretty(&report)?);
    
    println!("\n{}", "=".repeat(70));
    println!("BACKTEST SUMMARY");
    println!("{}", "=".repeat(70));
    println!("Strategy: MA Crossover (Fast={}, Slow={})", fast, slow);
    println!("Bars Processed: {}", report.bars);
    println!("Signals Generated: {}", report.intents);
    println!("Signals Approved: {}", report.intents_approved);
    println!("Fills: {}", report.fills);
    println!("\nP&L:");
    println!("  Realized: ${:.2}", report.realized_pnl);
    println!("  Unrealized: ${:.2}", report.unrealized_pnl);
    println!("  Total: ${:.2}", report.realized_pnl + report.unrealized_pnl);
    println!("\nRisk:");
    println!("  Max Drawdown: ${:.2}", report.max_drawdown);
    println!("  Peak Equity: ${:.2}", report.peak_equity);
    println!("{}", "=".repeat(70));

    if monte_carlo {
        println!("\nRunning Monte Carlo Robustness Simulation...");
        let mc_cfg = monte_carlo::MonteCarloConfig::default();
        let mc_res = monte_carlo::MonteCarloResults::simulate(&report.trades, cash, mc_cfg);
        println!("Monte Carlo Results ({} runs):", mc_res.config.n_simulations);
        println!("  Mean Simulated Equity: ${:.2}", mc_res.mean_equity);
        println!("  Median Simulated Equity: ${:.2}", mc_res.median_equity);
        println!("  95% Value at Risk (5th percentile): ${:.2}", mc_res.equity_p5);
        println!("  Probability of Positive Return: {:.2}%", mc_res.prob_positive * 100.0);
    }

    if let Some(path) = export_trades {
        backtester::export::export_trades_csv(&report, &path)?;
        println!("Exported trades to {}", path);
    }
    if let Some(path) = export_equity {
        backtester::export::export_equity_curve_csv(&report, &path)?;
        println!("Exported equity curve to {}", path);
    }
    if let Some(path) = export_signals {
        backtester::export::export_signal_log_csv(&report, &path)?;
        println!("Exported signal log to {}", path);
    }

    Ok(())
}

fn run_serve_dashboard(host: String, port: u16) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let server = dashboard::DashboardServer::new(&host, port);
        server.run().await.map_err(|e| anyhow::anyhow!("{}", e))?;
        Ok::<(), anyhow::Error>(())
    })?;
    Ok(())
}
