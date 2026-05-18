//! Discord webhook integration with rich embed formatting.
//!
//! Sends entry/exit signals as Discord embeds with:
//! - Color coding (green for long entry, red for short entry, blue for exits)
//! - Contract name (e.g. "ES - E-mini S&P 500")
//! - Entry price, stop-loss, take-profit targets
//! - On exit: realized P&L with dollar amount and ticks
//! - Confidence meter and urgency badge

use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Serialize;
use signal_model::{Signal, SignalAction, Urgency};
use std::collections::HashMap;
use std::sync::Mutex;
use tracing;

/// Tracks open positions for P&L calculation on exit.
#[derive(Debug, Clone)]
struct OpenPosition {
    entry_price: f64,
    action: SignalAction,
    qty: i64,
    entered_at: DateTime<Utc>,
}

/// Discord notifier with position tracking for P&L on exits.
pub struct DiscordNotifier {
    webhook_url: String,
    client: Client,
    positions: Mutex<HashMap<String, OpenPosition>>,
}

/// CME futures contract metadata for display.
#[allow(dead_code)]
struct ContractInfo {
    name: &'static str,
    tick_size: f64,
    tick_value: f64,
    point_value: f64,
}

fn contract_info(symbol: &str) -> ContractInfo {
    match symbol.to_uppercase().as_str() {
        "ES" => ContractInfo {
            name: "E-mini S&P 500",
            tick_size: 0.25,
            tick_value: 12.50,
            point_value: 50.0,
        },
        "NQ" => ContractInfo {
            name: "E-mini NASDAQ-100",
            tick_size: 0.25,
            tick_value: 5.00,
            point_value: 20.0,
        },
        "YM" => ContractInfo {
            name: "E-mini Dow",
            tick_size: 1.0,
            tick_value: 5.00,
            point_value: 5.0,
        },
        "RTY" => ContractInfo {
            name: "E-mini Russell 2000",
            tick_size: 0.10,
            tick_value: 5.00,
            point_value: 50.0,
        },
        "CL" => ContractInfo {
            name: "Crude Oil",
            tick_size: 0.01,
            tick_value: 10.00,
            point_value: 1000.0,
        },
        "GC" => ContractInfo {
            name: "Gold",
            tick_size: 0.10,
            tick_value: 10.00,
            point_value: 100.0,
        },
        "MES" => ContractInfo {
            name: "Micro E-mini S&P 500",
            tick_size: 0.25,
            tick_value: 1.25,
            point_value: 5.0,
        },
        "MNQ" => ContractInfo {
            name: "Micro E-mini NASDAQ-100",
            tick_size: 0.25,
            tick_value: 0.50,
            point_value: 2.0,
        },
        _ => ContractInfo {
            name: "Futures Contract",
            tick_size: 0.25,
            tick_value: 12.50,
            point_value: 50.0,
        },
    }
}

/// Discord embed color codes.
const COLOR_LONG_ENTRY: u32 = 0x00C853;   // Green
const COLOR_SHORT_ENTRY: u32 = 0xFF1744;  // Red
const COLOR_EXIT: u32 = 0x8c6aab;         // Purple
const COLOR_PROFIT: u32 = 0x00E676;       // Light green
const COLOR_LOSS: u32 = 0xFF5252;         // Light red

/// Discord webhook embed structures.
#[derive(Serialize)]
struct DiscordPayload {
    embeds: Vec<DiscordEmbed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
}

#[derive(Serialize)]
struct DiscordEmbed {
    title: String,
    description: String,
    color: u32,
    fields: Vec<EmbedField>,
    footer: EmbedFooter,
    timestamp: String,
}

#[derive(Serialize)]
struct EmbedField {
    name: String,
    value: String,
    inline: bool,
}

#[derive(Serialize)]
struct EmbedFooter {
    text: String,
}

impl DiscordNotifier {
    /// Create a new Discord notifier.
    pub fn new(webhook_url: String) -> Self {
        Self {
            webhook_url,
            client: Client::new(),
            positions: Mutex::new(HashMap::new()),
        }
    }

    /// Send a signal to Discord with rich formatting.
    pub async fn notify(&self, signal: &Signal) {
        let payload = if signal.action.is_exit() {
            self.build_exit_payload(signal)
        } else {
            self.build_entry_payload(signal)
        };

        // Retry up to 3 times with rate-limit backoff.
        for attempt in 0..3 {
            match self
                .client
                .post(&self.webhook_url)
                .json(&payload)
                .send()
                .await
            {
                Ok(resp) => {
                    if resp.status().is_success() {
                        tracing::info!(
                            signal_id = %signal.id,
                            "discord notification sent"
                        );
                        return;
                    } else if resp.status().as_u16() == 429 {
                        // Rate limited — wait and retry.
                        let retry_after = resp
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<f64>().ok())
                            .unwrap_or(1.0);
                        tracing::warn!(
                            attempt,
                            retry_after_s = retry_after,
                            "discord rate limited, retrying"
                        );
                        tokio::time::sleep(std::time::Duration::from_secs_f64(retry_after))
                            .await;
                        continue;
                    } else {
                        tracing::warn!(
                            status = resp.status().as_u16(),
                            "discord webhook returned non-success"
                        );
                        return;
                    }
                }
                Err(e) => {
                    tracing::error!(attempt, "discord webhook failed: {}", e);
                    if attempt < 2 {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    }
                }
            }
        }
    }

    fn build_entry_payload(&self, signal: &Signal) -> DiscordPayload {
        let sym = signal.symbol.as_str();
        let info = contract_info(sym);

        let (direction, emoji, color) = match signal.action {
            SignalAction::EnterLong => ("LONG", "🟢", COLOR_LONG_ENTRY),
            SignalAction::EnterShort => ("SHORT", "🔴", COLOR_SHORT_ENTRY),
            SignalAction::ScaleIn => ("SCALE IN", "➕", COLOR_LONG_ENTRY),
            _ => ("ENTRY", "📊", COLOR_LONG_ENTRY),
        };

        let urgency_badge = match signal.urgency {
            Urgency::Critical => "🚨 CRITICAL",
            Urgency::High => "⚡ HIGH",
            Urgency::Normal => "📌 NORMAL",
            Urgency::Low => "💤 LOW",
        };

        let entry_price = signal
            .targets
            .entry
            .map(|p| p.value())
            .unwrap_or(0.0);
        let stop = signal
            .targets
            .stop_loss
            .map(|p| p.value())
            .unwrap_or(0.0);
        let tp1 = signal
            .targets
            .take_profit_1
            .map(|p| p.value())
            .unwrap_or(0.0);
        let qty = signal
            .targets
            .suggested_qty
            .map(|q| q.value())
            .unwrap_or(1);

        let confidence_bar = self.confidence_bar(signal.confidence.value());

        // Calculate risk/reward
        let risk = (entry_price - stop).abs();
        let reward = (tp1 - entry_price).abs();
        let rr_ratio = if risk > 0.0 { reward / risk } else { 0.0 };

        // Dollar risk
        let dollar_risk = risk * info.point_value * qty as f64;
        let dollar_reward = reward * info.point_value * qty as f64;

        let title = format!("{} {} ENTRY — {} ({})", emoji, direction, sym, info.name);
        let description = format!(
            "**{}** signal detected with **{:.0}%** confidence\nUrgency: {}",
            direction,
            signal.confidence.value() * 100.0,
            urgency_badge
        );

        let mut fields = vec![
            EmbedField {
                name: "📍 Entry Price".into(),
                value: format!("`{:.2}`", entry_price),
                inline: true,
            },
            EmbedField {
                name: "🛑 Stop Loss".into(),
                value: format!("`{:.2}`", stop),
                inline: true,
            },
            EmbedField {
                name: "🎯 Take Profit".into(),
                value: format!("`{:.2}`", tp1),
                inline: true,
            },
            EmbedField {
                name: "📊 Contracts".into(),
                value: format!("`{}`", qty),
                inline: true,
            },
            EmbedField {
                name: "⚖️ Risk/Reward".into(),
                value: format!("`1:{:.1}`", rr_ratio),
                inline: true,
            },
            EmbedField {
                name: "💰 Risk / Target".into(),
                value: format!("`-${:.0} / +${:.0}`", dollar_risk, dollar_reward),
                inline: true,
            },
            EmbedField {
                name: "📈 Confidence".into(),
                value: confidence_bar,
                inline: false,
            },
        ];

        if let Some(ref note) = signal.context.note {
            fields.push(EmbedField {
                name: "📝 Analysis".into(),
                value: note.clone(),
                inline: false,
            });
        }

        // Track position for P&L on exit.
        if let Ok(mut positions) = self.positions.lock() {
            positions.insert(
                sym.to_string(),
                OpenPosition {
                    entry_price,
                    action: signal.action,
                    qty,
                    entered_at: signal.generated_at,
                },
            );
        }

        DiscordPayload {
            content: None,
            embeds: vec![DiscordEmbed {
                title,
                description,
                color,
                fields,
                footer: EmbedFooter {
                    text: format!(
                        "Signal ID: {} • Expires in {}s",
                        signal.id,
                        signal.ttl_seconds(Utc::now())
                    ),
                },
                timestamp: signal.generated_at.to_rfc3339(),
            }],
        }
    }

    fn build_exit_payload(&self, signal: &Signal) -> DiscordPayload {
        let sym = signal.symbol.as_str();
        let info = contract_info(sym);

        let exit_price = signal
            .targets
            .entry
            .map(|p| p.value())
            .unwrap_or(0.0);

        // Look up the open position for P&L.
        let pnl_info = if let Ok(mut positions) = self.positions.lock() {
            positions.remove(sym).map(|pos| {
                let direction_mult = match pos.action {
                    SignalAction::EnterLong => 1.0,
                    SignalAction::EnterShort => -1.0,
                    _ => 1.0,
                };
                let points = (exit_price - pos.entry_price) * direction_mult;
                let dollar_pnl = points * info.point_value * pos.qty as f64;
                let ticks = points / info.tick_size;
                let hold_duration = Utc::now()
                    .signed_duration_since(pos.entered_at)
                    .num_seconds();
                (pos.entry_price, pos.qty, dollar_pnl, points, ticks, hold_duration)
            })
        } else {
            None
        };

        let (color, pnl_emoji, pnl_text, dollar_pnl) = match &pnl_info {
            Some((_, _, pnl, points, ticks, _)) if *pnl >= 0.0 => (
                COLOR_PROFIT,
                "💚",
                format!(
                    "**+${:.2}** ({:+.2} pts / {:+.0} ticks)",
                    pnl, points, ticks
                ),
                *pnl,
            ),
            Some((_, _, pnl, points, ticks, _)) => (
                COLOR_LOSS,
                "💔",
                format!(
                    "**-${:.2}** ({:+.2} pts / {:+.0} ticks)",
                    pnl.abs(),
                    points,
                    ticks
                ),
                *pnl,
            ),
            None => (COLOR_EXIT, "📊", "P&L unavailable (no tracked entry)".into(), 0.0),
        };

        let exit_direction = match signal.action {
            SignalAction::ExitLong => "EXIT LONG",
            SignalAction::ExitShort => "EXIT SHORT",
            SignalAction::ScaleOut => "SCALE OUT",
            _ => "EXIT",
        };

        let title = format!(
            "🏁 {} — {} ({}) {}",
            exit_direction, sym, info.name, pnl_emoji
        );

        let result_line = if dollar_pnl >= 0.0 {
            format!("✅ **WINNER** — Would have made **+${:.2}**", dollar_pnl)
        } else {
            format!("❌ **LOSER** — Would have lost **-${:.2}**", dollar_pnl.abs())
        };

        let description = format!("{}\n\n{}", result_line, pnl_text);

        let mut fields = vec![
            EmbedField {
                name: "📍 Exit Price".into(),
                value: format!("`{:.2}`", exit_price),
                inline: true,
            },
        ];

        if let Some((entry_price, qty, _, _, _, hold_secs)) = pnl_info {
            fields.push(EmbedField {
                name: "📍 Entry Price".into(),
                value: format!("`{:.2}`", entry_price),
                inline: true,
            });
            fields.push(EmbedField {
                name: "📊 Contracts".into(),
                value: format!("`{}`", qty),
                inline: true,
            });
            fields.push(EmbedField {
                name: "⏱️ Hold Time".into(),
                value: format_duration(hold_secs),
                inline: true,
            });
        }

        DiscordPayload {
            content: None,
            embeds: vec![DiscordEmbed {
                title,
                description,
                color,
                fields,
                footer: EmbedFooter {
                    text: format!("Signal ID: {} • Trade closed", signal.id),
                },
                timestamp: signal.generated_at.to_rfc3339(),
            }],
        }
    }

    fn confidence_bar(&self, confidence: f64) -> String {
        let filled = (confidence * 10.0).round() as usize;
        let empty = 10 - filled;
        let bar: String = "🟩".repeat(filled) + &"⬜".repeat(empty);
        format!("`{:.0}%` {}", confidence * 100.0, bar)
    }
}

fn format_duration(seconds: i64) -> String {
    if seconds < 60 {
        format!("`{}s`", seconds)
    } else if seconds < 3600 {
        format!("`{}m {}s`", seconds / 60, seconds % 60)
    } else {
        format!(
            "`{}h {}m`",
            seconds / 3600,
            (seconds % 3600) / 60
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use core_types::{Price, Qty};
    use signal_model::{Confidence, SignalContext, SignalId, Targets};

    fn make_entry_signal() -> Signal {
        let now = Utc::now();
        Signal {
            id: SignalId::new(),
            generated_at: now,
            expires_at: now + Duration::seconds(120),
            symbol: "ES".into(),
            action: SignalAction::EnterLong,
            confidence: Confidence::new(0.85),
            urgency: Urgency::High,
            targets: Targets {
                entry: Some(Price::new(5650.25)),
                stop_loss: Some(Price::new(5644.00)),
                take_profit_1: Some(Price::new(5662.50)),
                take_profit_2: None,
                suggested_qty: Some(Qty::new(2)),
            },
            strategy: "ma_cross".into(),
            context: SignalContext {
                features: vec![
                    ("fast_ema".into(), 5651.0),
                    ("slow_ema".into(), 5648.0),
                ],
                note: Some("EMA bullish crossover confirmed with rising momentum".into()),
            },
        }
    }

    fn make_exit_signal() -> Signal {
        let now = Utc::now();
        Signal {
            id: SignalId::new(),
            generated_at: now,
            expires_at: now + Duration::seconds(60),
            symbol: "ES".into(),
            action: SignalAction::ExitLong,
            confidence: Confidence::new(0.75),
            urgency: Urgency::Normal,
            targets: Targets {
                entry: Some(Price::new(5662.00)),
                stop_loss: None,
                take_profit_1: None,
                take_profit_2: None,
                suggested_qty: Some(Qty::new(2)),
            },
            strategy: "ma_cross".into(),
            context: SignalContext::default(),
        }
    }

    #[test]
    fn entry_payload_has_correct_structure() {
        let notifier = DiscordNotifier::new("http://test.invalid/webhook".into());
        let signal = make_entry_signal();
        let payload = notifier.build_entry_payload(&signal);

        assert_eq!(payload.embeds.len(), 1);
        let embed = &payload.embeds[0];
        assert!(embed.title.contains("LONG ENTRY"));
        assert!(embed.title.contains("ES"));
        assert!(embed.title.contains("E-mini S&P 500"));
        assert!(embed.description.contains("85%"));
        assert!(embed.fields.len() >= 6);
    }

    #[test]
    fn exit_payload_calculates_pnl() {
        let notifier = DiscordNotifier::new("http://test.invalid/webhook".into());

        // First track an entry.
        let entry = make_entry_signal();
        let _ = notifier.build_entry_payload(&entry);

        // Now exit at a higher price.
        let exit = make_exit_signal();
        let payload = notifier.build_exit_payload(&exit);

        let embed = &payload.embeds[0];
        assert!(embed.title.contains("EXIT LONG"));
        // Should show profit: (5662.00 - 5650.25) * 50.0 * 2 = $1175.00
        assert!(embed.description.contains("WINNER"));
        assert!(embed.color == COLOR_PROFIT);
    }

    #[test]
    fn exit_without_entry_shows_unavailable() {
        let notifier = DiscordNotifier::new("http://test.invalid/webhook".into());
        let exit = make_exit_signal();
        // No entry tracked for NQ.
        let mut exit_nq = exit;
        exit_nq.symbol = "NQ".into();
        let payload = notifier.build_exit_payload(&exit_nq);

        let embed = &payload.embeds[0];
        assert!(embed.description.contains("unavailable"));
    }

    #[test]
    fn confidence_bar_renders() {
        let notifier = DiscordNotifier::new("http://test.invalid/webhook".into());
        let bar = notifier.confidence_bar(0.7);
        assert!(bar.contains("70%"));
        assert!(bar.contains("🟩"));
    }

    #[test]
    fn contract_info_es() {
        let info = contract_info("ES");
        assert_eq!(info.name, "E-mini S&P 500");
        assert_eq!(info.point_value, 50.0);
        assert_eq!(info.tick_size, 0.25);
    }
}

// ---------------------------------------------------------------------------
// Discord control/status/backtest functions (no position tracking)
// ---------------------------------------------------------------------------

/// Post a status message to the status channel.
pub async fn post_status(webhook_url: &str, is_running: bool, symbol: &str) {
    if webhook_url.is_empty() {
        return;
    }

    let (color, title, description) = if is_running {
        (
            0x00C853,
            format!("🟢 Signal Server RUNNING — {}", symbol),
            "The signal server is actively processing market data and sending signals.".into(),
        )
    } else {
        (
            0xFF1744,
            format!("🔴 Signal Server STOPPED — {}", symbol),
            "The signal server is not running. No signals are being generated.".into(),
        )
    };

    let payload = DiscordPayload {
        content: None,
        embeds: vec![DiscordEmbed {
            title,
            description,
            color,
            fields: vec![],
            footer: EmbedFooter {
                text: Utc::now().to_rfc3339(),
            },
            timestamp: Utc::now().to_rfc3339(),
        }],
    };

    let client = Client::new();
    let _ = client.post(webhook_url).json(&payload).send().await;
}

/// Post a dashboard control panel to the dashboard channel.
pub async fn post_dashboard(
    webhook_url: &str,
    symbol: &str,
    mode: &str,
    ws_addr: &str,
    signal_count: u64,
) {
    if webhook_url.is_empty() {
        return;
    }

    let payload = DiscordPayload {
        content: None,
        embeds: vec![DiscordEmbed {
            title: format!("📊 Signal Dashboard — {}", symbol),
            description: format!(
                "Current status and controls for the signal generation server.\n\n\
                **Mode:** {}\n\
                **WebSocket:** {}\n\
                **Signals emitted:** {}\n\n\
                *Use CLI commands to control the server:*",
                mode, ws_addr, signal_count
            ),
            color: 0x2979FF,
            fields: vec![
                EmbedField {
                    name: "🟢 Start server".into(),
                    value: "`tp serve --config config.json`".into(),
                    inline: false,
                },
                EmbedField {
                    name: "🔴 Stop server".into(),
                    value: "Press Ctrl+C in the terminal".into(),
                    inline: false,
                },
                EmbedField {
                    name: "📈 Check status".into(),
                    value: "`tp dump-config` to view settings".into(),
                    inline: false,
                },
                EmbedField {
                    name: "🧪 Run backtest".into(),
                    value: "`tp backtest-report --seed 42`".into(),
                    inline: false,
                },
            ],
            footer: EmbedFooter {
                text: "Auto-updates on server start/stop".into(),
            },
            timestamp: Utc::now().to_rfc3339(),
        }],
    };

    let client = Client::new();
    let _ = client.post(webhook_url).json(&payload).send().await;
}

/// Post a backtest report to the backtest channel.
pub async fn post_backtest_report(
    webhook_url: &str,
    symbol: &str,
    seed: u64,
    total_pnl: f64,
    win_rate: f64,
    signal_count: usize,
    best_trade: f64,
    worst_trade: f64,
) {
    if webhook_url.is_empty() {
        return;
    }

    let color = if total_pnl >= 0.0 { 0x00E676 } else { 0xFF5252 };

    let payload = DiscordPayload {
        content: None,
        embeds: vec![DiscordEmbed {
            title: format!("🧪 Backtest Report — {}", symbol),
            description: format!(
                "Backtest results for seed `{}`. {} signals evaluated.",
                seed, signal_count
            ),
            color,
            fields: vec![
                EmbedField {
                    name: "💰 Total P&L".into(),
                    value: format!("`${:+.2}`", total_pnl),
                    inline: true,
                },
                EmbedField {
                    name: "📊 Win Rate".into(),
                    value: format!("`{:.1}%`", win_rate * 100.0),
                    inline: true,
                },
                EmbedField {
                    name: "📈 Best Trade".into(),
                    value: format!("`+{:.2}`", best_trade),
                    inline: true,
                },
                EmbedField {
                    name: "📉 Worst Trade".into(),
                    value: format!("`{:.2}`", worst_trade),
                    inline: true,
                },
                EmbedField {
                    name: "📊 Signals".into(),
                    value: format!("`{}`", signal_count),
                    inline: true,
                },
            ],
            footer: EmbedFooter {
                text: "Historical simulation — not live trading".into(),
            },
            timestamp: Utc::now().to_rfc3339(),
        }],
    };

    let client = Client::new();
    let _ = client.post(webhook_url).json(&payload).send().await;
}
