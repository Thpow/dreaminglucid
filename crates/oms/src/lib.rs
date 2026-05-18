//! Order Management System managing brackets, OCO groupings, rate limiting, and average prices.

use core_types::Symbol;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;
use uuid::Uuid;

#[derive(Error, Debug)]
pub enum OmsError {
    #[error("Rate limit exceeded")]
    RateLimitExceeded,
    #[error("Order not found: {0}")]
    OrderNotFound(String),
    #[error("Duplicate Client Order ID (Idempotency Violation): {0}")]
    DuplicateClientOrderId(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderStatus {
    PendingSubmit,
    Submitted,
    Filled,
    Cancelled,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Order {
    pub order_id: String,
    pub client_oid: String,
    pub symbol: Symbol,
    pub qty: i64,
    pub price: f64,
    pub status: OrderStatus,
    pub parent_id: Option<String>,
    pub linked_id: Option<String>, // OCO (One-Cancels-Other) link
}

/// Token Bucket rate limiter to safeguard exchange interfaces.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    pub capacity: f64,
    pub tokens: f64,
    pub fill_rate: f64,
    pub last_fill_ts: std::time::Instant,
}

impl TokenBucket {
    pub fn new(capacity: f64, fill_rate: f64) -> Self {
        Self {
            capacity,
            tokens: capacity,
            fill_rate,
            last_fill_ts: std::time::Instant::now(),
        }
    }

    pub fn check_limit(&mut self) -> bool {
        let now = std::time::Instant::now();
        let elapsed = now.duration_since(self.last_fill_ts).as_secs_f64();
        self.last_fill_ts = now;

        self.tokens = (self.tokens + elapsed * self.fill_rate).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Dynamic Bracket Order grouping tracking Profit-Target and Stop-Loss orders.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BracketGroup {
    pub parent_order_id: String,
    pub profit_target_order_id: String,
    pub stop_loss_order_id: String,
}

pub struct OrderManager {
    pub orders: HashMap<String, Order>,
    pub active_brackets: HashMap<String, BracketGroup>,
    pub client_oid_to_id: HashMap<String, String>,
    pub rate_limiter: TokenBucket,
}

impl Default for OrderManager {
    fn default() -> Self {
        Self::new()
    }
}

impl OrderManager {
    pub fn new() -> Self {
        Self {
            orders: HashMap::new(),
            active_brackets: HashMap::new(),
            client_oid_to_id: HashMap::new(),
            rate_limiter: TokenBucket::new(50.0, 50.0), // 50 orders/sec limit
        }
    }

    /// Submit a new order. Validates rate limit constraints and idempotency keys.
    pub fn submit_order(&mut self, mut order: Order) -> Result<String, OmsError> {
        if !self.rate_limiter.check_limit() {
            return Err(OmsError::RateLimitExceeded);
        }

        if self.client_oid_to_id.contains_key(&order.client_oid) {
            return Err(OmsError::DuplicateClientOrderId(order.client_oid));
        }

        let order_id = Uuid::new_v4().to_string();
        order.order_id = order_id.clone();
        order.status = OrderStatus::Submitted;

        self.client_oid_to_id.insert(order.client_oid.clone(), order_id.clone());
        self.orders.insert(order_id.clone(), order);

        Ok(order_id)
    }

    /// Process fill events.
    /// If a child bracket order is filled, automatically cancels its OCO partner.
    pub fn process_fill(&mut self, order_id: &str, _qty: i64) -> Result<Option<String>, OmsError> {
        let order = self.orders.get_mut(order_id).ok_or_else(|| OmsError::OrderNotFound(order_id.to_string()))?;
        order.status = OrderStatus::Filled;

        // Check if this filled order belonged to a bracket OCO group
        let mut order_to_cancel = None;
        for (parent_id, bracket) in &self.active_brackets {
            if bracket.profit_target_order_id == order_id {
                order_to_cancel = Some((bracket.stop_loss_order_id.clone(), parent_id.clone()));
                break;
            } else if bracket.stop_loss_order_id == order_id {
                order_to_cancel = Some((bracket.profit_target_order_id.clone(), parent_id.clone()));
                break;
            }
        }

        if let Some((cancel_target, parent_id)) = order_to_cancel {
            if let Some(target_order) = self.orders.get_mut(&cancel_target) {
                target_order.status = OrderStatus::Cancelled;
                self.active_brackets.remove(&parent_id);
                return Ok(Some(cancel_target));
            }
        }

        Ok(None)
    }

    /// Setup a bracket order target and stop pair.
    pub fn create_bracket(
        &mut self,
        parent_id: &str,
        profit_target_px: f64,
        stop_loss_px: f64,
        qty: i64,
    ) -> Result<BracketGroup, OmsError> {
        let parent = self.orders.get(parent_id).ok_or_else(|| OmsError::OrderNotFound(parent_id.to_string()))?;

        // 1. Profit Target (OCO linked)
        let profit_oid = Uuid::new_v4().to_string();
        let profit_order = Order {
            order_id: "".to_string(),
            client_oid: profit_oid.clone(),
            symbol: parent.symbol.clone(),
            qty: -qty,
            price: profit_target_px,
            status: OrderStatus::PendingSubmit,
            parent_id: Some(parent_id.to_string()),
            linked_id: None,
        };

        // 2. Stop Loss (OCO linked)
        let stop_oid = Uuid::new_v4().to_string();
        let mut stop_order = Order {
            order_id: "".to_string(),
            client_oid: stop_oid.clone(),
            symbol: parent.symbol.clone(),
            qty: -qty,
            price: stop_loss_px,
            status: OrderStatus::PendingSubmit,
            parent_id: Some(parent_id.to_string()),
            linked_id: None,
        };

        let profit_id = self.submit_order(profit_order)?;
        stop_order.linked_id = Some(profit_id.clone());
        let stop_id = self.submit_order(stop_order)?;

        if let Some(p_order) = self.orders.get_mut(&profit_id) {
            p_order.linked_id = Some(stop_id.clone());
        }

        let bracket = BracketGroup {
            parent_order_id: parent_id.to_string(),
            profit_target_order_id: profit_id,
            stop_loss_order_id: stop_id,
        };

        self.active_brackets.insert(parent_id.to_string(), bracket.clone());

        Ok(bracket)
    }
}
