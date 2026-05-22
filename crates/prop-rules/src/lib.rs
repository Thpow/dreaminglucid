//! Prop-firm constraint engine.
//!
//! This is treated as a first-class safety system, not a courtesy check. The
//! engine is deliberately simple at MVP scope but the *interface* is what
//! production code will continue to use:
//!
//! 1. A `PropRules` value owns configuration and runtime state.
//! 2. `check_intent` is the pre-trade gate. It is `&mut self` because some
//!    rules update soft state (e.g. trade counters) on observation, but it
//!    must be cheap and side-effect-free w.r.t. risk state.
//! 3. `on_drawdown_state` and `on_fill` are notification hooks the runtime
//!    calls so the engine can flip the kill switch when warranted.
//!
//! Design notes:
//!
//! * The engine fails *closed*. If a rule cannot be evaluated (e.g. because
//!   the instrument is not registered), the intent is rejected.
//! * The trailing-drawdown floor is a *high-watermark* drawdown limit: the
//!   floor rises with peak equity until the configured `trailing_lock_at`
//!   profit threshold is reached, then locks at a fixed value. This matches
//!   the most common funded-account rules; *do not* assume your specific
//!   prop firm uses the same definition — verify before live trading.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{InstrumentMeta, Qty, Side, Symbol, Ts};
use event_model::{
    KillSwitchEvt, OrderIntent, OrderType, PropRuleViolationEvt, RejectReason,
};
use risk_engine::{RiskEngine, RiskSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Result of a pre-trade check.
#[derive(Debug, Clone, PartialEq)]
pub enum CheckResult {
    /// Intent is approved.
    Approved,
    /// Intent is rejected.
    Rejected {
        /// Reject category.
        reason: RejectReason,
        /// Human-readable detail.
        detail: String,
    },
}

/// Hooks the runtime feeds back into the engine after each fill / mark.
#[derive(Debug, Default, Clone)]
pub struct PostObservation {
    /// True if a violation occurred and any open positions should be flattened.
    pub force_flatten: bool,
    /// Optional kill-switch event to publish.
    pub kill_switch: Option<KillSwitchEvt>,
    /// Recorded violation, if any.
    pub violation: Option<PropRuleViolationEvt>,
}

/// User-configurable prop-firm rule set.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropRulesConfig {
    /// Starting account balance in instrument currency.
    pub starting_balance: f64,
    /// Maximum allowed loss in a single trading day (USD).
    pub daily_loss_limit: f64,
    /// Trailing drawdown amount (USD). The floor is `peak_equity - trailing_drawdown`,
    /// capped at `starting_balance + trailing_lock_at` once that profit is realized.
    pub trailing_drawdown: f64,
    /// Profit at which the trailing floor "locks" at starting_balance level.
    /// Set to `f64::INFINITY` to disable locking.
    pub trailing_lock_at: f64,
    /// Maximum total absolute contracts across all instruments.
    pub max_total_contracts: i64,
    /// Per-symbol contract caps. Missing symbols use the instrument metadata cap.
    pub per_symbol_caps: HashMap<Symbol, i64>,
    /// Maximum order intents per trading day (anti-overtrading).
    pub max_orders_per_day: u64,
    /// If true, reject any new entry intents while the kill switch is active.
    /// Liquidations are still allowed when force_flatten is true.
    pub fail_closed_on_kill: bool,
    /// Minimum consistency percentage (e.g., 0.40 for 40% consistency rule).
    /// Consistency = (winning days / total trading days) over evaluation period.
    pub min_consistency_pct: f64,
    /// Number of profitable days required for payout eligibility.
    pub profit_days_required: i64,
}

impl PropRulesConfig {
    /// A typical $50k evaluation-account configuration. *This is illustrative
    /// only* — verify against your specific prop firm's rule book.
    pub fn typical_50k_eval() -> Self {
        Self {
            starting_balance: 50_000.0,
            daily_loss_limit: 1_000.0,
            trailing_drawdown: 2_000.0,
            trailing_lock_at: 2_000.0, // floor locks at +$2k profit
            max_total_contracts: 10,
            per_symbol_caps: HashMap::new(),
            max_orders_per_day: 200,
            fail_closed_on_kill: true,
            min_consistency_pct: 0.40, // 40% consistency rule
            profit_days_required: 3, // 3 profitable days for payout
        }
    }

    /// Tradovate $25k evaluation configuration for Lucid Trading.
    ///
    /// **Eval rules (combined eval + live active):**
    /// - Max position: 2 mini (ES/NQ) or 20 micro contracts
    /// - Daily loss limit: $1,500
    /// - Trailing max drawdown (EOD): $1,500 from peak
    /// - 40% consistency rule: no single day > 40% of total profit
    /// - 3 profitable days required for payout eligibility
    pub fn tradovate_25k_eval() -> Self {
        let mut per_symbol_caps = HashMap::new();
        // 2 mini = 20 micro equivalents per symbol
        per_symbol_caps.insert(core_types::Symbol("ES".to_string()), 20);
        per_symbol_caps.insert(core_types::Symbol("NQ".to_string()), 20);
        per_symbol_caps.insert(core_types::Symbol("CL".to_string()), 20);
        per_symbol_caps.insert(core_types::Symbol("GC".to_string()), 20);
        per_symbol_caps.insert(core_types::Symbol("YM".to_string()), 20);
        per_symbol_caps.insert(core_types::Symbol("RTY".to_string()), 20);

        Self {
            starting_balance: 25_000.0,
            daily_loss_limit: 1_500.0,
            trailing_drawdown: 1_500.0,
            trailing_lock_at: 1_500.0,
            max_total_contracts: 20,
            per_symbol_caps,
            max_orders_per_day: 200,
            fail_closed_on_kill: true,
            min_consistency_pct: 0.40,
            profit_days_required: 3,
        }
    }
}

/// Prop-firm constraint engine.
#[derive(Debug, Clone)]
pub struct PropRules {
    cfg: PropRulesConfig,
    /// Equity at the start of the current trading day.
    day_start_equity: f64,
    /// Day-of-year currently being tracked (UTC).
    current_day: i64,
    /// Trade-intent count in the current day.
    orders_today: u64,
    /// Trailing floor in USD (absolute equity floor).
    trailing_floor: f64,
    /// Whether the floor has locked at starting_balance.
    floor_locked: bool,
    /// Latched kill-switch state. Once true, stays true until external reset.
    kill_active: bool,
    /// Total trading days tracked (for consistency calculation).
    pub(crate) total_trading_days: i64,
    /// Number of profitable trading days (for payout eligibility).
    pub(crate) profitable_days: i64,
}

impl PropRules {
    /// Construct a new engine with the given configuration.
    pub fn new(cfg: PropRulesConfig) -> Self {
        let trailing_floor = cfg.starting_balance - cfg.trailing_drawdown;
        let day_start_equity = cfg.starting_balance;
        Self {
            cfg,
            day_start_equity,
            current_day: i64::MIN,
            orders_today: 0,
            trailing_floor,
            floor_locked: false,
            kill_active: false,
            total_trading_days: 0,
            profitable_days: 0,
        }
    }

    /// Borrow the active configuration.
    pub fn config(&self) -> &PropRulesConfig {
        &self.cfg
    }

    /// Trailing equity floor currently being enforced.
    pub fn trailing_floor(&self) -> f64 {
        self.trailing_floor
    }

    /// True if the kill switch has fired in this run.
    pub fn kill_active(&self) -> bool {
        self.kill_active
    }

    /// Current consistency percentage (winning days / total trading days).
    pub fn consistency_pct(&self) -> f64 {
        if self.total_trading_days == 0 {
            0.0
        } else {
            self.profitable_days as f64 / self.total_trading_days as f64
        }
    }

    /// Number of profitable trading days tracked.
    pub fn profitable_days(&self) -> i64 {
        self.profitable_days
    }

    /// Total trading days tracked.
    pub fn total_trading_days(&self) -> i64 {
        self.total_trading_days
    }

    /// Check if payout eligibility requirements are met.
    pub fn payout_eligible(&self) -> bool {
        let consistency_met = self.consistency_pct() >= self.cfg.min_consistency_pct;
        let profit_days_met = self.profitable_days >= self.cfg.profit_days_required;
        consistency_met && profit_days_met
    }

    fn day_of(ts: Ts) -> i64 {
        ts.nanos().div_euclid(86_400 * 1_000_000_000)
    }

    fn maybe_roll_day(&mut self, ts: Ts, equity: f64) {
        let d = Self::day_of(ts);
        if d != self.current_day {
            // Track previous day's profitability before rolling
            if self.current_day != i64::MIN {
                self.total_trading_days += 1;
                let day_pnl = equity - self.day_start_equity;
                if day_pnl > 0.0 {
                    self.profitable_days += 1;
                }
            }
            self.current_day = d;
            self.day_start_equity = equity;
            self.orders_today = 0;
        }
    }

    /// Pre-trade check: `&mut self` because we increment per-day counters.
    pub fn check_intent(
        &mut self,
        intent: &OrderIntent,
        risk: &RiskEngine,
        meta: &InstrumentMeta,
    ) -> CheckResult {
        let snap = risk.snapshot();
        self.maybe_roll_day(intent.ts, snap.equity);

        // 0. Kill switch fail-closed.
        if self.kill_active && self.cfg.fail_closed_on_kill {
            return CheckResult::Rejected {
                reason: RejectReason::KillSwitchActive,
                detail: "kill switch active; rejecting new intents".into(),
            };
        }

        // 1. Intent sanity.
        if intent.qty.value() <= 0 {
            return CheckResult::Rejected {
                reason: RejectReason::InvalidIntent,
                detail: format!("non-positive qty: {}", intent.qty),
            };
        }
        if let OrderType::Limit { price } = intent.order_type {
            if !price.value().is_finite() || price.value() <= 0.0 {
                return CheckResult::Rejected {
                    reason: RejectReason::InvalidIntent,
                    detail: "limit price must be finite and > 0".into(),
                };
            }
        }

        // 2. Session check.
        if !meta.session.contains(intent.ts) {
            return CheckResult::Rejected {
                reason: RejectReason::SessionClosed,
                detail: format!("{} session closed at {}", meta.symbol, intent.ts),
            };
        }

        // 3. Anti-overtrading.
        if self.orders_today >= self.cfg.max_orders_per_day {
            return CheckResult::Rejected {
                reason: RejectReason::PortfolioRisk,
                detail: format!(
                    "order count {} exceeds daily cap {}",
                    self.orders_today, self.cfg.max_orders_per_day
                ),
            };
        }

        // 4. Position-size caps.
        let symbol_cap = self
            .cfg
            .per_symbol_caps
            .get(&intent.symbol)
            .copied()
            .unwrap_or_else(|| meta.max_contracts.value());
        let cur = risk
            .position(&intent.symbol)
            .map(|p| p.net_qty.value())
            .unwrap_or(0);
        let signed = intent.qty.value() * intent.side.sign();
        let projected = cur + signed;
        if projected.abs() > symbol_cap {
            return CheckResult::Rejected {
                reason: RejectReason::PortfolioRisk,
                detail: format!(
                    "{} projected {} contracts exceeds cap {}",
                    intent.symbol, projected, symbol_cap
                ),
            };
        }

        // 5. Aggregate-contracts cap.
        // Estimate aggregate after intent: replace |cur| with |projected| for this symbol.
        let aggregate_other = risk.total_abs_contracts() - cur.abs();
        let aggregate_after = aggregate_other + projected.abs();
        if aggregate_after > self.cfg.max_total_contracts {
            return CheckResult::Rejected {
                reason: RejectReason::PortfolioRisk,
                detail: format!(
                    "aggregate {} contracts exceeds cap {}",
                    aggregate_after, self.cfg.max_total_contracts
                ),
            };
        }

        // 6. Daily-loss precheck. We do not let strategies *open* if already
        // at the daily floor, even if the next trade is theoretically a winner.
        let day_pnl = snap.equity - self.day_start_equity;
        if day_pnl <= -self.cfg.daily_loss_limit {
            return CheckResult::Rejected {
                reason: RejectReason::PropFirmRule,
                detail: format!(
                    "daily PnL {:.2} <= -{:.2} limit",
                    day_pnl, self.cfg.daily_loss_limit
                ),
            };
        }

        // 7. Trailing-drawdown precheck.
        if snap.equity <= self.trailing_floor {
            return CheckResult::Rejected {
                reason: RejectReason::PropFirmRule,
                detail: format!(
                    "equity {:.2} at/below trailing floor {:.2}",
                    snap.equity, self.trailing_floor
                ),
            };
        }

        self.orders_today += 1;
        CheckResult::Approved
    }

    /// Update the trailing floor and re-check rules after risk state changes.
    /// Called after every fill / mark.
    pub fn on_risk_state(&mut self, snap: RiskSnapshot) -> PostObservation {
        let mut obs = PostObservation::default();
        self.maybe_roll_day(snap.ts, snap.equity);

        // Trailing floor: rises with peak until lock-at, then locks at starting balance.
        if !self.floor_locked {
            let proposed = (snap.peak_equity - self.cfg.trailing_drawdown)
                .min(self.cfg.starting_balance);
            if proposed > self.trailing_floor {
                self.trailing_floor = proposed;
            }
            if snap.peak_equity >= self.cfg.starting_balance + self.cfg.trailing_lock_at {
                self.trailing_floor = self.cfg.starting_balance;
                self.floor_locked = true;
            }
        }

        // Trailing-drawdown breach.
        if snap.equity <= self.trailing_floor {
            self.kill_active = true;
            obs.force_flatten = true;
            obs.violation = Some(PropRuleViolationEvt {
                ts: snap.ts,
                rule: "trailing_drawdown".into(),
                detail: format!(
                    "equity {:.2} <= trailing floor {:.2}",
                    snap.equity, self.trailing_floor
                ),
                flattened: true,
            });
            obs.kill_switch = Some(KillSwitchEvt {
                ts: snap.ts,
                scope: "account".into(),
                reason: "trailing_drawdown".into(),
            });
            return obs;
        }

        // Daily-loss breach.
        let day_pnl = snap.equity - self.day_start_equity;
        if day_pnl <= -self.cfg.daily_loss_limit {
            self.kill_active = true;
            obs.force_flatten = true;
            obs.violation = Some(PropRuleViolationEvt {
                ts: snap.ts,
                rule: "daily_loss".into(),
                detail: format!(
                    "day PnL {:.2} <= -{:.2}",
                    day_pnl, self.cfg.daily_loss_limit
                ),
                flattened: true,
            });
            obs.kill_switch = Some(KillSwitchEvt {
                ts: snap.ts,
                scope: "account".into(),
                reason: "daily_loss".into(),
            });
            return obs;
        }

        obs
    }
}

/// Helper that builds a flatten-everything intent batch. The runtime sends
/// these around the prop-rules gate when a violation forced a flatten.
pub fn build_flatten_intents(
    ts: Ts,
    risk: &RiskEngine,
    strategy: core_types::StrategyId,
) -> Vec<OrderIntent> {
    let mut out = Vec::new();
    for sym in risk_positions(risk) {
        if let Some(pos) = risk.position(&sym) {
            if pos.net_qty == Qty::ZERO {
                continue;
            }
            let side = if pos.net_qty.is_long() {
                Side::Sell
            } else {
                Side::Buy
            };
            out.push(OrderIntent {
                ts,
                strategy: strategy.clone(),
                symbol: sym,
                side,
                qty: pos.net_qty.abs(),
                order_type: OrderType::Market,
                client_tag: "emergency_flatten".into(),
            });
        }
    }
    out
}

fn risk_positions(risk: &RiskEngine) -> Vec<Symbol> {
    // Risk engine does not expose its symbol set publicly to keep its surface
    // small. We snapshot via total_abs_contracts and then ask for known
    // positions one at a time. For the MVP we keep this helper here and
    // expose a small accessor in `RiskEngine`.
    risk.symbols()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{InstrumentMeta, Price, Qty, Side, StrategyId, Ts};
    use event_model::{OrderFilledEvt, OrderType};

    fn intent(ts: i64, side: Side, qty: i64, sym: &Symbol) -> OrderIntent {
        OrderIntent {
            ts: Ts::from_nanos(ts),
            strategy: StrategyId::new("t"),
            symbol: sym.clone(),
            side,
            qty: Qty::new(qty),
            order_type: OrderType::Market,
            client_tag: "t".into(),
        }
    }

    #[test]
    fn rejects_when_position_cap_exceeded() {
        let meta = InstrumentMeta::es_like();
        let mut risk = RiskEngine::new(50_000.0);
        risk.register(meta.clone());

        // Build rules with a tight cap of 5.
        let mut cfg = PropRulesConfig::typical_50k_eval();
        cfg.per_symbol_caps.insert(meta.symbol.clone(), 5);
        cfg.max_total_contracts = 100;
        let mut rules = PropRules::new(cfg);

        let r = rules.check_intent(&intent(1, Side::Buy, 6, &meta.symbol), &risk, &meta);
        assert!(matches!(r, CheckResult::Rejected { reason: RejectReason::PortfolioRisk, .. }));
    }

    #[test]
    fn tradovate_25k_eval_config_is_correct() {
        let cfg = PropRulesConfig::tradovate_25k_eval();
        assert_eq!(cfg.starting_balance, 25_000.0);
        assert_eq!(cfg.daily_loss_limit, 1_500.0);
        assert_eq!(cfg.trailing_drawdown, 1_500.0);
        assert_eq!(cfg.max_total_contracts, 20);
        assert_eq!(cfg.min_consistency_pct, 0.40);
        assert_eq!(cfg.profit_days_required, 3);
        // ES should be capped at 20 micro
        assert_eq!(cfg.per_symbol_caps.get(&Symbol("ES".to_string())), Some(&20));
    }

    #[test]
    fn payout_eligibility_requires_consistency_and_days() {
        let cfg = PropRulesConfig::tradovate_25k_eval();
        let mut rules = PropRules::new(cfg);
        // Initially not eligible
        assert!(!rules.payout_eligible());
        // Simulate 3 profitable days out of 5 total (60% consistency)
        rules.total_trading_days = 5;
        rules.profitable_days = 3;
        assert!(rules.payout_eligible());
        // Below consistency (1 out of 5 = 20%)
        rules.profitable_days = 1;
        assert!(!rules.payout_eligible());
    }

    #[test]
    fn trailing_drawdown_fires_kill_switch() {
        let meta = InstrumentMeta::es_like();
        let mut risk = RiskEngine::new(50_000.0);
        risk.register(meta.clone());
        let cfg = PropRulesConfig::typical_50k_eval();
        let mut rules = PropRules::new(cfg);

        // Long 1; mark price down enough to breach trailing floor.
        risk.apply_fill(&OrderFilledEvt {
            ts: Ts::from_nanos(1),
            order_id: core_types::OrderId(1),
            symbol: meta.symbol.clone(),
            side: Side::Buy,
            fill_qty: Qty::new(1),
            fill_price: Price::new(4500.0),
            commission: 0.0,
        });
        // -50 points = -2500 USD vs trailing of 2000 -> kill should fire.
        risk.mark(Ts::from_nanos(2), &meta.symbol, Price::new(4450.0));
        let snap = risk.snapshot();
        let obs = rules.on_risk_state(snap);
        assert!(rules.kill_active());
        assert!(obs.force_flatten);
        assert!(obs.violation.is_some());
    }
}
