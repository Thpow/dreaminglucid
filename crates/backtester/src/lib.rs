//! Backtest orchestrator.
//!
//! Wires together: bar source -> strategy -> prop-rules gate -> execution sim
//! -> risk engine -> reporting. The hot loop is single-threaded and fully
//! deterministic given the same inputs and seeds.
//!
//! Per-bar order, designed to avoid look-ahead bias:
//!
//! ```text
//! 1. ExecutionSim::on_bar(bar)         // fills *previously queued* intents
//!                                      // against THIS bar's open
//!     └─> RiskEngine::apply_fill -> strategy.on_position_update
//!
//! 2. RiskEngine::mark(bar.close)       // mark-to-market on close
//!     └─> PnLUpdate, DrawdownState
//!
//! 3. PropRules::on_risk_state          // detect breaches of trailing-DD /
//!                                      // daily-loss
//!     └─> if force_flatten: synthesize *immediate* fills at bar.close
//!                                      (with slippage) — no queueing
//!     └─> if violation: count, latch kill switch
//!
//! 4. strategy.on_bar(bar)              // emit new intents
//!     └─> PropRules::check_intent
//!         └─> Approved -> ExecutionSim::submit (fills NEXT bar)
//!         └─> Rejected -> count by category
//! ```
//!
//! Emergency flattens deliberately fill *now* (at bar.close + slippage)
//! because in a real environment the risk system would liquidate at the
//! next available print, and queueing them would let losses widen for a
//! whole extra bar. We document this as a conservative modeling choice.

#![deny(unsafe_code)]
#![warn(missing_docs)]

/// CSV export module for trades, equity curve, and signal logs.
pub mod export;

use core_types::{InstrumentMeta, OrderId, Side, StrategyId};
use event_model::{Bar, OrderFilledEvt, OrderSubmittedEvt, RejectReason};
use execution_sim::{BarFillSim, ExecutionSim, SlippageModel};
use prop_rules::{build_flatten_intents, CheckResult, PropRules};
use risk_engine::RiskEngine;
use serde::{Deserialize, Serialize};
use stats::ClosedTrade;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use strategy_api::{Strategy, StrategyCtx};
use volume_profile::VolumeProfile;
use regime_filter::RegimeSnapshot;

/// Top-level backtest configuration.
#[derive(Debug, Clone)]
pub struct BacktestConfig {
    /// Instruments to trade (multi-symbol support).
    pub instruments: Vec<InstrumentMeta>,
    /// Starting cash.
    pub starting_cash: f64,
    /// Slippage / commission model (same for all instruments).
    pub slippage: SlippageModel,
}

impl BacktestConfig {
    /// Create a single-symbol configuration (convenience helper).
    pub fn single(instrument: InstrumentMeta, starting_cash: f64, slippage: SlippageModel) -> Self {
        Self {
            instruments: vec![instrument],
            starting_cash,
            slippage,
        }
    }

    /// Get the primary instrument (for single-symbol backtests).
    pub fn primary_instrument(&self) -> &InstrumentMeta {
        self.instruments.first().expect("At least one instrument required")
    }
}

/// Per-strategy and account-level statistics produced by a run.
#[derive(Debug, Default, Clone, Serialize)]
pub struct BacktestReport {
    /// Total bars processed.
    pub bars: u64,
    /// Order intents emitted by strategies.
    pub intents: u64,
    /// Intents approved by prop-rules.
    pub intents_approved: u64,
    /// Intents rejected by prop-rules, broken down by reason.
    pub rejects: RejectStats,
    /// Total filled orders.
    pub fills: u64,
    /// Total contracts traded.
    pub contracts_traded: u64,
    /// Final account equity.
    pub final_equity: f64,
    /// Final realized PnL.
    pub realized_pnl: f64,
    /// Final unrealized PnL.
    pub unrealized_pnl: f64,
    /// All-time peak equity during the run.
    pub peak_equity: f64,
    /// Max drawdown (peak - trough) observed during the run.
    pub max_drawdown: f64,
    /// True if the kill switch fired.
    pub kill_switch_fired: bool,
    /// True if a flatten was forced after a violation.
    pub forced_flatten: bool,
    /// Number of recorded prop-rule violations.
    pub prop_violations: u64,
    /// Closed trades (round-trip entry → exit).
    pub trades: Vec<ClosedTrade>,
    /// Equity curve: one sample per bar (timestamp + equity).
    pub equity_curve: Vec<(i64, f64)>,
    /// Volume profile snapshots.
    pub volume_profiles: Vec<VolumeProfileSnapshot>,
    /// Regime snapshots (timeline).
    #[serde(default)]
    pub regimes: Vec<RegimeSnapshot>,
    /// Rolling Sharpe ratio (30-bar window).
    #[serde(default)]
    pub rolling_sharpe: Vec<(i64, f64)>,
    /// Rolling Sortino ratio (30-bar window).
    #[serde(default)]
    pub rolling_sortino: Vec<(i64, f64)>,
}

/// Snapshot of the volume profile at a given point in time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeProfileSnapshot {
    /// Timestamp of the snapshot (nanoseconds since epoch).
    pub ts: i64,
    /// Point of Control price.
    pub poc: f64,
    /// Value Area High.
    pub vah: f64,
    /// Value Area Low.
    pub val: f64,
    /// Volume-Weighted Average Price.
    pub vwap: f64,
}

/// Reject counts by category.
#[derive(Debug, Default, Clone, Serialize)]
pub struct RejectStats {
    /// Invalid intents.
    pub invalid: u64,
    /// Strategy-level risk rejects.
    pub strategy_risk: u64,
    /// Portfolio-level risk rejects.
    pub portfolio_risk: u64,
    /// Prop-firm rule rejects.
    pub prop_firm_rule: u64,
    /// Session-closed rejects.
    pub session_closed: u64,
    /// Kill-switch active rejects.
    pub kill_switch_active: u64,
}

impl RejectStats {
    fn count(&mut self, r: &RejectReason) {
        match r {
            RejectReason::InvalidIntent => self.invalid += 1,
            RejectReason::StrategyRisk => self.strategy_risk += 1,
            RejectReason::PortfolioRisk => self.portfolio_risk += 1,
            RejectReason::PropFirmRule => self.prop_firm_rule += 1,
            RejectReason::SessionClosed => self.session_closed += 1,
            RejectReason::KillSwitchActive => self.kill_switch_active += 1,
        }
    }
}

/// Tracks open positions and produces closed trades when positions are flattened.
struct TradeTracker {
    /// Per-symbol open position state: (entry_ts, entry_px, qty, side_sign, entry_bar_idx, peak_unreal, trough_unreal).
    open: HashMap<String, (i64, f64, i64, i8, u64, f64, f64)>,
    /// Closed trades.
    closed: Vec<ClosedTrade>,
    /// Current bar index (for bars_held calculation).
    bar_idx: u64,
    /// Instrument multiplier (for PnL calculation).
    multiplier: f64,
}

impl TradeTracker {
    fn new(multiplier: f64) -> Self {
        Self {
            open: HashMap::new(),
            closed: Vec::new(),
            bar_idx: 0,
            multiplier,
        }
    }

    fn on_bar_start(&mut self) {
        self.bar_idx += 1;
    }

    /// Update MFE/MAE for open positions based on current bar prices.
    fn update_excursions(&mut self, symbol: &str, high: f64, low: f64) {
        if let Some((_, entry_px, qty, side_sign, _, peak, trough)) = self.open.get_mut(symbol) {
            let sign = *side_sign as f64;
            let q = *qty as f64;
            // Unrealized at high and low.
            let unreal_high = sign * (high - *entry_px) * q * self.multiplier;
            let unreal_low = sign * (low - *entry_px) * q * self.multiplier;
            if unreal_high > *peak {
                *peak = unreal_high;
            }
            if unreal_low < *trough {
                *trough = unreal_low;
            }
        }
    }

    fn on_fill(&mut self, fill: &OrderFilledEvt) {
        let symbol = fill.symbol.as_str().to_string();
        let side_sign: i8 = match fill.side {
            Side::Buy => 1,
            Side::Sell => -1,
        };
        let qty = fill.fill_qty.value();
        let px = fill.fill_price.value();
        let ts = fill.ts.nanos();

        match self.open.get_mut(&symbol) {
            None => {
                // Opening a new position.
                self.open.insert(
                    symbol,
                    (ts, px, qty, side_sign, self.bar_idx, 0.0, 0.0),
                );
            }
            Some((entry_ts, entry_px, open_qty, open_side, entry_bar, peak, trough)) => {
                if side_sign == *open_side {
                    // Adding to position: update average entry price.
                    let total_qty = *open_qty + qty;
                    *entry_px = (*entry_px * *open_qty as f64 + px * qty as f64) / total_qty as f64;
                    *open_qty = total_qty;
                } else {
                    // Reducing or flipping position.
                    let close_qty = qty.min(*open_qty);
                    let sign = *open_side as f64;
                    let pnl = sign * (px - *entry_px) * close_qty as f64 * self.multiplier - fill.commission;
                    let mfe = peak.max(0.0);
                    let mae = (-*trough).max(0.0);
                    let bars_held = (self.bar_idx - *entry_bar) as u32;

                    self.closed.push(ClosedTrade {
                        entry_ts_ns: *entry_ts,
                        exit_ts_ns: ts,
                        symbol: symbol.clone(),
                        side_sign: *open_side,
                        qty: close_qty,
                        entry_price: *entry_px,
                        exit_price: px,
                        pnl,
                        mfe,
                        mae,
                        bars_held,
                    });

                    if qty > *open_qty {
                        // Flip: close old, open new in opposite direction.
                        let new_qty = qty - *open_qty;
                        self.open.insert(
                            symbol,
                            (ts, px, new_qty, side_sign, self.bar_idx, 0.0, 0.0),
                        );
                    } else if qty == *open_qty {
                        // Fully closed.
                        self.open.remove(&symbol);
                    } else {
                        // Partial close: reduce qty.
                        *open_qty -= close_qty;
                        // Reset MFE/MAE for the remaining position.
                        *peak = 0.0;
                        *trough = 0.0;
                    }
                }
            }
        }
    }

    fn take_trades(self) -> Vec<ClosedTrade> {
        self.closed
    }
}

/// Backtest orchestrator.
pub struct Backtester<S: Strategy> {
    cfg: BacktestConfig,
    strategy: S,
    risk: RiskEngine,
    rules: PropRules,
    sim: BarFillSim,
    order_id_counter: AtomicU64,
    // Reused buffers to avoid per-bar allocations on the hot path.
    intents_buf: Vec<event_model::OrderIntent>,
    fills_buf: Vec<OrderFilledEvt>,
}

impl<S: Strategy> Backtester<S> {
    /// Construct with a configured strategy and rules engine.
    pub fn new(cfg: BacktestConfig, strategy: S, rules: PropRules) -> Self {
        let mut risk = RiskEngine::new(cfg.starting_cash);
        for instrument in &cfg.instruments {
            risk.register(instrument.clone());
        }
        let sim = BarFillSim::new(cfg.slippage);
        Self {
            cfg,
            strategy,
            risk,
            rules,
            sim,
            order_id_counter: AtomicU64::new(0),
            intents_buf: Vec::with_capacity(8),
            fills_buf: Vec::with_capacity(8),
        }
    }

    fn next_order_id(&self) -> OrderId {
        OrderId(self.order_id_counter.fetch_add(1, Ordering::Relaxed) + 1)
    }

    fn record_fill(report: &mut BacktestReport, fill: &OrderFilledEvt) {
        report.fills += 1;
        report.contracts_traded += fill.fill_qty.value() as u64;
    }

    /// Synthesize fills *now* (at bar close, with slippage) for every open
    /// position. Used by the emergency-flatten path so losses are bounded
    /// to the bar that triggered the breach.
    fn flatten_immediate(&mut self, bar: &Bar, report: &mut BacktestReport, tracker: &mut TradeTracker) {
        let intents = build_flatten_intents(
            bar.ts,
            &self.risk,
            StrategyId::new("__system_flatten__"),
        );

        // Get tick size from the instrument matching the symbol in the intent.
        let get_tick_size = |symbol: &str| -> f64 {
            self.cfg
                .instruments
                .iter()
                .find(|inst| inst.symbol.as_str() == symbol)
                .map(|inst| inst.tick_size.value())
                .unwrap_or(0.01)
        };

        let commission_per = self.cfg.slippage.commission_per_contract;
        for it in intents {
            let tick_size = get_tick_size(it.symbol.as_str());
            let half_spread_px = self.cfg.slippage.half_spread_ticks * tick_size;
            // Linear-impact slip in price units.
            let impact = self.cfg.slippage.impact_ticks_per_contract * tick_size * it.qty.value() as f64;
            let slip = half_spread_px + impact;
            let px = match it.side {
                core_types::Side::Buy => bar.close.value() + slip,
                core_types::Side::Sell => bar.close.value() - slip,
            };
            let fill = OrderFilledEvt {
                ts: bar.ts,
                order_id: self.next_order_id(),
                symbol: it.symbol.clone(),
                side: it.side,
                fill_qty: it.qty,
                fill_price: core_types::Price::new(px),
                commission: commission_per * it.qty.value() as f64,
            };
            Self::record_fill(report, &fill);
            tracker.on_fill(&fill);
            if let Some(pos_evt) = self.risk.apply_fill(&fill) {
                self.strategy.on_position_update(&pos_evt);
            }
        }
    }

    /// Run the strategy over `bars`, returning a final report. Caller is
    /// expected to drive a deterministic bar source.
    pub fn run<I: IntoIterator<Item = Bar>>(mut self, bars: I) -> BacktestReport {
        let mut report = BacktestReport::default();
        let primary = self.cfg.primary_instrument().clone();
        let mut tracker = TradeTracker::new(primary.multiplier);
        self.strategy.on_start(&primary);

        let mut vp = VolumeProfile::new(primary.tick_size.value());
        let mut current_session_day = -1;

        for bar in bars {
            report.bars += 1;
            tracker.on_bar_start();

            // Session tracking for volume profile
            let day = bar.ts.nanos() / 86_400_000_000_000;
            if current_session_day == -1 {
                current_session_day = day;
            } else if day != current_session_day {
                // End of session, capture snapshot
                if let Some(va) = vp.value_area(0.70) {
                    report.volume_profiles.push(VolumeProfileSnapshot {
                        ts: bar.ts.nanos(),
                        poc: va.poc,
                        vah: va.vah,
                        val: va.val,
                        vwap: vp.vwap().unwrap_or(0.0),
                    });
                }
                // Reset profile for new session
                vp = VolumeProfile::new(primary.tick_size.value());
                current_session_day = day;
            }

            vp.add_bar(&bar);
            let va = vp.value_area(0.70);

            // -- Step 1. Resolve queued intents against this bar's open ----
            self.fills_buf.clear();
            self.sim.on_bar(&bar, &primary, &mut self.fills_buf);
            let mut fills = std::mem::take(&mut self.fills_buf);
            for fill in fills.drain(..) {
                Self::record_fill(&mut report, &fill);
                tracker.on_fill(&fill);
                if let Some(pos_evt) = self.risk.apply_fill(&fill) {
                    self.strategy.on_position_update(&pos_evt);
                }
            }
            self.fills_buf = fills;

            // -- Step 2. Mark to bar close, recompute equity / drawdown ----
            let (_pnl, dd) =
                self.risk.mark(bar.ts, &primary.symbol, bar.close);
            if dd.drawdown > report.max_drawdown {
                report.max_drawdown = dd.drawdown;
            }
            if dd.peak_equity > report.peak_equity {
                report.peak_equity = dd.peak_equity;
            }

            // Update MFE/MAE for open positions.
            tracker.update_excursions(
                primary.symbol.as_str(),
                bar.high.value(),
                bar.low.value(),
            );

            // Capture equity curve snapshot.
            let snap = self.risk.snapshot();
            report.equity_curve.push((snap.ts.nanos(), snap.equity));

            // -- Step 3. Prop-rules notification + emergency flatten ------
            let obs = self.rules.on_risk_state(snap);
            if obs.violation.is_some() {
                report.prop_violations += 1;
            }
            if obs.kill_switch.is_some() {
                report.kill_switch_fired = true;
            }
            if obs.force_flatten {
                report.forced_flatten = true;
                self.flatten_immediate(&bar, &mut report, &mut tracker);
            }

            // -- Step 4. Solicit new intents -------------------------------
            if !self.rules.kill_active() {
                self.intents_buf.clear();
                let ctx = StrategyCtx {
                    ts: bar.ts,
                    meta: &primary,
                    poc: va.as_ref().map(|v| v.poc),
                    vah: va.as_ref().map(|v| v.vah),
                    val: va.as_ref().map(|v| v.val),
                    vwap: vp.vwap(),
                };
                self.strategy.on_bar(&ctx, &bar, &mut self.intents_buf);

                // Swap out the buffer so we can call &mut self methods in
                // the loop body without conflicting borrows.
                let mut pending = std::mem::take(&mut self.intents_buf);
                for intent in pending.drain(..) {
                    report.intents += 1;
                    match self
                        .rules
                        .check_intent(&intent, &self.risk, &primary)
                    {
                        CheckResult::Approved => {
                            report.intents_approved += 1;
                            let oid = self.next_order_id();
                            self.sim.submit(OrderSubmittedEvt {
                                ts: intent.ts,
                                order_id: oid,
                                strategy: intent.strategy.clone(),
                                symbol: intent.symbol.clone(),
                                side: intent.side,
                                qty: intent.qty,
                                order_type: intent.order_type,
                            });
                        }
                        CheckResult::Rejected { reason, detail } => {
                            report.rejects.count(&reason);
                            tracing::debug!(
                                strategy = %intent.strategy,
                                ?reason,
                                %detail,
                                "intent rejected"
                            );
                        }
                    }
                }
                // Return the (now-empty) allocation back to self for reuse.
                self.intents_buf = pending;
            }
        }

        // 5. Final state.
        let snap = self.risk.snapshot();
        report.final_equity = snap.equity;
        report.realized_pnl = snap.realized;
        report.unrealized_pnl = snap.unrealized;
        if snap.peak_equity > report.peak_equity {
            report.peak_equity = snap.peak_equity;
        }
        if snap.drawdown > report.max_drawdown {
            report.max_drawdown = snap.drawdown;
        }

        // Capture final volume profile snapshot if there is one
        if let Some(va) = vp.value_area(0.70) {
            report.volume_profiles.push(VolumeProfileSnapshot {
                ts: snap.ts.nanos(),
                poc: va.poc,
                vah: va.vah,
                val: va.val,
                vwap: vp.vwap().unwrap_or(0.0),
            });
        }

        // Capture closed trades.
        report.trades = tracker.take_trades();

        // Calculate rolling Sharpe and Sortino (30-bar window)
        let equity_vals: Vec<f64> = report.equity_curve.iter().map(|(_, eq)| *eq).collect();
        let returns = stats::returns_from_equity(&equity_vals);
        let window_size = 30;
        
        if returns.len() >= window_size {
            for i in window_size..=returns.len() {
                let window = &returns[i - window_size..i];
                let ts = report.equity_curve[i].0;
                let r_sharpe = stats::sharpe(window);
                let r_sortino = stats::sortino(window);
                report.rolling_sharpe.push((ts, r_sharpe));
                report.rolling_sortino.push((ts, r_sortino));
            }
        }

        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{InstrumentMeta, Price, Qty, Side, Symbol, TickSize, Ts};
    use event_model::{Bar, OrderIntent, OrderType};
    use prop_rules::PropRules;
    use strategy_api::{Strategy, StrategyCtx};

    struct SimpleStrategy {
        entered: bool,
        id: StrategyId,
    }

    impl Strategy for SimpleStrategy {
        fn id(&self) -> &StrategyId {
            &self.id
        }

        fn on_start(&mut self, _meta: &InstrumentMeta) {}

        fn on_bar(&mut self, ctx: &StrategyCtx, bar: &Bar, out: &mut Vec<OrderIntent>) {
            // Enter long on first bar, exit on second bar.
            if !self.entered {
                out.push(OrderIntent {
                    ts: ctx.ts,
                    strategy: self.id.clone(),
                    symbol: ctx.meta.symbol.clone(),
                    side: Side::Buy,
                    qty: Qty::new(1),
                    order_type: OrderType::Market,
                    client_tag: "test-entry".to_string(),
                });
                self.entered = true;
            } else if bar.close.value() > 4500.0 {
                out.push(OrderIntent {
                    ts: ctx.ts,
                    strategy: self.id.clone(),
                    symbol: ctx.meta.symbol.clone(),
                    side: Side::Sell,
                    qty: Qty::new(1),
                    order_type: OrderType::Market,
                    client_tag: "test-exit".to_string(),
                });
            }
        }

        fn on_position_update(&mut self, _evt: &event_model::PositionUpdateEvt) {}
    }

    #[test]
    fn trade_log_and_equity_curve_captured() {
        let meta = InstrumentMeta {
            symbol: Symbol::new("ES"),
            contract_month: None,
            tick_size: TickSize::new(0.25),
            tick_value: 12.5,
            multiplier: 50.0,
            session: core_types::SessionWindow::always_open(),
            max_contracts: Qty::new(10),
        };

        let cfg = BacktestConfig::single(
            meta.clone(),
            100_000.0,
            execution_sim::SlippageModel {
                half_spread_ticks: 1.0,
                impact_ticks_per_contract: 0.1,
                commission_per_contract: 2.5,
            },
        );

        let rules = PropRules::new(prop_rules::PropRulesConfig::typical_50k_eval());
        let strategy = SimpleStrategy {
            entered: false,
            id: StrategyId::new("test"),
        };
        let backtester = Backtester::new(cfg, strategy, rules);

        let bars = vec![
            Bar {
                ts: Ts::from_nanos(1000),
                duration_ns: 1000,
                open: Price::new(4500.0),
                high: Price::new(4510.0),
                low: Price::new(4495.0),
                close: Price::new(4505.0),
                volume: 1000,
            },
            Bar {
                ts: Ts::from_nanos(2000),
                duration_ns: 1000,
                open: Price::new(4505.0),
                high: Price::new(4520.0),
                low: Price::new(4500.0),
                close: Price::new(4515.0),
                volume: 1200,
            },
            Bar {
                ts: Ts::from_nanos(3000),
                duration_ns: 1000,
                open: Price::new(4515.0),
                high: Price::new(4525.0),
                low: Price::new(4510.0),
                close: Price::new(4520.0),
                volume: 1100,
            },
        ];

        let report = backtester.run(bars);

        // Verify equity curve captured.
        assert_eq!(report.equity_curve.len(), 3);
        assert_eq!(report.equity_curve[0].0, 1000);
        assert_eq!(report.equity_curve[1].0, 2000);
        assert_eq!(report.equity_curve[2].0, 3000);

        // Verify trade log captured.
        assert_eq!(report.trades.len(), 1);
        let trade = &report.trades[0];
        assert_eq!(trade.symbol, "ES");
        assert_eq!(trade.side_sign, 1); // Long
        assert_eq!(trade.qty, 1);
        assert_eq!(trade.bars_held, 1);
        assert!(trade.pnl > 0.0); // Profitable trade
        assert!(trade.mfe >= 0.0);
        assert!(trade.mae >= 0.0);
    }
}
