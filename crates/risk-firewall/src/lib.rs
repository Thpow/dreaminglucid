//! Institutional pre-trade Risk Firewall enforcement layers.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Error, Debug, Clone, Serialize, Deserialize)]
pub enum RiskViolation {
    #[error("Order quantity {0} exceeds max allowed order quantity {1}")]
    MaxOrderQtyExceeded(i64, i64),
    #[error("Order value ${0:.2} exceeds max allowed order value ${1:.2}")]
    MaxOrderValueExceeded(f64, f64),
    #[error("Order price ${0:.2} deviates too far from market mid ${1:.2} (Fat-Finger threshold {2:.2}%)")]
    FatFingerViolation(f64, f64, f64),
    #[error("Resulting position {0} would exceed maximum limit of {1}")]
    MaxPositionExceeded(i64, i64),
    #[error("Daily realized/unrealized loss of ${0:.2} exceeds strict ceiling limit of ${1:.2}")]
    DailyLossLimitExceeded(f64, f64),
}

/// Hard pre-trade risk thresholds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskRules {
    pub max_position_size: i64,
    pub max_order_qty: i64,
    pub max_order_value: f64,
    pub max_daily_loss: f64,
    pub fat_finger_threshold_pct: f64, // e.g. 2.0% deviation limit
}

impl Default for RiskRules {
    fn default() -> Self {
        Self {
            max_position_size: 5,
            max_order_qty: 2,
            max_order_value: 1_000_000.0,
            max_daily_loss: 5_000.0,
            fat_finger_threshold_pct: 2.0,
        }
    }
}

pub struct RiskFirewall {
    pub rules: RiskRules,
    pub current_position: i64,
    pub daily_loss: f64,
}

impl RiskFirewall {
    pub fn new(rules: RiskRules) -> Self {
        Self {
            rules,
            current_position: 0,
            daily_loss: 0.0,
        }
    }

    /// Update daily losses from risk monitor feed.
    pub fn update_risk_metrics(&mut self, current_position: i64, daily_loss: f64) {
        self.current_position = current_position;
        self.daily_loss = daily_loss;
    }

    /// Enforce pre-trade checks. Returns `Ok(())` or `Err(RiskViolation)`.
    pub fn validate_order(
        &self,
        qty: i64,
        price: f64,
        market_mid: f64,
    ) -> Result<(), RiskViolation> {
        // 1. Daily Loss Check
        if self.daily_loss >= self.rules.max_daily_loss {
            return Err(RiskViolation::DailyLossLimitExceeded(self.daily_loss, self.rules.max_daily_loss));
        }

        // 2. Order Quantity Check
        if qty.abs() > self.rules.max_order_qty {
            return Err(RiskViolation::MaxOrderQtyExceeded(qty.abs(), self.rules.max_order_qty));
        }

        // 3. Order Value Check
        let order_val = qty.abs() as f64 * price * (if market_mid > 5000.0 { 50.0 } else { 1.0 }); // contract multiplier
        if order_val > self.rules.max_order_value {
            return Err(RiskViolation::MaxOrderValueExceeded(order_val, self.rules.max_order_value));
        }

        // 4. Fat-Finger Check
        let deviation_pct = ((price - market_mid).abs() / market_mid) * 100.0;
        if deviation_pct > self.rules.fat_finger_threshold_pct {
            return Err(RiskViolation::FatFingerViolation(
                price,
                market_mid,
                self.rules.fat_finger_threshold_pct,
            ));
        }

        // 5. Position Limit Check
        let target_position = self.current_position + qty;
        if target_position.abs() > self.rules.max_position_size {
            return Err(RiskViolation::MaxPositionExceeded(target_position.abs(), self.rules.max_position_size));
        }

        Ok(())
    }
}
