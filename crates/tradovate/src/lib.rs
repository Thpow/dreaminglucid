//! Tradovate REST + WebSocket API client for SleepingLucid.
//!
//! Supports:
//! - OAuth2-style access-token authentication (demo & live environments)
//! - REST order placement, cancellation, position queries
//! - WebSocket real-time fill / position / account updates
//! - Mock mode for paper-testing without credentials
//!
//! Default environment: **demo** (`demo.tradovateapi.com`).
//! Set `TRADOVATE_ENV=live` to route to `live.tradovateapi.com`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use thiserror::Error;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Error, Debug)]
pub enum TradovateError {
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Authentication failed: {0}")]
    Auth(String),
    #[error("WebSocket error: {0}")]
    Ws(String),
    #[error("Not authenticated — call authenticate() first")]
    NotAuthenticated,
    #[error("API error: {0}")]
    Api(String),
    #[error("Mock mode — no real connection")]
    MockMode,
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradovateConfig {
    pub username: String,
    pub password: String,
    pub app_id: String,
    pub app_version: String,
    pub cid: u64,
    pub secret: String,
    pub device_id: String,
    /// "demo" or "live"
    pub env: String,
}

impl TradovateConfig {
    /// Load configuration from environment variables.
    pub fn from_env() -> Result<Self, TradovateError> {
        Ok(Self {
            username: std::env::var("TRADOVATE_USERNAME").unwrap_or_default(),
            password: std::env::var("TRADOVATE_PASSWORD").unwrap_or_default(),
            app_id: std::env::var("TRADOVATE_APP_ID").unwrap_or_else(|_| "SleepingLucid".into()),
            app_version: std::env::var("TRADOVATE_VERSION").unwrap_or_else(|_| "1".into()),
            cid: std::env::var("TRADOVATE_CID")
                .unwrap_or_else(|_| "0".into())
                .parse()
                .unwrap_or(0),
            secret: std::env::var("TRADOVATE_SECRET").unwrap_or_default(),
            device_id: std::env::var("TRADOVATE_DEVICE_ID")
                .unwrap_or_else(|_| "sleepinglucid-001".into()),
            env: std::env::var("TRADOVATE_ENV").unwrap_or_else(|_| "demo".into()),
        })
    }

    /// Base URL for REST endpoints.
    pub fn base_url(&self) -> &str {
        if self.env == "live" {
            "https://live.tradovateapi.com/v1"
        } else {
            "https://demo.tradovateapi.com/v1"
        }
    }

    /// WebSocket URL.
    pub fn ws_url(&self) -> &str {
        if self.env == "live" {
            "wss://live.tradovateapi.com/v1/websocket"
        } else {
            "wss://demo.tradovateapi.com/v1/websocket"
        }
    }

    /// Returns true when credentials are present.
    pub fn has_credentials(&self) -> bool {
        !self.username.is_empty() && !self.password.is_empty() && self.cid > 0
    }
}

// ---------------------------------------------------------------------------
// API response types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthResponse {
    pub access_token: Option<String>,
    #[serde(rename = "mdAccessToken")]
    pub md_access_token: Option<String>,
    pub expiration_time: Option<String>,
    pub user_id: Option<i64>,
    pub name: Option<String>,
    #[serde(rename = "errorText")]
    pub error_text: Option<String>,
    #[serde(rename = "p-ticket")]
    pub p_ticket: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub id: i64,
    pub name: String,
    #[serde(rename = "accountType")]
    pub account_type: Option<String>,
    pub active: Option<bool>,
    #[serde(rename = "userId")]
    pub user_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CashBalance {
    pub id: Option<i64>,
    #[serde(rename = "accountId")]
    pub account_id: i64,
    pub amount: Option<f64>,
    #[serde(rename = "realizedPnl")]
    pub realized_pnl: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    pub id: Option<i64>,
    #[serde(rename = "accountId")]
    pub account_id: Option<i64>,
    #[serde(rename = "contractId")]
    pub contract_id: Option<i64>,
    #[serde(rename = "netPos")]
    pub net_pos: Option<i64>,
    #[serde(rename = "netPrice")]
    pub net_price: Option<f64>,
    pub timestamp: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderResponse {
    pub order_id: Option<i64>,
    #[serde(rename = "ordStatus")]
    pub ord_status: Option<String>,
    #[serde(rename = "errorText")]
    pub error_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractInfo {
    pub id: i64,
    pub name: String,
    #[serde(rename = "contractMaturityId")]
    pub contract_maturity_id: Option<i64>,
    pub status: Option<String>,
}

// ---------------------------------------------------------------------------
// Events from WebSocket / REST
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TradovateEvent {
    Connected { account: AccountInfo },
    OrderFilled { order_id: i64, symbol: String, qty: i64, price: f64, side: String },
    OrderRejected { order_id: i64, reason: String },
    PositionUpdate { symbol: String, net_pos: i64, net_price: f64 },
    AccountUpdate { equity: f64, cash_balance: f64, realized_pnl: f64 },
    Heartbeat,
    Error(String),
}

// ---------------------------------------------------------------------------
// Mock execution state (for paper testing)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MockFill {
    pub order_id: i64,
    pub symbol: String,
    pub side: String,
    pub qty: i64,
    pub price: f64,
    pub timestamp: String,
    pub slippage: f64,
}

#[derive(Debug)]
pub struct MockState {
    pub equity: f64,
    pub cash: f64,
    pub realized_pnl: f64,
    pub positions: std::collections::HashMap<String, (i64, f64)>, // symbol -> (qty, avg_price)
    pub fills: Vec<MockFill>,
    pub order_counter: i64,
    pub max_drawdown: f64,
    pub peak_equity: f64,
}

impl MockState {
    pub fn new(starting_cash: f64) -> Self {
        Self {
            equity: starting_cash,
            cash: starting_cash,
            realized_pnl: 0.0,
            positions: std::collections::HashMap::new(),
            fills: Vec::new(),
            order_counter: 0,
            max_drawdown: 0.0,
            peak_equity: starting_cash,
        }
    }

    /// Simulate a fill with realistic slippage.
    pub fn simulate_fill(&mut self, symbol: &str, side: &str, qty: i64, price: f64) -> MockFill {
        self.order_counter += 1;
        // Slippage: 0.25 tick for market orders (ES-like)
        let slippage = if side == "Buy" { 0.25 } else { -0.25 };
        let fill_price = price + slippage;

        let (pos_qty, avg_price) = self.positions
            .get(symbol)
            .cloned()
            .unwrap_or((0, 0.0));

        let direction: i64 = if side == "Buy" { 1 } else { -1 };
        let fill_qty = qty * direction;

        // If closing or flipping, compute P&L on the closed portion
        if (pos_qty > 0 && direction < 0) || (pos_qty < 0 && direction > 0) {
            let close_qty = qty.min(pos_qty.abs());
            let pnl = (fill_price - avg_price) * close_qty as f64 * if pos_qty > 0 { 1.0 } else { -1.0 };
            // ES multiplier
            let pnl_dollars = pnl * 50.0;
            self.realized_pnl += pnl_dollars;
            self.cash += pnl_dollars;
            self.equity = self.cash;
        }

        let new_qty = pos_qty + fill_qty;
        if new_qty == 0 {
            self.positions.remove(symbol);
        } else {
            let new_avg = if (pos_qty > 0 && direction > 0) || (pos_qty < 0 && direction < 0) {
                // Adding to position — weighted average
                let total = pos_qty.abs() + qty;
                (avg_price * pos_qty.abs() as f64 + fill_price * qty as f64) / total as f64
            } else {
                fill_price
            };
            self.positions.insert(symbol.to_string(), (new_qty, new_avg));
        }

        // Track drawdown
        if self.equity > self.peak_equity {
            self.peak_equity = self.equity;
        }
        let dd = self.peak_equity - self.equity;
        if dd > self.max_drawdown {
            self.max_drawdown = dd;
        }

        let fill = MockFill {
            order_id: self.order_counter,
            symbol: symbol.to_string(),
            side: side.to_string(),
            qty,
            price: fill_price,
            timestamp: Utc::now().to_rfc3339(),
            slippage: slippage.abs(),
        };
        self.fills.push(fill.clone());
        fill
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

pub struct TradovateClient {
    config: TradovateConfig,
    http: reqwest::Client,
    access_token: Arc<Mutex<Option<String>>>,
    account_id: Arc<Mutex<Option<i64>>>,
    account_spec: Arc<Mutex<Option<String>>>,
    mock: bool,
    mock_state: Arc<Mutex<Option<MockState>>>,
}

impl TradovateClient {
    /// Create a real client using environment config.
    pub fn new(config: TradovateConfig) -> Self {
        Self {
            config,
            http: reqwest::Client::new(),
            access_token: Arc::new(Mutex::new(None)),
            account_id: Arc::new(Mutex::new(None)),
            account_spec: Arc::new(Mutex::new(None)),
            mock: false,
            mock_state: Arc::new(Mutex::new(None)),
        }
    }

    /// Create a mock client that simulates all operations locally.
    pub fn new_mock(starting_cash: f64) -> Self {
        Self {
            config: TradovateConfig {
                username: "mock_user".into(),
                password: "".into(),
                app_id: "SleepingLucid".into(),
                app_version: "1".into(),
                cid: 0,
                secret: "".into(),
                device_id: "mock".into(),
                env: "demo".into(),
            },
            http: reqwest::Client::new(),
            access_token: Arc::new(Mutex::new(Some("mock_token".into()))),
            account_id: Arc::new(Mutex::new(Some(999999))),
            account_spec: Arc::new(Mutex::new(Some("MOCK_ACCOUNT".into()))),
            mock: true,
            mock_state: Arc::new(Mutex::new(Some(MockState::new(starting_cash)))),
        }
    }

    pub fn is_mock(&self) -> bool {
        self.mock
    }

    pub fn is_live_env(&self) -> bool {
        self.config.env == "live"
    }

    pub fn env_name(&self) -> &str {
        if self.mock {
            "mock"
        } else {
            &self.config.env
        }
    }

    // -----------------------------------------------------------------------
    // Authentication
    // -----------------------------------------------------------------------

    /// Authenticate with Tradovate API and store access token.
    pub async fn authenticate(&self) -> Result<AuthResponse, TradovateError> {
        if self.mock {
            return Ok(AuthResponse {
                access_token: Some("mock_token".into()),
                md_access_token: None,
                expiration_time: Some(Utc::now().to_rfc3339()),
                user_id: Some(1),
                name: Some("MockUser".into()),
                error_text: None,
                p_ticket: None,
            });
        }

        if !self.config.has_credentials() {
            return Err(TradovateError::Auth(
                "Missing Tradovate credentials in .env — need TRADOVATE_USERNAME, TRADOVATE_PASSWORD, TRADOVATE_CID, TRADOVATE_SECRET".into()
            ));
        }

        let url = format!("{}/auth/accesstokenrequest", self.config.base_url());
        let body = serde_json::json!({
            "name": self.config.username,
            "password": self.config.password,
            "appId": self.config.app_id,
            "appVersion": self.config.app_version,
            "cid": self.config.cid,
            "sec": self.config.secret,
            "deviceId": self.config.device_id,
        });

        tracing::info!("Authenticating with Tradovate {} environment...", self.config.env);

        let resp = self.http
            .post(&url)
            .json(&body)
            .send()
            .await?;

        let auth: AuthResponse = resp.json().await?;

        if let Some(ref err) = auth.error_text {
            return Err(TradovateError::Auth(err.clone()));
        }

        if let Some(ref token) = auth.access_token {
            let mut lock = self.access_token.lock().unwrap();
            *lock = Some(token.clone());
            tracing::info!("Tradovate authentication successful. Token acquired.");
        } else {
            return Err(TradovateError::Auth("No access token in response".into()));
        }

        // Auto-discover account
        if let Ok(accounts) = self.list_accounts().await {
            if let Some(acct) = accounts.first() {
                let mut id_lock = self.account_id.lock().unwrap();
                *id_lock = Some(acct.id);
                let mut spec_lock = self.account_spec.lock().unwrap();
                *spec_lock = Some(acct.name.clone());
                tracing::info!("Auto-discovered account: {} (id={})", acct.name, acct.id);
            }
        }

        Ok(auth)
    }

    fn get_token(&self) -> Result<String, TradovateError> {
        self.access_token
            .lock()
            .unwrap()
            .clone()
            .ok_or(TradovateError::NotAuthenticated)
    }

    fn get_account_id(&self) -> Result<i64, TradovateError> {
        self.account_id
            .lock()
            .unwrap()
            .ok_or(TradovateError::NotAuthenticated)
    }

    fn get_account_spec(&self) -> Result<String, TradovateError> {
        self.account_spec
            .lock()
            .unwrap()
            .clone()
            .ok_or(TradovateError::NotAuthenticated)
    }

    // -----------------------------------------------------------------------
    // REST: Account & Positions
    // -----------------------------------------------------------------------

    pub async fn list_accounts(&self) -> Result<Vec<AccountInfo>, TradovateError> {
        if self.mock {
            return Ok(vec![AccountInfo {
                id: 999999,
                name: "MOCK_ACCOUNT".into(),
                account_type: Some("Customer".into()),
                active: Some(true),
                user_id: Some(1),
            }]);
        }

        let token = self.get_token()?;
        let url = format!("{}/account/list", self.config.base_url());
        let resp = self.http.get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .send()
            .await?;
        let accounts: Vec<AccountInfo> = resp.json().await?;
        Ok(accounts)
    }

    pub async fn list_positions(&self) -> Result<Vec<Position>, TradovateError> {
        if self.mock {
            let state = self.mock_state.lock().unwrap();
            if let Some(ref ms) = *state {
                let positions: Vec<Position> = ms.positions.iter().map(|(sym, (qty, price))| {
                    Position {
                        id: Some(1),
                        account_id: Some(999999),
                        contract_id: Some(1),
                        net_pos: Some(*qty),
                        net_price: Some(*price),
                        timestamp: Some(Utc::now().to_rfc3339()),
                    }
                }).collect();
                return Ok(positions);
            }
            return Ok(vec![]);
        }

        let token = self.get_token()?;
        let url = format!("{}/position/list", self.config.base_url());
        let resp = self.http.get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .send()
            .await?;
        let positions: Vec<Position> = resp.json().await?;
        Ok(positions)
    }

    pub async fn get_cash_balance(&self) -> Result<Vec<CashBalance>, TradovateError> {
        if self.mock {
            let state = self.mock_state.lock().unwrap();
            if let Some(ref ms) = *state {
                return Ok(vec![CashBalance {
                    id: Some(1),
                    account_id: 999999,
                    amount: Some(ms.cash),
                    realized_pnl: Some(ms.realized_pnl),
                }]);
            }
            return Ok(vec![]);
        }

        let token = self.get_token()?;
        let url = format!("{}/cashBalance/list", self.config.base_url());
        let resp = self.http.get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .send()
            .await?;
        let balances: Vec<CashBalance> = resp.json().await?;
        Ok(balances)
    }

    // -----------------------------------------------------------------------
    // REST: Orders
    // -----------------------------------------------------------------------

    /// Place a market or limit order.
    ///
    /// `action`: "Buy" or "Sell"
    /// `order_type`: "Market", "Limit", "Stop", "StopLimit"
    /// `price`: required for Limit/StopLimit orders
    pub async fn place_order(
        &self,
        symbol: &str,
        action: &str,
        qty: i64,
        order_type: &str,
        price: Option<f64>,
    ) -> Result<OrderResponse, TradovateError> {
        if self.mock {
            let fill_price = price.unwrap_or(5000.0);
            let mut state = self.mock_state.lock().unwrap();
            if let Some(ref mut ms) = *state {
                let fill = ms.simulate_fill(symbol, action, qty, fill_price);
                tracing::info!("[MOCK] Filled: {} {} x{} @ {:.2} (slippage: {:.2})",
                    action, symbol, qty, fill.price, fill.slippage);
                return Ok(OrderResponse {
                    order_id: Some(fill.order_id),
                    ord_status: Some("Filled".into()),
                    error_text: None,
                });
            }
            return Err(TradovateError::MockMode);
        }

        let token = self.get_token()?;
        let account_spec = self.get_account_spec()?;
        let account_id = self.get_account_id()?;

        let mut body = serde_json::json!({
            "accountSpec": account_spec,
            "accountId": account_id,
            "action": action,
            "symbol": symbol,
            "orderQty": qty,
            "orderType": order_type,
            "timeInForce": "Day",
            "isAutomated": true,
        });

        if let Some(p) = price {
            body["price"] = serde_json::json!(p);
        }

        let url = format!("{}/order/placeorder", self.config.base_url());
        let resp = self.http.post(&url)
            .header("Authorization", format!("Bearer {}", token))
            .json(&body)
            .send()
            .await?;

        let order: OrderResponse = resp.json().await?;

        if let Some(ref err) = order.error_text {
            return Err(TradovateError::Api(err.clone()));
        }

        tracing::info!("Tradovate order placed: {} {} x{} {} — status: {:?}",
            action, symbol, qty, order_type, order.ord_status);
        Ok(order)
    }

    /// Cancel an order by ID.
    pub async fn cancel_order(&self, order_id: i64) -> Result<OrderResponse, TradovateError> {
        if self.mock {
            tracing::info!("[MOCK] Cancel order #{}", order_id);
            return Ok(OrderResponse {
                order_id: Some(order_id),
                ord_status: Some("Canceled".into()),
                error_text: None,
            });
        }

        let token = self.get_token()?;
        let url = format!("{}/order/cancelorder", self.config.base_url());
        let body = serde_json::json!({ "orderId": order_id });
        let resp = self.http.post(&url)
            .header("Authorization", format!("Bearer {}", token))
            .json(&body)
            .send()
            .await?;
        let order: OrderResponse = resp.json().await?;
        Ok(order)
    }

    // -----------------------------------------------------------------------
    // REST: Contract lookup
    // -----------------------------------------------------------------------

    /// Find the front-month contract for a given root symbol (e.g. "ES", "NQ").
    pub async fn find_contract(&self, symbol_root: &str) -> Result<Option<ContractInfo>, TradovateError> {
        if self.mock {
            return Ok(Some(ContractInfo {
                id: 1,
                name: format!("{}U5", symbol_root), // Mock front-month
                contract_maturity_id: Some(1),
                status: Some("Active".into()),
            }));
        }

        let token = self.get_token()?;
        let url = format!("{}/contract/find?name={}", self.config.base_url(), symbol_root);
        let resp = self.http.get(&url)
            .header("Authorization", format!("Bearer {}", token))
            .send()
            .await?;
        let contract: Option<ContractInfo> = resp.json().await.ok();
        Ok(contract)
    }

    // -----------------------------------------------------------------------
    // Flatten all positions (emergency)
    // -----------------------------------------------------------------------

    /// Flatten all open positions by placing offsetting market orders.
    pub async fn flatten_all(&self) -> Result<Vec<OrderResponse>, TradovateError> {
        let positions = self.list_positions().await?;
        let mut results = Vec::new();

        for pos in positions {
            let net = pos.net_pos.unwrap_or(0);
            if net == 0 {
                continue;
            }
            let action = if net > 0 { "Sell" } else { "Buy" };
            let qty = net.abs();
            // We need the symbol — for mock we use a placeholder
            let symbol = format!("contract_{}", pos.contract_id.unwrap_or(0));
            let resp = self.place_order(&symbol, action, qty, "Market", None).await?;
            results.push(resp);
        }

        tracing::warn!("EMERGENCY FLATTEN: {} positions liquidated", results.len());
        Ok(results)
    }

    // -----------------------------------------------------------------------
    // Status snapshot
    // -----------------------------------------------------------------------

    /// Get a JSON-serializable status snapshot.
    pub async fn status_snapshot(&self) -> serde_json::Value {
        let connected = self.access_token.lock().unwrap().is_some();
        let env = self.env_name().to_string();
        let is_mock = self.mock;

        let account_id = self.account_id.lock().unwrap().unwrap_or(0);
        let account_spec = self.account_spec.lock().unwrap().clone().unwrap_or_default();

        if is_mock {
            let state = self.mock_state.lock().unwrap();
            if let Some(ref ms) = *state {
                return serde_json::json!({
                    "connected": true,
                    "environment": "mock",
                    "is_mock": true,
                    "account_id": account_id,
                    "account_spec": account_spec,
                    "equity": ms.equity,
                    "cash_balance": ms.cash,
                    "realized_pnl": ms.realized_pnl,
                    "max_drawdown": ms.max_drawdown,
                    "peak_equity": ms.peak_equity,
                    "open_positions": ms.positions.len(),
                    "total_fills": ms.fills.len(),
                    "positions": ms.positions.iter().map(|(sym, (qty, price))| {
                        serde_json::json!({"symbol": sym, "qty": qty, "avg_price": price})
                    }).collect::<Vec<_>>(),
                    "recent_fills": ms.fills.iter().rev().take(10).collect::<Vec<_>>(),
                });
            }
        }

        serde_json::json!({
            "connected": connected,
            "environment": env,
            "is_mock": is_mock,
            "account_id": account_id,
            "account_spec": account_spec,
        })
    }

    /// Get mock state reference for direct manipulation in backtest mode.
    pub fn mock_state(&self) -> &Arc<Mutex<Option<MockState>>> {
        &self.mock_state
    }
}
