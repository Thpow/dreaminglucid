//! Canonical event model.
//!
//! Every component in the system speaks `Event` (and `EventEnvelope` on the
//! wire). The same enum is used for live trading, backtesting, and replay,
//! which is what makes deterministic replay and research/production parity
//! achievable.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{InstrumentMeta, OrderId, Price, Qty, Side, StrategyId, Symbol, Ts};
use serde::{Deserialize, Serialize};

/// Top-level event union. New variants are additive — never remove a variant
/// or you break replay of historical event logs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// Bar event: open/high/low/close + volume aggregated over a fixed window.
    Bar(Bar),
    /// Quote update (top-of-book).
    Quote(Quote),
    /// Trade print on the tape.
    Trade(TradePrint),
    /// Strategy-emitted intent to trade. Not yet risk-checked.
    OrderIntent(OrderIntent),
    /// Risk + prop-firm approved, sent to execution.
    OrderSubmitted(OrderSubmittedEvt),
    /// Filled or partially filled by execution sim / broker.
    OrderFilled(OrderFilledEvt),
    /// Risk-rejected order intent.
    OrderRejected(OrderRejectedEvt),
    /// Position update after a fill is applied.
    PositionUpdate(PositionUpdateEvt),
    /// Mark-to-market PnL update.
    PnLUpdate(PnLUpdateEvt),
    /// Drawdown / account-equity update.
    DrawdownState(DrawdownStateEvt),
    /// A prop-firm rule fired and caused a state change.
    PropRuleViolation(PropRuleViolationEvt),
    /// A kill switch was triggered. The system fails closed afterwards.
    KillSwitchTriggered(KillSwitchEvt),
    /// Logical session change (open/close/break).
    SessionState(SessionStateEvt),
}

impl Event {
    /// Timestamp of the event. Used by the replay engine to enforce monotonic
    /// ordering.
    pub fn ts(&self) -> Ts {
        match self {
            Event::Bar(e) => e.ts,
            Event::Quote(e) => e.ts,
            Event::Trade(e) => e.ts,
            Event::OrderIntent(e) => e.ts,
            Event::OrderSubmitted(e) => e.ts,
            Event::OrderFilled(e) => e.ts,
            Event::OrderRejected(e) => e.ts,
            Event::PositionUpdate(e) => e.ts,
            Event::PnLUpdate(e) => e.ts,
            Event::DrawdownState(e) => e.ts,
            Event::PropRuleViolation(e) => e.ts,
            Event::KillSwitchTriggered(e) => e.ts,
            Event::SessionState(e) => e.ts,
        }
    }
}

/// Wire-friendly envelope. Sequence numbers are assigned by the producer and
/// allow consumers to detect gaps or duplicates without reasoning about
/// timestamps alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Producer-assigned monotonic sequence number.
    pub seq: u64,
    /// Stream id the producer attached this event to.
    pub stream: u32,
    /// Inner event payload.
    pub event: Event,
}

// -- payloads ----------------------------------------------------------------

/// OHLCV bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bar {
    /// Closing timestamp of the bar.
    pub ts: Ts,
    /// Bar duration in nanoseconds.
    pub duration_ns: i64,
    /// Open price.
    pub open: Price,
    /// High price.
    pub high: Price,
    /// Low price.
    pub low: Price,
    /// Close price.
    pub close: Price,
    /// Volume traded during the bar.
    pub volume: u64,
}

/// Top-of-book quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    /// Quote timestamp.
    pub ts: Ts,
    /// Best bid.
    pub bid: Price,
    /// Best bid size.
    pub bid_sz: u32,
    /// Best ask.
    pub ask: Price,
    /// Best ask size.
    pub ask_sz: u32,
}

impl Quote {
    /// Mid price.
    pub fn mid(&self) -> Price {
        Price::new((self.bid.value() + self.ask.value()) * 0.5)
    }
    /// Bid-ask spread in price units.
    pub fn spread(&self) -> f64 {
        self.ask.value() - self.bid.value()
    }
}

/// A printed trade on the tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradePrint {
    /// Trade timestamp.
    pub ts: Ts,
    /// Trade price.
    pub price: Price,
    /// Trade size.
    pub size: u32,
    /// Aggressor side, if classified by the feed.
    pub aggressor: Option<Side>,
}

// -- order lifecycle ---------------------------------------------------------

/// Order type at MVP scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderType {
    /// Market order; immediate execution at the best opposing price plus
    /// modeled slippage.
    Market,
    /// Limit order; only fills at the limit price or better.
    Limit {
        /// Limit price.
        price: Price,
    },
}

/// Strategy-emitted intent. Not yet checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderIntent {
    /// Intent timestamp.
    pub ts: Ts,
    /// Originating strategy.
    pub strategy: StrategyId,
    /// Symbol traded.
    pub symbol: Symbol,
    /// Side.
    pub side: Side,
    /// Quantity (positive).
    pub qty: Qty,
    /// Order type.
    pub order_type: OrderType,
    /// Free-form intent id (e.g. "ma-cross-#42").
    pub client_tag: String,
}

/// Approved order, sent to execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSubmittedEvt {
    /// Submission timestamp.
    pub ts: Ts,
    /// Allocator-assigned id.
    pub order_id: OrderId,
    /// Owning strategy.
    pub strategy: StrategyId,
    /// Symbol.
    pub symbol: Symbol,
    /// Side.
    pub side: Side,
    /// Quantity.
    pub qty: Qty,
    /// Order type.
    pub order_type: OrderType,
}

/// Reject reason categories. Free-form `detail` is allowed but the category
/// must be stable for telemetry/dashboards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// Quantity / pricing failed sanity check.
    InvalidIntent,
    /// Strategy-level risk constraint failed.
    StrategyRisk,
    /// Portfolio-level risk constraint failed.
    PortfolioRisk,
    /// Prop-firm rule failed.
    PropFirmRule,
    /// Session is closed for this instrument.
    SessionClosed,
    /// Account is in kill-switched state.
    KillSwitchActive,
}

/// Risk- or prop-rejected order intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRejectedEvt {
    /// Rejection timestamp.
    pub ts: Ts,
    /// The order id assigned (or `OrderId::NONE` if rejected before allocation).
    pub order_id: OrderId,
    /// Rejecting strategy.
    pub strategy: StrategyId,
    /// Reject category.
    pub reason: RejectReason,
    /// Free-form reject detail for debugging / audit.
    pub detail: String,
}

/// Fill (partial or full) returned by execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderFilledEvt {
    /// Fill timestamp.
    pub ts: Ts,
    /// Order id.
    pub order_id: OrderId,
    /// Symbol.
    pub symbol: Symbol,
    /// Filled side.
    pub side: Side,
    /// Filled quantity (positive).
    pub fill_qty: Qty,
    /// Fill price (after modeled slippage).
    pub fill_price: Price,
    /// Commission, in instrument currency.
    pub commission: f64,
}

/// Position state after applying a fill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionUpdateEvt {
    /// Position update timestamp.
    pub ts: Ts,
    /// Symbol.
    pub symbol: Symbol,
    /// Net signed quantity (positive long, negative short).
    pub net_qty: Qty,
    /// Volume-weighted average entry price for the open lot.
    pub avg_price: Price,
    /// Realized PnL accumulated to date for this symbol.
    pub realized_pnl: f64,
}

/// PnL update.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PnLUpdateEvt {
    /// PnL update timestamp.
    pub ts: Ts,
    /// Realized PnL (account-wide).
    pub realized: f64,
    /// Unrealized PnL (account-wide, mark-to-market).
    pub unrealized: f64,
    /// Total account equity (cash + realized + unrealized).
    pub equity: f64,
}

/// Drawdown / equity-watermark state.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrawdownStateEvt {
    /// State timestamp.
    pub ts: Ts,
    /// Account equity at this point.
    pub equity: f64,
    /// All-time peak equity.
    pub peak_equity: f64,
    /// Current drawdown ($peak - equity$, non-negative).
    pub drawdown: f64,
    /// Trailing drawdown threshold currently being tracked.
    pub trailing_threshold: f64,
}

/// Recorded prop-firm rule violation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PropRuleViolationEvt {
    /// Violation timestamp.
    pub ts: Ts,
    /// Stable rule code (e.g. "trailing_drawdown").
    pub rule: String,
    /// Free-form description.
    pub detail: String,
    /// Whether the violation triggered an emergency flatten.
    pub flattened: bool,
}

/// Kill-switch trigger event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KillSwitchEvt {
    /// Trigger timestamp.
    pub ts: Ts,
    /// Stable scope code: "account" | "strategy" | "instrument" | "manual".
    pub scope: String,
    /// Free-form reason.
    pub reason: String,
}

/// Session boundary event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStateEvt {
    /// Boundary timestamp.
    pub ts: Ts,
    /// Symbol.
    pub symbol: Symbol,
    /// Whether the session is open after this boundary.
    pub open: bool,
}

// -- bridge struct used at construction sites --------------------------------

/// Helper used by feeds and bar generators to attach instrument metadata at
/// the producer boundary without bloating every event.
#[derive(Debug, Clone)]
pub struct WithMeta<'a, T> {
    /// The event payload.
    pub event: T,
    /// Attached instrument metadata.
    pub meta: &'a InstrumentMeta,
}
