//! Asynchronous market data feed handler.
//!
//! Connects to real-time data sources via WebSocket and converts raw messages
//! into the platform's canonical `Bar` / `Quote` / `TradePrint` events.
//!
//! Architecture:
//! ```text
//! WebSocket → FeedHandler → tokio::broadcast::channel → consumers
//! ```
//!
//! The feed handler is exchange-agnostic. Concrete adapters implement the
//! [`FeedAdapter`] trait to parse exchange-specific wire formats into events.
//!
//! At MVP scope, a [`MockFeed`] is provided for integration testing that
//! replays bars at configurable speed without a real exchange connection.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use event_model::Bar;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tracing;

/// Feed handler errors.
#[derive(Debug, Error)]
pub enum FeedError {
    /// WebSocket connection failed.
    #[error("connection error: {0}")]
    Connection(String),
    /// Message parse failed.
    #[error("parse error: {0}")]
    Parse(String),
    /// Channel closed.
    #[error("channel closed")]
    ChannelClosed,
    /// Generic IO error.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// A market event emitted by the feed handler.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FeedEvent {
    /// Bar completed.
    Bar(Bar),
    /// Connection status change.
    Status(FeedStatus),
}

/// Feed connection status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeedStatus {
    /// Connected to data source.
    Connected,
    /// Disconnected (will attempt reconnect).
    Disconnected,
    /// Reconnecting.
    Reconnecting,
}

/// Trait for exchange-specific message parsing.
///
/// Implementors convert raw WebSocket text/binary messages into `FeedEvent`s.
pub trait FeedAdapter: Send + Sync + 'static {
    /// Parse a raw WebSocket text message into zero or more feed events.
    fn parse_text(&self, msg: &str) -> Result<Vec<FeedEvent>, FeedError>;

    /// The WebSocket URL to connect to.
    fn ws_url(&self) -> &str;

    /// Optional subscription message to send after connecting.
    fn subscribe_message(&self) -> Option<String> {
        None
    }
}

/// Feed handler configuration.
#[derive(Debug, Clone)]
pub struct FeedConfig {
    /// Maximum reconnect attempts before giving up.
    pub max_reconnects: u32,
    /// Delay between reconnect attempts.
    pub reconnect_delay: Duration,
    /// Broadcast channel capacity.
    pub channel_capacity: usize,
}

impl Default for FeedConfig {
    fn default() -> Self {
        Self {
            max_reconnects: 10,
            reconnect_delay: Duration::from_secs(5),
            channel_capacity: 1024,
        }
    }
}

/// Feed handler that manages a WebSocket connection and broadcasts events.
pub struct FeedHandler {
    config: FeedConfig,
    tx: broadcast::Sender<FeedEvent>,
}

impl FeedHandler {
    /// Create a new feed handler. Returns the handler and a receiver for events.
    pub fn new(config: FeedConfig) -> (Self, broadcast::Receiver<FeedEvent>) {
        let (tx, rx) = broadcast::channel(config.channel_capacity);
        (Self { config, tx }, rx)
    }

    /// Subscribe to the event broadcast. Multiple consumers can subscribe.
    pub fn subscribe(&self) -> broadcast::Receiver<FeedEvent> {
        self.tx.subscribe()
    }

    /// Run the feed handler with the given adapter. This is a long-running
    /// async task that should be spawned onto the Tokio runtime.
    ///
    /// It connects, subscribes, reads messages, parses them via the adapter,
    /// and broadcasts events. On disconnect, it reconnects up to
    /// `max_reconnects` times.
    pub async fn run(&self, adapter: impl FeedAdapter) -> Result<(), FeedError> {
        let mut reconnects = 0u32;

        loop {
            match self.connect_and_stream(&adapter).await {
                Ok(()) => {
                    tracing::info!("feed stream ended cleanly");
                    break Ok(());
                }
                Err(e) => {
                    reconnects += 1;
                    if reconnects > self.config.max_reconnects {
                        tracing::error!(
                            "max reconnects ({}) exceeded, giving up",
                            self.config.max_reconnects
                        );
                        break Err(e);
                    }
                    tracing::warn!(
                        attempt = reconnects,
                        "feed disconnected: {}, reconnecting...",
                        e
                    );
                    let _ = self.tx.send(FeedEvent::Status(FeedStatus::Reconnecting));
                    tokio::time::sleep(self.config.reconnect_delay).await;
                }
            }
        }
    }

    async fn connect_and_stream(&self, adapter: &impl FeedAdapter) -> Result<(), FeedError> {
        let url = adapter.ws_url();
        tracing::info!("connecting to {}", url);

        let (ws, _resp) = tokio_tungstenite::connect_async(url)
            .await
            .map_err(|e| FeedError::Connection(e.to_string()))?;

        let _ = self.tx.send(FeedEvent::Status(FeedStatus::Connected));
        tracing::info!("connected");

        let (mut write, mut read) = ws.split();

        // Send subscription message if adapter provides one.
        if let Some(sub_msg) = adapter.subscribe_message() {
            write
                .send(Message::Text(sub_msg.into()))
                .await
                .map_err(|e| FeedError::Connection(e.to_string()))?;
        }

        // Read loop.
        while let Some(msg_result) = read.next().await {
            let msg = msg_result.map_err(|e| FeedError::Connection(e.to_string()))?;
            match msg {
                Message::Text(text) => {
                    let text_str: &str = &text;
                    match adapter.parse_text(text_str) {
                        Ok(events) => {
                            for event in events {
                                // Ignore send errors (no active subscribers).
                                let _ = self.tx.send(event);
                            }
                        }
                        Err(e) => {
                            tracing::debug!("parse error (skipping): {}", e);
                        }
                    }
                }
                Message::Close(_) => {
                    tracing::info!("server sent close frame");
                    let _ = self.tx.send(FeedEvent::Status(FeedStatus::Disconnected));
                    return Err(FeedError::Connection("server closed".into()));
                }
                Message::Ping(data) => {
                    let _ = write.send(Message::Pong(data)).await;
                }
                _ => {}
            }
        }

        let _ = self.tx.send(FeedEvent::Status(FeedStatus::Disconnected));
        Err(FeedError::Connection("stream ended".into()))
    }
}

// ---------------------------------------------------------------------------
// MockFeed: replay bars at speed for testing
// ---------------------------------------------------------------------------

/// Mock feed that replays bars from an iterator at configurable speed.
/// Useful for integration testing without a live exchange.
pub struct MockFeed {
    tx: broadcast::Sender<FeedEvent>,
}

impl MockFeed {
    /// Create a mock feed with the given channel capacity.
    pub fn new(capacity: usize) -> (Self, broadcast::Receiver<FeedEvent>) {
        let (tx, rx) = broadcast::channel(capacity);
        (Self { tx }, rx)
    }

    /// Subscribe additional consumers.
    pub fn subscribe(&self) -> broadcast::Receiver<FeedEvent> {
        self.tx.subscribe()
    }

    /// Replay bars from an iterator with a delay between each.
    pub async fn replay(
        &self,
        bars: impl Iterator<Item = Bar>,
        delay: Duration,
    ) -> u64 {
        let mut count = 0u64;
        let _ = self.tx.send(FeedEvent::Status(FeedStatus::Connected));
        for bar in bars {
            let _ = self.tx.send(FeedEvent::Bar(bar));
            count += 1;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }
        let _ = self.tx.send(FeedEvent::Status(FeedStatus::Disconnected));
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{Price, Ts};

    fn test_bar(i: i64) -> Bar {
        Bar {
            ts: Ts::from_nanos(i * 60_000_000_000),
            duration_ns: 60_000_000_000,
            open: Price::new(4500.0),
            high: Price::new(4505.0),
            low: Price::new(4495.0),
            close: Price::new(4502.0),
            volume: 1000,
        }
    }

    #[tokio::test]
    async fn mock_feed_replays_bars() {
        let (mock, mut rx) = MockFeed::new(64);
        let bars: Vec<Bar> = (0..10).map(test_bar).collect();
        let bars_clone = bars.clone();

        let handle = tokio::spawn(async move {
            mock.replay(bars_clone.into_iter(), Duration::ZERO).await
        });

        let count = handle.await.unwrap();
        assert_eq!(count, 10);

        // Should have received Status(Connected) + 10 bars + Status(Disconnected)
        let mut bar_count = 0;
        let mut status_count = 0;
        // Drain what we can.
        while let Ok(event) = rx.try_recv() {
            match event {
                FeedEvent::Bar(_) => bar_count += 1,
                FeedEvent::Status(_) => status_count += 1,
            }
        }
        assert_eq!(bar_count, 10);
        assert!(status_count >= 1);
    }

    #[tokio::test]
    async fn mock_feed_multiple_subscribers() {
        let (mock, mut rx1) = MockFeed::new(64);
        let mut rx2 = mock.subscribe();

        let bars: Vec<Bar> = (0..5).map(test_bar).collect();
        // Run replay directly (no spawn) so messages are sent before we check.
        let count = mock.replay(bars.into_iter(), Duration::ZERO).await;
        assert_eq!(count, 5);

        // Both receivers should have received the bars.
        let mut count1 = 0;
        while let Ok(ev) = rx1.try_recv() {
            if matches!(ev, FeedEvent::Bar(_)) {
                count1 += 1;
            }
        }
        let mut count2 = 0;
        while let Ok(ev) = rx2.try_recv() {
            if matches!(ev, FeedEvent::Bar(_)) {
                count2 += 1;
            }
        }
        assert_eq!(count1, 5);
        assert_eq!(count2, 5);
    }
}
