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

use core_types::{InstrumentMeta, OrderId, StrategyId};
use event_model::{Bar, OrderFilledEvt, OrderSubmittedEvt, RejectReason};
use execution_sim::{BarFillSim, ExecutionSim, SlippageModel};
use prop_rules::{build_flatten_intents, CheckResult, PropRules};
use risk_engine::RiskEngine;
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use strategy_api::{Strategy, StrategyCtx};

/// Top-level backtest configuration.
#[derive(Debug, Clone)]
pub struct BacktestConfig {
    /// Single-instrument MVP: one meta.
    pub instrument: InstrumentMeta,
    /// Starting cash.
    pub starting_cash: f64,
    /// Slippage / commission model.
    pub slippage: SlippageModel,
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
        risk.register(cfg.instrument.clone());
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
    fn flatten_immediate(&mut self, bar: &Bar, report: &mut BacktestReport) {
        let intents = build_flatten_intents(
            bar.ts,
            &self.risk,
            StrategyId::new("__system_flatten__"),
        );
        let half_spread_px = self.cfg.slippage.half_spread_ticks
            * self.cfg.instrument.tick_size.value();
        let commission_per = self.cfg.slippage.commission_per_contract;
        for it in intents {
            // Linear-impact slip in price units.
            let impact = self.cfg.slippage.impact_ticks_per_contract
                * self.cfg.instrument.tick_size.value()
                * it.qty.value() as f64;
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
            if let Some(pos_evt) = self.risk.apply_fill(&fill) {
                self.strategy.on_position_update(&pos_evt);
            }
        }
    }

    /// Run the strategy over `bars`, returning a final report. Caller is
    /// expected to drive a deterministic bar source.
    pub fn run<I: IntoIterator<Item = Bar>>(mut self, bars: I) -> BacktestReport {
        let mut report = BacktestReport::default();
        self.strategy.on_start(&self.cfg.instrument);

        for bar in bars {
            report.bars += 1;

            // -- Step 1. Resolve queued intents against this bar's open ----
            self.fills_buf.clear();
            self.sim.on_bar(&bar, &self.cfg.instrument, &mut self.fills_buf);
            let mut fills = std::mem::take(&mut self.fills_buf);
            for fill in fills.drain(..) {
                Self::record_fill(&mut report, &fill);
                if let Some(pos_evt) = self.risk.apply_fill(&fill) {
                    self.strategy.on_position_update(&pos_evt);
                }
            }
            self.fills_buf = fills;

            // -- Step 2. Mark to bar close, recompute equity / drawdown ----
            let (_pnl, dd) =
                self.risk.mark(bar.ts, &self.cfg.instrument.symbol, bar.close);
            if dd.drawdown > report.max_drawdown {
                report.max_drawdown = dd.drawdown;
            }
            if dd.peak_equity > report.peak_equity {
                report.peak_equity = dd.peak_equity;
            }

            // -- Step 3. Prop-rules notification + emergency flatten ------
            let snap = self.risk.snapshot();
            let obs = self.rules.on_risk_state(snap);
            if obs.violation.is_some() {
                report.prop_violations += 1;
            }
            if obs.kill_switch.is_some() {
                report.kill_switch_fired = true;
            }
            if obs.force_flatten {
                report.forced_flatten = true;
                self.flatten_immediate(&bar, &mut report);
            }

            // -- Step 4. Solicit new intents -------------------------------
            if !self.rules.kill_active() {
                self.intents_buf.clear();
                let ctx = StrategyCtx {
                    ts: bar.ts,
                    meta: &self.cfg.instrument,
                };
                self.strategy.on_bar(&ctx, &bar, &mut self.intents_buf);

                // Swap out the buffer so we can call &mut self methods in
                // the loop body without conflicting borrows.
                let mut pending = std::mem::take(&mut self.intents_buf);
                for intent in pending.drain(..) {
                    report.intents += 1;
                    match self
                        .rules
                        .check_intent(&intent, &self.risk, &self.cfg.instrument)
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
        report
    }
}
