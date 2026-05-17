//! Runtime orchestrator for the signal generation platform.
//!
//! Wires together:
//! ```text
//! FeedHandler/MockFeed → FeatureEngine → SignalGenerator → SignalServer
//! ```
//!
//! The runtime owns the Tokio tasks and manages lifecycle:
//! - Starts the signal server (WebSocket listener)
//! - Starts the feed handler (or mock feed for testing)
//! - Runs the signal processing loop that converts bars into signals
//! - Handles graceful shutdown via a cancellation token
//!
//! Usage:
//! ```ignore
//! let rt = Runtime::new(config)?;
//! rt.run().await?; // blocks until shutdown signal
//! ```

#![deny(unsafe_code)]
#![warn(missing_docs)]

use anyhow::Result;
use chrono::Utc;
use core_types::{Symbol, Ts};
use event_model::Bar;
use feature_engine::{Atr, BollingerBands, Ema, FeatureSet, Macd, Rsi, Vwap};
use market_data::SyntheticBarSource;
use serde::{Deserialize, Serialize};
use signal_gen::{MaCrossSignal, SignalGenConfig, SignalGenerator};
use signal_server::discord::{post_dashboard, post_status, DiscordNotifier};
use signal_server::{ServerConfig, SignalServer, WebhookConfig};
use std::sync::Arc;
use std::time::Duration;
use tracing;

/// Runtime configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// Symbol to trade.
    pub symbol: String,
    /// WebSocket server bind address.
    pub ws_addr: String,
    /// Discord webhook URL (leave empty to disable Discord notifications).
    pub discord_webhook: String,
    /// Dashboard webhook URL (control panel/status updates).
    pub dashboard_webhook: String,
    /// Status webhook URL (on/off status messages).
    pub status_webhook: String,
    /// Backtest webhook URL (backtest reports).
    pub backtest_webhook: String,
    /// Webhook endpoints.
    pub webhooks: Vec<WebhookEndpoint>,
    /// Signal generation settings.
    pub signal: SignalSettings,
    /// Feed settings (for mock/synthetic mode).
    pub feed: FeedSettings,
}

/// Webhook endpoint (serializable config).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookEndpoint {
    /// URL to POST signals to.
    pub url: String,
    /// Optional auth header value.
    pub auth_header: Option<String>,
    /// Whether enabled.
    pub enabled: bool,
}

/// Signal generation parameters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalSettings {
    /// Fast EMA period.
    pub fast_period: usize,
    /// Slow EMA period.
    pub slow_period: usize,
    /// ATR period.
    pub atr_period: usize,
    /// Minimum confidence threshold [0, 1].
    pub min_confidence: f64,
    /// Cooldown bars between signals.
    pub cooldown_bars: usize,
    /// Signal TTL in seconds.
    pub ttl_seconds: i64,
    /// ATR multiplier for stop-loss.
    pub stop_atr_mult: f64,
    /// ATR multiplier for take-profit.
    pub tp_atr_mult: f64,
    /// Default position size.
    pub default_qty: i64,
}

/// Feed configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedSettings {
    /// Mode: "mock" for synthetic bars, "ws" for real WebSocket feed.
    pub mode: String,
    /// Number of bars (mock mode only).
    pub mock_bars: usize,
    /// Starting price (mock mode only).
    pub mock_start_price: f64,
    /// RNG seed (mock mode only).
    pub mock_seed: u64,
    /// Delay between bars in milliseconds (mock mode, 0 = no delay).
    pub mock_delay_ms: u64,
    /// WebSocket URL (ws mode only).
    pub ws_url: Option<String>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            symbol: "ES".to_string(),
            ws_addr: "127.0.0.1:9090".to_string(),
            discord_webhook: String::new(),
            dashboard_webhook: String::new(),
            status_webhook: String::new(),
            backtest_webhook: String::new(),
            webhooks: Vec::new(),
            signal: SignalSettings {
                fast_period: 10,
                slow_period: 30,
                atr_period: 14,
                min_confidence: 0.6,
                cooldown_bars: 5,
                ttl_seconds: 120,
                stop_atr_mult: 1.5,
                tp_atr_mult: 2.5,
                default_qty: 1,
            },
            feed: FeedSettings {
                mode: "mock".to_string(),
                mock_bars: 5000,
                mock_start_price: 4500.0,
                mock_seed: 42,
                mock_delay_ms: 100,
                ws_url: None,
            },
        }
    }
}

/// The runtime orchestrator.
pub struct Runtime {
    config: RuntimeConfig,
}

impl Runtime {
    /// Create a new runtime with the given configuration.
    pub fn new(config: RuntimeConfig) -> Self {
        Self { config }
    }

    /// Run the signal platform. Blocks until shutdown (Ctrl+C).
    pub async fn run(&self) -> Result<()> {
        tracing::info!("starting signal platform runtime");
        tracing::info!("symbol: {}", self.config.symbol);
        tracing::info!("ws server: {}", self.config.ws_addr);
        tracing::info!("feed mode: {}", self.config.feed.mode);

        // Post status: server starting.
        post_status(&self.config.status_webhook, true, &self.config.symbol).await;
        post_dashboard(
            &self.config.dashboard_webhook,
            &self.config.symbol,
            &self.config.feed.mode,
            &self.config.ws_addr,
            0,
        ).await;

        // Build the signal server.
        let server_cfg = ServerConfig {
            ws_addr: self.config.ws_addr.parse()?,
            webhooks: self
                .config
                .webhooks
                .iter()
                .map(|wh| WebhookConfig {
                    url: wh.url.clone(),
                    headers: wh
                        .auth_header
                        .as_ref()
                        .map(|h| vec![("Authorization".to_string(), h.clone())])
                        .unwrap_or_default(),
                    enabled: wh.enabled,
                })
                .collect(),
            history_size: 50,
            channel_capacity: 256,
        };
        let server = Arc::new(SignalServer::new(server_cfg));

        // Build the Discord notifier (if configured).
        let discord = if !self.config.discord_webhook.is_empty() {
            tracing::info!("discord notifications: ENABLED");
            Some(DiscordNotifier::new(self.config.discord_webhook.clone()))
        } else {
            tracing::info!("discord notifications: DISABLED (no webhook URL)");
            None
        };

        // Build the signal generator.
        let symbol: Symbol = self.config.symbol.clone().into();
        let sig_cfg = SignalGenConfig {
            min_confidence: self.config.signal.min_confidence,
            cooldown_bars: self.config.signal.cooldown_bars,
            ttl_seconds: self.config.signal.ttl_seconds,
            stop_atr_mult: self.config.signal.stop_atr_mult,
            tp_atr_mult: self.config.signal.tp_atr_mult,
            default_qty: self.config.signal.default_qty,
        };
        let strategy = MaCrossSignal::new(
            symbol.clone(),
            self.config.signal.fast_period,
            self.config.signal.slow_period,
            self.config.signal.atr_period,
        );

        // Build the feature set (additional indicators for context).
        let mut features = FeatureSet::new();
        features.add(Ema::new("ema_fast", self.config.signal.fast_period));
        features.add(Ema::new("ema_slow", self.config.signal.slow_period));
        features.add(Rsi::new("rsi_14", 14));
        features.add(Atr::new("atr_14", 14));
        features.add(Vwap::new("vwap"));
        features.add(BollingerBands::new("bb_20", 20, 2.0));
        features.add(Macd::standard("macd"));

        let mut generator = SignalGenerator::new(features, strategy, sig_cfg);

        // Start the WebSocket server task.
        let server_handle = {
            let srv = Arc::clone(&server);
            tokio::spawn(async move {
                if let Err(e) = srv.serve_ws().await {
                    tracing::error!("signal server error: {}", e);
                }
            })
        };

        // Start the feed and processing loop.
        let signal_count = match self.config.feed.mode.as_str() {
            "mock" => {
                self.run_mock_feed(&mut generator, &server, discord.as_ref()).await?
            }
            "live" => {
                self.run_live_feed(&mut generator, &server, discord.as_ref()).await?
            }
            _ => {
                tracing::error!("unsupported feed mode: {}", self.config.feed.mode);
                return Err(anyhow::anyhow!(
                    "unsupported feed mode: {}",
                    self.config.feed.mode
                ));
            }
        };

        server_handle.abort();

        // Post status: server stopped.
        post_status(&self.config.status_webhook, false, &self.config.symbol).await;
        post_dashboard(
            &self.config.dashboard_webhook,
            &self.config.symbol,
            &self.config.feed.mode,
            &self.config.ws_addr,
            signal_count,
        ).await;

        Ok(())
    }

    async fn run_mock_feed(
        &self,
        generator: &mut SignalGenerator,
        server: &Arc<SignalServer>,
        discord: Option<&DiscordNotifier>,
    ) -> Result<u64> {
        let bars: Vec<Bar> = SyntheticBarSource::new(
            self.config.feed.mock_bars,
            Ts::from_millis(0),
            60_000_000_000, // 1 minute bars
            self.config.feed.mock_start_price,
            self.config.feed.mock_seed,
        )
        .collect();

        let delay = Duration::from_millis(self.config.feed.mock_delay_ms);
        let mut signal_count = 0u64;

        tracing::info!(
            "replaying {} synthetic bars (delay={}ms)",
            bars.len(),
            self.config.feed.mock_delay_ms
        );

        for (i, bar) in bars.iter().enumerate() {
            let now = Utc::now();

            if let Some(signal) = generator.on_bar(bar, now) {
                signal_count += 1;
                tracing::info!(
                    bar = i,
                    action = ?signal.action,
                    confidence = signal.confidence.value(),
                    symbol = %signal.symbol,
                    "SIGNAL #{} emitted",
                    signal_count
                );
                server.publish(signal.clone()).await;

                // Send to Discord.
                if let Some(notifier) = discord {
                    notifier.notify(&signal).await;
                }
            }

            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }

        tracing::info!(
            "feed replay complete: {} bars processed, {} signals emitted",
            bars.len(),
            signal_count
        );
        Ok(signal_count)
    }

    async fn run_live_feed(
        &self,
        generator: &mut SignalGenerator,
        server: &Arc<SignalServer>,
        discord: Option<&DiscordNotifier>,
    ) -> Result<u64> {
        let delay = Duration::from_millis(self.config.feed.mock_delay_ms);
        let mut signal_count = 0u64;
        let mut round = 1u64;

        tracing::info!(
            "live mode: continuous replay ({} bars per round, {}ms delay)",
            self.config.feed.mock_bars,
            self.config.feed.mock_delay_ms
        );

        loop {
            tracing::info!("--- Round {} ---", round);

            let bars: Vec<Bar> = SyntheticBarSource::new(
                self.config.feed.mock_bars,
                Ts::from_millis(0),
                60_000_000_000, // 1 minute bars
                self.config.feed.mock_start_price,
                self.config.feed.mock_seed + round, // Different seed each round
            )
            .collect();

            for (i, bar) in bars.iter().enumerate() {
                let now = Utc::now();

                if let Some(signal) = generator.on_bar(bar, now) {
                    signal_count += 1;
                    tracing::info!(
                        bar = i,
                        action = ?signal.action,
                        confidence = signal.confidence.value(),
                        symbol = %signal.symbol,
                        "SIGNAL #{} emitted",
                        signal_count
                    );

                    // Publish to WebSocket.
                    server.publish(signal.clone()).await;

                    // Send to Discord.
                    if let Some(notifier) = discord {
                        notifier.notify(&signal).await;
                    }
                }

                tokio::time::sleep(delay).await;
            }

            tracing::info!(
                "round {} complete: {} signals emitted so far",
                round,
                signal_count
            );

            // Update dashboard with current signal count.
            post_dashboard(
                &self.config.dashboard_webhook,
                &self.config.symbol,
                &self.config.feed.mode,
                &self.config.ws_addr,
                signal_count,
            ).await;

            round += 1;
        }
    }
}

/// Run a quick end-to-end pipeline without the WebSocket server (for testing).
/// Returns all signals generated from the synthetic bars.
pub async fn run_headless(config: &RuntimeConfig) -> Result<Vec<signal_model::Signal>> {
    let symbol: Symbol = config.symbol.clone().into();
    let sig_cfg = SignalGenConfig {
        min_confidence: config.signal.min_confidence,
        cooldown_bars: config.signal.cooldown_bars,
        ttl_seconds: config.signal.ttl_seconds,
        stop_atr_mult: config.signal.stop_atr_mult,
        tp_atr_mult: config.signal.tp_atr_mult,
        default_qty: config.signal.default_qty,
    };
    let strategy = MaCrossSignal::new(
        symbol.clone(),
        config.signal.fast_period,
        config.signal.slow_period,
        config.signal.atr_period,
    );

    let mut features = FeatureSet::new();
    features.add(Ema::new("ema_fast", config.signal.fast_period));
    features.add(Ema::new("ema_slow", config.signal.slow_period));
    features.add(Rsi::new("rsi_14", 14));
    features.add(Atr::new("atr_14", 14));

    let mut generator = SignalGenerator::new(features, strategy, sig_cfg);

    let bars: Vec<Bar> = SyntheticBarSource::new(
        config.feed.mock_bars,
        Ts::from_millis(0),
        60_000_000_000,
        config.feed.mock_start_price,
        config.feed.mock_seed,
    )
    .collect();

    let mut signals = Vec::new();
    for bar in &bars {
        let now = Utc::now();
        if let Some(sig) = generator.on_bar(bar, now) {
            signals.push(sig);
        }
    }

    Ok(signals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn headless_produces_signals() {
        let config = RuntimeConfig {
            feed: FeedSettings {
                mode: "mock".into(),
                mock_bars: 2000,
                mock_start_price: 4500.0,
                mock_seed: 42,
                mock_delay_ms: 0,
                ws_url: None,
            },
            signal: SignalSettings {
                fast_period: 5,
                slow_period: 20,
                atr_period: 14,
                min_confidence: 0.0, // accept all for test
                cooldown_bars: 3,
                ttl_seconds: 60,
                stop_atr_mult: 1.5,
                tp_atr_mult: 2.5,
                default_qty: 1,
            },
            ..Default::default()
        };

        let signals = run_headless(&config).await.unwrap();
        assert!(!signals.is_empty(), "should produce at least one signal");

        // Entry signals should have targets; exit signals should have entry price.
        for sig in &signals {
            assert!(sig.targets.entry.is_some());
            if sig.action.is_entry() {
                assert!(sig.targets.stop_loss.is_some());
                assert!(sig.targets.take_profit_1.is_some());
            }
        }
        // Should have both entries and exits.
        let entries = signals.iter().filter(|s| s.action.is_entry()).count();
        let exits = signals.iter().filter(|s| s.action.is_exit()).count();
        assert!(entries > 0, "should have entry signals");
        assert!(exits > 0, "should have exit signals");
    }

    #[tokio::test]
    async fn headless_is_deterministic() {
        let config = RuntimeConfig {
            feed: FeedSettings {
                mode: "mock".into(),
                mock_bars: 500,
                mock_start_price: 4500.0,
                mock_seed: 123,
                mock_delay_ms: 0,
                ws_url: None,
            },
            signal: SignalSettings {
                fast_period: 8,
                slow_period: 25,
                atr_period: 14,
                min_confidence: 0.0,
                cooldown_bars: 5,
                ttl_seconds: 60,
                stop_atr_mult: 1.5,
                tp_atr_mult: 2.5,
                default_qty: 1,
            },
            ..Default::default()
        };

        let signals_a = run_headless(&config).await.unwrap();
        let signals_b = run_headless(&config).await.unwrap();

        assert_eq!(signals_a.len(), signals_b.len());
        for (a, b) in signals_a.iter().zip(signals_b.iter()) {
            assert_eq!(a.action, b.action);
            assert_eq!(a.symbol, b.symbol);
            assert_eq!(a.targets.entry, b.targets.entry);
            assert_eq!(a.targets.stop_loss, b.targets.stop_loss);
        }
    }

    #[test]
    fn default_config_serializes() {
        let cfg = RuntimeConfig::default();
        let json = serde_json::to_string_pretty(&cfg).unwrap();
        assert!(json.contains("mock"));
        assert!(json.contains("ES"));
        let parsed: RuntimeConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.symbol, "ES");
    }
}
