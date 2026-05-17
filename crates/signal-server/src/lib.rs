//! Signal delivery server.
//!
//! Receives [`Signal`]s from the signal generator and delivers them to
//! connected clients via:
//!
//! 1. **WebSocket** — lowest latency path for desktop/mobile dashboard.
//! 2. **Webhook** — HTTP POST to configurable endpoints (Discord, Telegram
//!    bot, custom services).
//!
//! Architecture:
//! ```text
//! Signal → SignalRouter (dedup, throttle) → Delivery backends
//!                                           ├── WebSocket server
//!                                           └── Webhook dispatcher
//! ```
//!
//! The server also maintains a short signal history ring buffer so that
//! newly-connected clients can catch up on recent active signals.

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod discord;

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use signal_model::{Signal, SignalAck};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, Mutex};
use tokio_tungstenite::tungstenite::Message;
use tracing;

/// Server errors.
#[derive(Debug, Error)]
pub enum ServerError {
    /// Bind/listen failure.
    #[error("listen error: {0}")]
    Listen(String),
    /// WebSocket error.
    #[error("ws error: {0}")]
    WebSocket(String),
    /// Webhook delivery failure.
    #[error("webhook error: {0}")]
    Webhook(String),
}

/// Webhook endpoint configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookConfig {
    /// Endpoint URL (must accept POST with JSON body).
    pub url: String,
    /// Optional custom headers (e.g. auth tokens).
    pub headers: Vec<(String, String)>,
    /// Whether this endpoint is enabled.
    pub enabled: bool,
}

/// Signal server configuration.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Address to bind the WebSocket server.
    pub ws_addr: SocketAddr,
    /// Webhook endpoints.
    pub webhooks: Vec<WebhookConfig>,
    /// Maximum signals to keep in history ring.
    pub history_size: usize,
    /// Broadcast channel capacity.
    pub channel_capacity: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            ws_addr: "127.0.0.1:9090".parse().unwrap(),
            webhooks: Vec::new(),
            history_size: 50,
            channel_capacity: 256,
        }
    }
}

/// Wire message from server to client.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// A new signal.
    Signal(Signal),
    /// History of recent active signals (sent on connect).
    History {
        /// Active signals.
        signals: Vec<Signal>,
    },
    /// Heartbeat / keepalive.
    Ping {
        /// Server timestamp.
        ts: DateTime<Utc>,
    },
}

/// Wire message from client to server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// Acknowledge a signal.
    Ack(SignalAck),
    /// Subscribe to specific symbols (empty = all).
    Subscribe {
        /// Symbols to filter on.
        symbols: Vec<String>,
    },
}

/// Shared server state.
struct ServerState {
    history: VecDeque<Signal>,
    history_size: usize,
}

impl ServerState {
    fn new(history_size: usize) -> Self {
        Self {
            history: VecDeque::with_capacity(history_size),
            history_size,
        }
    }

    fn push_signal(&mut self, signal: Signal) {
        if self.history.len() >= self.history_size {
            self.history.pop_front();
        }
        self.history.push_back(signal);
    }

    fn active_signals(&self, now: DateTime<Utc>) -> Vec<Signal> {
        self.history
            .iter()
            .filter(|s| !s.is_expired(now))
            .cloned()
            .collect()
    }
}

/// The signal server.
pub struct SignalServer {
    config: ServerConfig,
    tx: broadcast::Sender<Signal>,
    state: Arc<Mutex<ServerState>>,
}

impl SignalServer {
    /// Create a new signal server.
    pub fn new(config: ServerConfig) -> Self {
        let (tx, _) = broadcast::channel(config.channel_capacity);
        let state = Arc::new(Mutex::new(ServerState::new(config.history_size)));
        Self { config, tx, state }
    }

    /// Publish a signal to all connected clients and webhook endpoints.
    pub async fn publish(&self, signal: Signal) {
        // Store in history.
        {
            let mut state = self.state.lock().await;
            state.push_signal(signal.clone());
        }

        // Broadcast to WebSocket clients.
        let _ = self.tx.send(signal.clone());

        // Fire webhooks.
        self.dispatch_webhooks(&signal).await;

        tracing::info!(
            signal_id = %signal.id,
            symbol = %signal.symbol,
            action = ?signal.action,
            confidence = signal.confidence.value(),
            "signal published"
        );
    }

    /// Start the WebSocket server. This is a long-running task.
    pub async fn serve_ws(&self) -> Result<(), ServerError> {
        let listener = TcpListener::bind(&self.config.ws_addr)
            .await
            .map_err(|e| ServerError::Listen(e.to_string()))?;

        tracing::info!("signal server listening on ws://{}", self.config.ws_addr);

        loop {
            let (stream, addr) = listener
                .accept()
                .await
                .map_err(|e| ServerError::Listen(e.to_string()))?;

            let tx = self.tx.clone();
            let state = self.state.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_client(stream, addr, tx, state).await {
                    tracing::warn!("client {} error: {}", addr, e);
                }
            });
        }
    }

    async fn dispatch_webhooks(&self, signal: &Signal) {
        let client = reqwest::Client::new();
        for wh in &self.config.webhooks {
            if !wh.enabled {
                continue;
            }
            let payload = serde_json::to_string(signal).unwrap_or_default();
            let mut req = client.post(&wh.url).body(payload.clone());
            req = req.header("Content-Type", "application/json");
            for (k, v) in &wh.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            match req.send().await {
                Ok(resp) => {
                    tracing::debug!(
                        url = %wh.url,
                        status = resp.status().as_u16(),
                        "webhook delivered"
                    );
                }
                Err(e) => {
                    tracing::warn!(url = %wh.url, "webhook failed: {}", e);
                }
            }
        }
    }
}

async fn handle_client(
    stream: TcpStream,
    addr: SocketAddr,
    tx: broadcast::Sender<Signal>,
    state: Arc<Mutex<ServerState>>,
) -> Result<(), ServerError> {
    let ws = tokio_tungstenite::accept_async(stream)
        .await
        .map_err(|e| ServerError::WebSocket(e.to_string()))?;

    tracing::info!("client connected: {}", addr);

    let (mut write, mut read) = ws.split();

    // Send history of active signals.
    let history = {
        let st = state.lock().await;
        st.active_signals(Utc::now())
    };
    let hist_msg = serde_json::to_string(&ServerMsg::History { signals: history })
        .unwrap_or_default();
    write
        .send(Message::Text(hist_msg.into()))
        .await
        .map_err(|e| ServerError::WebSocket(e.to_string()))?;

    // Subscribe to new signals.
    let mut rx = tx.subscribe();

    loop {
        tokio::select! {
            // Forward signals to this client.
            signal = rx.recv() => {
                match signal {
                    Ok(sig) => {
                        let msg = serde_json::to_string(&ServerMsg::Signal(sig))
                            .unwrap_or_default();
                        if write.send(Message::Text(msg.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!("client {} lagged by {} msgs", addr, n);
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            // Handle incoming messages from client.
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        let text_str: &str = &text;
                        if let Ok(client_msg) = serde_json::from_str::<ClientMsg>(text_str) {
                            match client_msg {
                                ClientMsg::Ack(ack) => {
                                    tracing::info!(
                                        signal_id = %ack.signal_id,
                                        disposition = ?ack.disposition,
                                        "signal acknowledged by client"
                                    );
                                }
                                ClientMsg::Subscribe { symbols } => {
                                    tracing::info!(
                                        ?symbols,
                                        "client {} updated subscription",
                                        addr
                                    );
                                    // TODO: per-client symbol filtering.
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(data))) => {
                        let _ = write.send(Message::Pong(data)).await;
                    }
                    Some(Err(e)) => {
                        tracing::debug!("client {} ws error: {}", addr, e);
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    tracing::info!("client disconnected: {}", addr);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use signal_model::{Confidence, SignalAction, SignalContext, SignalId, Targets, Urgency};
    use core_types::{Price, Qty};

    fn test_signal() -> Signal {
        let now = Utc::now();
        Signal {
            id: SignalId::new(),
            generated_at: now,
            expires_at: now + chrono::Duration::seconds(60),
            symbol: "ES".into(),
            action: SignalAction::EnterLong,
            confidence: Confidence::new(0.85),
            urgency: Urgency::High,
            targets: Targets {
                entry: Some(Price::new(4500.0)),
                stop_loss: Some(Price::new(4490.0)),
                take_profit_1: Some(Price::new(4520.0)),
                take_profit_2: None,
                suggested_qty: Some(Qty::new(2)),
            },
            strategy: "ma_cross".into(),
            context: SignalContext::default(),
        }
    }

    #[tokio::test]
    async fn server_stores_history() {
        let config = ServerConfig {
            history_size: 5,
            ..Default::default()
        };
        let server = SignalServer::new(config);

        // Publish 7 signals — only last 5 should remain.
        for _ in 0..7 {
            server.publish(test_signal()).await;
        }

        let state = server.state.lock().await;
        assert_eq!(state.history.len(), 5);
    }

    #[tokio::test]
    async fn expired_signals_filtered_from_active() {
        let config = ServerConfig::default();
        let server = SignalServer::new(config);

        // Publish a signal that's already expired.
        let mut sig = test_signal();
        sig.expires_at = Utc::now() - chrono::Duration::seconds(10);
        server.publish(sig).await;

        // Publish a valid signal.
        server.publish(test_signal()).await;

        let state = server.state.lock().await;
        let active = state.active_signals(Utc::now());
        assert_eq!(active.len(), 1);
    }

    #[test]
    fn server_msg_serializes() {
        let sig = test_signal();
        let msg = ServerMsg::Signal(sig);
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains("signal"));
        assert!(json.contains("enter_long"));
    }
}
