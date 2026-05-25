//! Bloomberg-terminal aesthetic dashboard server embedding HTML/CSS/JS and proxying WS feeds.

use rand::Rng;
use rust_embed::RustEmbed;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::protocol::Message;
use std::sync::Arc;
use strategy_api::Strategy;

#[derive(RustEmbed)]
#[folder = "static/"]
struct Asset;

// ---------------------------------------------------------------------------
// Live Paper Execution Engine (Free Tier)
// ---------------------------------------------------------------------------

/// Tracks live paper-trading state for the simulated feed.
struct LiveExecutionState {
    active: bool,
    symbol: String,
    strategy: MultiStrategyConsensusStrategy,
    rules: prop_rules::PropRules,
    classifier: regime_filter::RegimeClassifier,
    cash: f64,
    equity: f64,
    position_qty: i64,
    realized_pnl: f64,
    unrealized_pnl: f64,
    entry_price: f64,
    trade_count: u64,
    wins: u64,
    max_drawdown: f64,
    peak_equity: f64,
    trades_log: Vec<serde_json::Value>,
    discord_webhook_url: Option<String>,
    recent_bars: Vec<event_model::Bar>,
    day_start_pnl: f64,
    day_date: String,
    daily_fills: Vec<serde_json::Value>,
    confidence_sims: Vec<(f64, f64)>, // (confidence_level, running_pnl)
}

impl LiveExecutionState {
    fn new(symbol: String, fast: usize, slow: usize, qty: i64, cash: f64, confidence: f64) -> Self {
        let rules_cfg = prop_rules::PropRulesConfig::typical_50k_eval();
        let rules = prop_rules::PropRules::new(rules_cfg);
        let classifier = regime_filter::RegimeClassifier::default_es();
        let regimes = Arc::new(Vec::new());
        let strategy = MultiStrategyConsensusStrategy {
            strategy_id: core_types::ids::StrategyId::new("live-consensus"),
            symbol: symbol.clone(),
            fast,
            slow,
            qty,
            confidence_threshold: confidence,
            regimes,
            idx: 0,
            fast_ma_acc: 0.0,
            slow_ma_acc: 0.0,
            volume_profile: volume_profile::VolumeProfile::new(0.25),
            orb_high: f64::NEG_INFINITY,
            orb_low: f64::INFINITY,
            bar_count: 0,
            current_position_qty: 0,
            rsi_period: 14,
            rsi_avg_gain: 0.0,
            rsi_avg_loss: 0.0,
            rsi_prev_close: 0.0,
            rsi_count: 0,
            bb_period: 20,
            bb_num_std: 2.0,
            bb_closes: std::collections::VecDeque::with_capacity(20),
            vwap_cum_vol: 0.0,
            vwap_cum_pv: 0.0,
            vwap_cum_pv2: 0.0,
            vwap_count: 0,
            live_regime_snap: None,
            atr_period: 14,
            atr_sum: 0.0,
            atr_prev_close: 0.0,
            atr_count: 0,
            atr_value: 0.0,
            bars_since_signal: 0,
            flatten_cooldown: 4,
            entry_price: 0.0,
            best_price_since_entry: 0.0,
            trailing_stop_atr_mult: 1.5,
            prev_fast_above_slow: None,
            max_hold_bars: 25,
            bars_in_position: 0,
        };
        Self {
            active: false,
            symbol,
            strategy,
            rules,
            classifier,
            cash,
            equity: cash,
            position_qty: 0,
            realized_pnl: 0.0,
            unrealized_pnl: 0.0,
            entry_price: 0.0,
            trade_count: 0,
            wins: 0,
            max_drawdown: 0.0,
            peak_equity: cash,
            trades_log: Vec::new(),
            discord_webhook_url: None,
            recent_bars: Vec::new(),
            day_start_pnl: 0.0,
            day_date: chrono::Utc::now().format("%Y-%m-%d").to_string(),
            daily_fills: Vec::new(),
            confidence_sims: vec![(0.30, 0.0), (0.40, 0.0), (0.50, 0.0), (0.60, 0.0), (0.70, 0.0), (0.80, 0.0)],
        }
    }

    fn reset(&mut self, fast: usize, slow: usize, qty: i64, cash: f64, confidence: f64) {
        *self = Self::new(self.symbol.clone(), fast, slow, qty, cash, confidence);
    }

    /// Process one bar through the strategy engine and simulate fills.
    fn on_bar(&mut self, bar: &event_model::Bar, ts: core_types::Ts) -> Vec<serde_json::Value> {
        let mut events = Vec::new();
        self.recent_bars.push(*bar);
        let price = bar.close.value();

        // Daily PnL reset: detect new day
        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        if today != self.day_date {
            self.day_start_pnl = self.realized_pnl;
            self.day_date = today;
            self.daily_fills.clear();
        }

        // Update live regime
        let snap = self.classifier.on_bar(bar, None);
        self.strategy.live_regime_snap = Some(snap);

        // Build strategy context
        let meta = core_types::InstrumentMeta::es_like();
        let ctx = strategy_api::StrategyCtx {
            ts,
            meta: &meta,
            poc: self.strategy.volume_profile.point_of_control().map(|(p, _)| p),
            vah: None,
            val: None,
            vwap: None,
        };

        let mut intents = Vec::new();
        self.strategy.on_bar(&ctx, bar, &mut intents);

        for intent in intents {
            // Simulate fill at market price
            let fill_price = price;
            let fill_qty = intent.qty.value();
            let tag = intent.client_tag.as_str();

            if intent.side == core_types::Side::Buy {
                if self.position_qty < 0 {
                    // Cover short
                    let pnl = (self.entry_price - fill_price) * self.position_qty.abs() as f64;
                    self.realized_pnl += pnl;
                    if pnl > 0.0 { self.wins += 1; }
                    let exit_type = match tag {
                        "profit-target" => "TP",
                        "stop-loss" => "SL",
                        "time-exit" => "TIME",
                        _ => "EXIT",
                    };
                    events.push(serde_json::json!({
                        "type": "FILL",
                        "side": "COVER",
                        "exit_type": exit_type,
                        "qty": self.position_qty.abs(),
                        "price": fill_price,
                        "pnl": pnl,
                        "ts": ts.nanos()
                    }));
                    self.position_qty = 0;
                    self.trade_count += 1;
                }
                if fill_qty > 0 && self.position_qty <= 0 {
                    // Open long
                    self.entry_price = fill_price;
                    self.position_qty += fill_qty;
                    events.push(serde_json::json!({
                        "type": "FILL",
                        "side": "LONG",
                        "exit_type": null,
                        "qty": fill_qty,
                        "price": fill_price,
                        "ts": ts.nanos()
                    }));
                }
            } else {
                if self.position_qty > 0 {
                    // Close long
                    let pnl = (fill_price - self.entry_price) * self.position_qty as f64;
                    self.realized_pnl += pnl;
                    if pnl > 0.0 { self.wins += 1; }
                    let exit_type = match tag {
                        "profit-target" => "TP",
                        "stop-loss" => "SL",
                        "time-exit" => "TIME",
                        _ => "EXIT",
                    };
                    events.push(serde_json::json!({
                        "type": "FILL",
                        "side": "EXIT_LONG",
                        "exit_type": exit_type,
                        "qty": self.position_qty,
                        "price": fill_price,
                        "pnl": pnl,
                        "ts": ts.nanos()
                    }));
                    self.position_qty = 0;
                    self.trade_count += 1;
                }
                if fill_qty > 0 && self.position_qty >= 0 {
                    // Open short
                    self.entry_price = fill_price;
                    self.position_qty -= fill_qty;
                    events.push(serde_json::json!({
                        "type": "FILL",
                        "side": "SHORT",
                        "exit_type": null,
                        "qty": fill_qty,
                        "price": fill_price,
                        "ts": ts.nanos()
                    }));
                }
            }
        }

        // Update unrealized PnL and equity
        if self.position_qty > 0 {
            self.unrealized_pnl = (price - self.entry_price) * self.position_qty as f64;
        } else if self.position_qty < 0 {
            self.unrealized_pnl = (self.entry_price - price) * self.position_qty.abs() as f64;
        } else {
            self.unrealized_pnl = 0.0;
        }
        self.equity = self.cash + self.realized_pnl + self.unrealized_pnl;
        self.peak_equity = self.peak_equity.max(self.equity);
        let dd = self.peak_equity - self.equity;
        self.max_drawdown = self.max_drawdown.max(dd);

        let daily_pnl = self.realized_pnl - self.day_start_pnl;

        // Add position update event
        events.push(serde_json::json!({
            "type": "POSITION",
            "qty": self.position_qty,
            "unrealized_pnl": self.unrealized_pnl,
            "realized_pnl": self.realized_pnl,
            "daily_pnl": daily_pnl,
            "equity": self.equity,
            "max_drawdown": self.max_drawdown,
            "trade_count": self.trade_count,
            "win_rate": if self.trade_count > 0 { self.wins as f64 / self.trade_count as f64 } else { 0.0 }
        }));

        events
    }

    fn status_json(&self) -> serde_json::Value {
        let daily_pnl = self.realized_pnl - self.day_start_pnl;
        serde_json::json!({
            "active": self.active,
            "symbol": self.symbol,
            "position_qty": self.position_qty,
            "realized_pnl": self.realized_pnl,
            "unrealized_pnl": self.unrealized_pnl,
            "daily_pnl": daily_pnl,
            "equity": self.equity,
            "max_drawdown": self.max_drawdown,
            "trade_count": self.trade_count,
            "win_rate": if self.trade_count > 0 { self.wins as f64 / self.trade_count as f64 } else { 0.0 },
            "model_params": {
                "fast": self.strategy.fast,
                "slow": self.strategy.slow,
                "confidence": self.strategy.confidence_threshold
            },
            "confidence_sims": self.confidence_sims.iter().map(|(c, p)| {
                serde_json::json!({"confidence": c, "pnl": p})
            }).collect::<Vec<_>>(),
            "daily_fills": self.daily_fills,
            "trades": self.trades_log
        })
    }
}

fn simulate_pnl_at_confidence(bars: &[event_model::Bar], confidence: f64) -> f64 {
    let mut sim = LiveExecutionState::new("ES".to_string(), 10, 30, 1, 50000.0, confidence);
    for bar in bars {
        let _ = sim.on_bar(bar, bar.ts);
    }
    sim.realized_pnl
}

/// Aggregate 1-minute bars into higher timeframe bars (e.g. 15m).
fn aggregate_bars(bars: &[event_model::Bar], timeframe_min: i64) -> Vec<event_model::Bar> {
    if bars.is_empty() || timeframe_min <= 1 {
        return bars.to_vec();
    }
    let window_ns = timeframe_min * 60 * 1_000_000_000;
    let mut result = Vec::new();
    let mut current_window: i64 = bars[0].ts.nanos() / window_ns;
    let mut open = bars[0].open.value();
    let mut high = bars[0].high.value();
    let mut low = bars[0].low.value();
    let mut close = bars[0].close.value();
    let mut volume = bars[0].volume;
    let mut ts = bars[0].ts;

    for bar in bars.iter().skip(1) {
        let window = bar.ts.nanos() / window_ns;
        if window == current_window {
            high = high.max(bar.high.value());
            low = low.min(bar.low.value());
            close = bar.close.value();
            volume += bar.volume;
        } else {
            result.push(event_model::Bar {
                ts,
                duration_ns: window_ns,
                open: core_types::Price::new(open),
                high: core_types::Price::new(high),
                low: core_types::Price::new(low),
                close: core_types::Price::new(close),
                volume,
            });
            current_window = window;
            ts = bar.ts;
            open = bar.open.value();
            high = bar.high.value();
            low = bar.low.value();
            close = bar.close.value();
            volume = bar.volume;
        }
    }
    // Push final bar
    result.push(event_model::Bar {
        ts,
        duration_ns: window_ns,
        open: core_types::Price::new(open),
        high: core_types::Price::new(high),
        low: core_types::Price::new(low),
        close: core_types::Price::new(close),
        volume,
    });
    result
}

/// High-performance embedded server hosting both Bloomberg UI and WebSocket proxy.
pub struct DashboardServer {
    addr: String,
    live_state: Arc<tokio::sync::Mutex<LiveExecutionState>>,
    tradovate_client: Arc<tokio::sync::Mutex<tradovate::TradovateClient>>,
}

impl DashboardServer {
    pub fn new(host: &str, port: u16) -> Self {
        let live_state = Arc::new(tokio::sync::Mutex::new(
            LiveExecutionState::new("ES".to_string(), 14, 35, 1, 50000.0, 0.42)
        ));
        let tradovate_client = Arc::new(tokio::sync::Mutex::new(
            tradovate::TradovateClient::new_mock(50000.0)
        ));
        Self {
            addr: format!("{}:{}", host, port),
            live_state,
            tradovate_client,
        }
    }

    /// Launch dashboard listening task.
    pub async fn run(&self) -> Result<(), Box<dyn std::error::Error>> {
        // Load secrets from .env file (gitignored)
        let _ = dotenvy::dotenv();

        let listener = TcpListener::bind(&self.addr).await?;
        println!("Dashboard running at http://{}", self.addr);

        // Spawn 3-hour Discord summary task
        let summary_state = self.live_state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(3 * 3600));
            interval.tick().await; // skip immediate first tick
            loop {
                interval.tick().await;
                let mut state = summary_state.lock().await;
                if !state.recent_bars.is_empty() && state.discord_webhook_url.is_some() {
                    let url = state.discord_webhook_url.clone().unwrap();
                    let bars = state.recent_bars.clone();
                    let symbol = state.symbol.clone();
                    let current_pnl = state.realized_pnl;
                    let current_conf = state.strategy.confidence_threshold;
                    state.recent_bars.clear();
                    drop(state);

                    let conf_levels = [0.50_f64, 0.60, 0.70, 0.80, 0.90];
                    let mut fields = Vec::new();
                    for &conf in &conf_levels {
                        let pnl = simulate_pnl_at_confidence(&bars, conf);
                        let emoji = if pnl >= 0.0 { "🟢" } else { "🔴" };
                        fields.push(serde_json::json!({
                            "name": format!("Confidence {:.0}%", conf * 100.0),
                            "value": format!("{} ${:.2}", emoji, pnl),
                            "inline": true
                        }));
                    }
                    fields.push(serde_json::json!({
                        "name": format!("Live ({:.0}%)", current_conf * 100.0),
                        "value": format!("${:.2}", current_pnl),
                        "inline": true
                    }));

                    let embed = serde_json::json!({
                        "embeds": [{
                            "title": format!("3-Hour Performance Summary – {}", symbol),
                            "description": "Hypothetical PnL if following signals at different confidence thresholds (last 3 hours)",
                            "color": 0x00B0FF,
                            "fields": fields,
                            "footer": {"text": "SleepingLucid Trading Platform"},
                            "timestamp": chrono::Utc::now().to_rfc3339()
                        }]
                    });
                    let client = reqwest::Client::new();
                    let _ = client.post(&url)
                        .header("Content-Type", "application/json")
                        .json(&embed)
                        .send()
                        .await;
                } else {
                    drop(state);
                }
            }
        });

        while let Ok((stream, client_addr)) = listener.accept().await {
            let live_state = self.live_state.clone();
            let tradovate_client = self.tradovate_client.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_connection(stream, live_state, tradovate_client).await {
                    eprintln!("Error handling dashboard connection from {}: {}", client_addr, e);
                }
            });
        }
        Ok(())
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    live_state: Arc<tokio::sync::Mutex<LiveExecutionState>>,
    tradovate_client: Arc<tokio::sync::Mutex<tradovate::TradovateClient>>,
) -> Result<(), Box<dyn std::error::Error>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut buf = [0u8; 1024];
    let bytes = stream.read(&mut buf).await?;
    if bytes == 0 {
        return Ok(());
    }

    let request = String::from_utf8_lossy(&buf[..bytes]);
    let first_line = request.lines().next().unwrap_or("");
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }

    let method = parts[0];
    let path = parts[1];

    // Check for WebSocket upgrade request
    if request.contains("Upgrade: websocket") {
        let ws_stream = tokio_tungstenite::accept_async(stream).await?;
        let (mut write, mut read) = futures_util::StreamExt::split(ws_stream);
        
        println!("WebSocket client subscribed to dashboard feed.");

        // Loop to broadcast simulated portfolio/order updates at 1-second intervals
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(1000));
        let mut second_counter = 0;
        let base_price = 7470.0;
        
        // Active Volume Profile
        let mut profile = volume_profile::VolumeProfile::new(0.25);
        
        // Current active 5s bar fields
        let mut open_p = base_price;
        let mut high_p = base_price;
        let mut low_p = base_price;
        let mut close_p = base_price;
        let mut vol_sum = 0;
        let _ = close_p;

        // Running session price bounds and ORB levels
        let mut running_high = base_price;
        let mut running_low = base_price;
        let mut orb_high = f64::NEG_INFINITY;
        let mut orb_low = f64::INFINITY;

        loop {
            tokio::select! {
                _ = interval.tick() => {
                    second_counter += 1;
                    
                    // Simulate a price update within the 5s window
                    let dev = (second_counter as f64 * 0.1).sin() * 5.0 + (second_counter as f64 * 0.25).cos() * 2.0;
                    let current_price = base_price + dev;
                    let current_vol = (second_counter % 7 + 1) * 30;

                    // Update session extremes
                    running_high = running_high.max(current_price);
                    running_low = running_low.min(current_price);

                    // Opening Range (first 25 seconds)
                    if second_counter <= 25 {
                        orb_high = orb_high.max(current_price);
                        orb_low = orb_low.min(current_price);
                    }

                    // Compute Fibonacci levels
                    let r = running_high - running_low;
                    let (fib_382, fib_500, fib_618) = if r > 0.0 {
                        (running_high - r * 0.382, running_high - r * 0.500, running_high - r * 0.618)
                    } else {
                        (base_price, base_price, base_price)
                    };

                    // Update active bar bounds
                    if second_counter % 5 == 1 {
                        open_p = current_price;
                        high_p = current_price;
                        low_p = current_price;
                        close_p = current_price;
                        vol_sum = current_vol;
                    } else {
                        high_p = high_p.max(current_price);
                        low_p = low_p.min(current_price);
                        close_p = current_price;
                        vol_sum += current_vol;
                    }

                    // Feed trade to Volume Profile
                    profile.add_trade(core_types::Price::new(current_price), current_vol as u64);

                    // Compute current Volume Profile metrics
                    let poc_val = profile.point_of_control().map(|(p, _)| p).unwrap_or(current_price);
                    let vwap_val = profile.vwap().unwrap_or(current_price);
                    let va = profile.value_area(0.70).unwrap_or(volume_profile::ValueAreaInfo {
                        poc: poc_val,
                        poc_volume: vol_sum as u64,
                        val: current_price - 1.5,
                        vah: current_price + 1.5,
                        va_volume: vol_sum as u64,
                    });

                    // Broadcast every second so the UI updates fluidly!
                    let payload = serde_json::json!({
                        "type": "BAR",
                        "symbol": "ES_TEST",
                        "open": open_p,
                        "high": high_p,
                        "low": low_p,
                        "close": close_p,
                        "volume": vol_sum,
                        "duration_ns": 5_000_000_000i64,
                        "poc": va.poc,
                        "val": va.val,
                        "vah": va.vah,
                        "vwap": vwap_val,
                        "orb_high": if orb_high == f64::NEG_INFINITY { current_price } else { orb_high },
                        "orb_low": if orb_low == f64::INFINITY { current_price } else { orb_low },
                        "fib_382": fib_382,
                        "fib_500": fib_500,
                        "fib_618": fib_618,
                        "equity": 50000.0 + (current_price - 7470.0) * 120.0,
                        "drawdown": if current_price < 7470.0 { (7470.0 - current_price) * 120.0 } else { 0.0 },
                        "mode": "PAPER",
                        "pdt_status": "NORMAL"
                    });
                    
                    let msg = Message::Text(payload.to_string());
                    if futures_util::SinkExt::send(&mut write, msg).await.is_err() {
                        break;
                    }

                    // --- Live Paper Execution Engine ---
                    {
                        let mut state = live_state.lock().await;
                        if state.active {
                            let ts = core_types::Ts::from_nanos(
                                chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
                            );
                            let bar = event_model::Bar {
                                ts,
                                duration_ns: 1_000_000_000,
                                open: core_types::Price::new(open_p),
                                high: core_types::Price::new(high_p),
                                low: core_types::Price::new(low_p),
                                close: core_types::Price::new(close_p),
                                volume: vol_sum as u64,
                            };
                            let exec_events = state.on_bar(&bar, ts);
                            let webhook_url = state.discord_webhook_url.clone();
                            let symbol = state.symbol.clone();
                            let daily_pnl = state.realized_pnl - state.day_start_pnl;
                            let total_pnl = state.realized_pnl;
                            let trade_count = state.trade_count;
                            let win_rate = if state.trade_count > 0 { state.wins as f64 / state.trade_count as f64 } else { 0.0 };
                            let conf_sims = state.confidence_sims.clone();
                            // Track daily fills
                            for evt in &exec_events {
                                if let Some(serde_json::Value::String(typ)) = evt.get("type") {
                                    if typ == "FILL" {
                                        state.daily_fills.push(evt.clone());
                                    }
                                }
                            }
                            // Update confidence sims every 60 bars or on fills (throttle for performance)
                            let has_fill = exec_events.iter().any(|e| e.get("type").and_then(|v| v.as_str()) == Some("FILL"));
                            if state.recent_bars.len() % 60 == 0 || has_fill {
                                let bars_snapshot = state.recent_bars.clone();
                                for sim in &mut state.confidence_sims {
                                    let pnl_val = simulate_pnl_at_confidence(&bars_snapshot, sim.0);
                                    sim.1 = pnl_val;
                                }
                            }
                            drop(state);
                            for evt in &exec_events {
                                let exec_msg = Message::Text(evt.to_string());
                                if futures_util::SinkExt::send(&mut write, exec_msg).await.is_err() {
                                    break;
                                }
                            }
                            // Discord webhook notifications for fills
                            if let Some(url) = webhook_url {
                                for evt in &exec_events {
                                    if let Some(serde_json::Value::String(typ)) = evt.get("type") {
                                        if typ == "FILL" {
                                            let side = evt.get("side").and_then(|v| v.as_str()).unwrap_or("UNKNOWN");
                                            let exit_type = evt.get("exit_type").and_then(|v| v.as_str()).unwrap_or("");
                                            let qty = evt.get("qty").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                            let price = evt.get("price").and_then(|v| v.as_f64()).unwrap_or(0.0);
                                            let pnl = evt.get("pnl").and_then(|v| v.as_f64());

                                            // Build title/emoji/color based on event type
                                            let (title, desc, color) = match (side, exit_type) {
                                                ("LONG", _) => (
                                                    format!("🟢 ENTRY — LONG {}", symbol),
                                                    format!("**BUY** {} contract(s) @ **{:.2}**", qty as i64, price),
                                                    0x00C853u32,
                                                ),
                                                ("SHORT", _) => (
                                                    format!("🔴 ENTRY — SHORT {}", symbol),
                                                    format!("**SELL** {} contract(s) @ **{:.2}**", qty as i64, price),
                                                    0xFF1744u32,
                                                ),
                                                (_, "TP") => (
                                                    format!("✅ TAKE PROFIT — {}", symbol),
                                                    format!("Closed @ **{:.2}** | PnL: **${:.2}**", price, pnl.unwrap_or(0.0)),
                                                    0x00C853u32,
                                                ),
                                                (_, "SL") => (
                                                    format!("❌ STOP LOSS — {}", symbol),
                                                    format!("Closed @ **{:.2}** | Loss: **${:.2}**", price, pnl.unwrap_or(0.0)),
                                                    0xFF1744u32,
                                                ),
                                                (_, "TIME") => (
                                                    format!("⏰ TIME EXIT — {}", symbol),
                                                    format!("Closed @ **{:.2}** | PnL: **${:.2}**", price, pnl.unwrap_or(0.0)),
                                                    0xFF9800u32,
                                                ),
                                                _ => (
                                                    format!("📊 FILL — {} {}", side, symbol),
                                                    format!("{} @ {:.2}", side, price),
                                                    0x8c6aab,
                                                ),
                                            };

                                            let daily_emoji = if daily_pnl >= 0.0 { "🟢" } else { "🔴" };
                                            let total_emoji = if total_pnl >= 0.0 { "🟢" } else { "🔴" };

                                            let mut fields = vec![
                                                serde_json::json!({"name": "Symbol", "value": symbol, "inline": true}),
                                                serde_json::json!({"name": "Qty", "value": format!("{} contract(s)", qty as i64), "inline": true}),
                                                serde_json::json!({"name": "Price", "value": format!("{:.2}", price), "inline": true}),
                                            ];
                                            if let Some(p) = pnl {
                                                let pnl_emoji = if p >= 0.0 { "✅" } else { "❌" };
                                                fields.push(serde_json::json!({"name": "Trade PnL", "value": format!("{} **${:.2}**", pnl_emoji, p), "inline": true}));
                                            }
                                            fields.push(serde_json::json!({"name": "Daily PnL", "value": format!("{} **${:.2}**", daily_emoji, daily_pnl), "inline": true}));
                                            fields.push(serde_json::json!({"name": "Total PnL", "value": format!("{} **${:.2}**", total_emoji, total_pnl), "inline": true}));
                                            fields.push(serde_json::json!({"name": "Record", "value": format!("{} trades · **{:.0}% win**", trade_count, win_rate * 100.0), "inline": true}));
                                            // Confidence threshold PnL breakdown
                                            let mut conf_str = String::new();
                                            for (conf, sim_pnl) in &conf_sims {
                                                let e = if *sim_pnl >= 0.0 { "🟢" } else { "🔴" };
                                                conf_str.push_str(&format!("`{:.0}%` {} ${:.2}\n", conf * 100.0, e, sim_pnl));
                                            }
                                            if !conf_str.is_empty() {
                                                fields.push(serde_json::json!({"name": "📊 If Following @ Confidence", "value": conf_str, "inline": false}));
                                            }
                                            let embed = serde_json::json!({
                                                "embeds": [{
                                                    "title": title,
                                                    "description": desc,
                                                    "color": color,
                                                    "fields": fields,
                                                    "footer": {"text": "SleepingLucid · Trend-Filtered Pullback · f=14 s=35 c=0.42"},
                                                    "timestamp": chrono::Utc::now().to_rfc3339()
                                                }]
                                            });
                                            let client = reqwest::Client::new();
                                            let _ = client.post(&url)
                                                .header("Content-Type", "application/json")
                                                .json(&embed)
                                                .send()
                                                .await;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                msg = futures_util::StreamExt::next(&mut read) => {
                    if msg.is_none() {
                        break;
                    }
                }
            }
        }
        return Ok(());
    }

    // ================================================================
    // AGENT / MCP COMPOUND ENDPOINTS
    // Single-call endpoints that orchestrate multi-step workflows so
    // any AI model (including lightweight ones) can get full results.
    // ================================================================

    // --- Agent: Capabilities / Discovery ---
    if path.starts_with("/api/agent/capabilities") {
        let data_dir = std::path::Path::new("data");
        let mut csv_files: Vec<serde_json::Value> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(data_dir) {
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string();
                let lower = fname.to_lowercase();
                if lower.ends_with(".csv") && (lower.contains("futures") || lower.contains("es") || lower.contains("nq") || lower.contains("cl") || lower.contains("gc") || lower.contains("ym") || lower.contains("rty")) {
                    let meta = entry.metadata().ok();
                    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    // Quick peek: count lines for bar count
                    let bar_count = std::fs::read_to_string(entry.path())
                        .map(|s| s.lines().count().saturating_sub(1))
                        .unwrap_or(0);
                    csv_files.push(serde_json::json!({
                        "filename": fname,
                        "size_bytes": size,
                        "approx_bars": bar_count,
                    }));
                }
            }
        }

        let live_status = {
            let state = live_state.lock().await;
            state.status_json()
        };

        let body = serde_json::json!({
            "platform": "SleepingLucid Trading Platform",
            "version": "0.1.0",
            "best_model": {
                "name": "Trend-Filtered Pullback",
                "params": {"fast": 14, "slow": 35, "confidence": 0.42},
                "timeframe": "1m",
                "batch_pass_rate": 0.964,
                "description": "Mean-reversion entries filtered by MA trend direction with profit target/stop loss/time exit"
            },
            "available_data": csv_files,
            "live_execution": {
                "active": live_status["active"],
                "symbol": live_status["symbol"],
            },
            "tools": [
                {
                    "name": "backtest_matrix",
                    "endpoint": "/api/agent/backtest-matrix",
                    "description": "Run backtests across all available contracts × multiple confidence thresholds in a single call. Returns a full performance matrix with per-contract, per-confidence PnL, fills, drawdown, and pass rates.",
                    "params": {
                        "fast": {"type": "int", "default": 14, "description": "Fast MA period"},
                        "slow": {"type": "int", "default": 35, "description": "Slow MA period"},
                        "confidences": {"type": "string", "default": "0.30,0.42,0.50,0.60,0.70,0.80", "description": "Comma-separated confidence thresholds to test"},
                        "timeframe": {"type": "int", "default": 1, "description": "Bar aggregation in minutes"},
                        "cash": {"type": "float", "default": 50000.0, "description": "Starting capital"},
                    }
                },
                {
                    "name": "live_summary",
                    "endpoint": "/api/agent/live-summary",
                    "description": "Get full live execution state: position, daily/total PnL, equity, drawdown, confidence sim PnLs, today's fills, model params, trade log.",
                },
                {
                    "name": "single_backtest",
                    "endpoint": "/api/batch-test",
                    "description": "Run rolling-window batch robustness test for specific params on all CSV data.",
                    "params": {
                        "fast": {"type": "int"}, "slow": {"type": "int"},
                        "confidence": {"type": "float"}, "timeframe": {"type": "int"}, "cash": {"type": "float"}
                    }
                },
                {
                    "name": "start_live",
                    "endpoint": "/api/live/start",
                    "description": "Start live paper execution with specified params and Discord webhook.",
                },
                {
                    "name": "stop_live",
                    "endpoint": "/api/live/stop",
                    "description": "Stop live paper execution.",
                }
            ]
        }).to_string();

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // --- Agent: Backtest Matrix (compound) ---
    // Single call runs all contracts × all confidence levels and returns full matrix
    if path.starts_with("/api/agent/backtest-matrix") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut fast = 14usize;
        let mut slow = 35usize;
        let mut timeframe_min = 1i64;
        let mut cash = 50000.0;
        let mut confidences_str = "0.30,0.42,0.50,0.60,0.70,0.80".to_string();

        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "fast" => fast = kv[1].parse().unwrap_or(14),
                    "slow" => slow = kv[1].parse().unwrap_or(35),
                    "timeframe" => timeframe_min = kv[1].parse().unwrap_or(1),
                    "cash" => cash = kv[1].parse().unwrap_or(50000.0),
                    "confidences" => confidences_str = kv[1].to_string(),
                    _ => {}
                }
            }
        }

        let confidences: Vec<f64> = confidences_str.split(',')
            .filter_map(|s| s.trim().parse::<f64>().ok())
            .collect();

        // Discover CSV files
        let data_dir = std::path::Path::new("data");
        let mut csv_files: Vec<String> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(data_dir) {
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string().to_lowercase();
                if fname.ends_with(".csv") && (fname.contains("futures") || fname.contains("es") || fname.contains("nq") || fname.contains("cl") || fname.contains("gc") || fname.contains("ym") || fname.contains("rty")) {
                    csv_files.push(entry.file_name().to_string_lossy().to_string());
                }
            }
        }
        csv_files.sort();

        let one_hour_ns: i64 = 3600 * 1_000_000_000;
        let mut matrix: Vec<serde_json::Value> = Vec::new();
        let mut overall_summary: Vec<serde_json::Value> = Vec::new();

        for &conf in &confidences {
            let mut total_windows = 0u32;
            let mut profitable_windows = 0u32;
            let mut per_file: Vec<serde_json::Value> = Vec::new();

            for csv_file in &csv_files {
                let csv_path = format!("data/{}", csv_file);
                let bars = if let Ok(source) = market_data::CsvBarSource::open(&csv_path) {
                    source.filter_map(Result::ok).collect::<Vec<event_model::Bar>>()
                } else { continue; };
                if bars.len() < 30 { continue; }

                let agg_bars = aggregate_bars(&bars, timeframe_min);
                if agg_bars.len() < 5 { continue; }

                let first_ts = agg_bars.first().unwrap().ts.nanos();
                let last_ts = agg_bars.last().unwrap().ts.nanos();
                let span_hours = (last_ts - first_ts) as f64 / one_hour_ns as f64;

                let window_sizes_hours: Vec<(f64, &str)> = if span_hours < 48.0 {
                    vec![(2.0, "2h"), (4.0, "4h"), (8.0, "8h")]
                } else if span_hours < 168.0 {
                    vec![(8.0, "8h"), (24.0, "daily"), (48.0, "2day")]
                } else {
                    vec![(24.0, "daily"), (168.0, "weekly"), (720.0, "monthly")]
                };

                let mut file_windows = 0u32;
                let mut file_profitable = 0u32;
                let mut file_pnl_sum = 0.0_f64;
                let mut file_max_dd = 0.0_f64;
                let mut file_fills_sum = 0u64;

                for (win_hours, _win_label) in &window_sizes_hours {
                    let window_ns = (*win_hours * one_hour_ns as f64) as i64;
                    let step_ns = window_ns / 2;
                    let mut window_start = first_ts;
                    while window_start + window_ns <= last_ts + 1 {
                        let window_end = window_start + window_ns;
                        let window_bars: Vec<event_model::Bar> = agg_bars.iter()
                            .filter(|b| { let t = b.ts.nanos(); t >= window_start && t < window_end })
                            .copied().collect();
                        if window_bars.len() >= 3 {
                            if let Ok(json) = run_actual_backtest_bars(&window_bars, fast, slow, 1, cash, conf) {
                                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json) {
                                    let pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                                    let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.0);
                                    let fills = val["fills"].as_u64().unwrap_or(0);
                                    if fills > 0 {
                                        file_windows += 1;
                                        total_windows += 1;
                                        file_pnl_sum += pnl;
                                        file_fills_sum += fills;
                                        file_max_dd = file_max_dd.max(max_dd);
                                        if pnl > 0.0 { file_profitable += 1; profitable_windows += 1; }
                                    }
                                }
                            }
                        }
                        window_start += step_ns;
                    }
                }

                // Full dataset test
                if let Ok(json) = run_actual_backtest_bars(&agg_bars, fast, slow, 1, cash, conf) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json) {
                        let pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                        let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.0);
                        let fills = val["fills"].as_u64().unwrap_or(0);
                        if fills > 0 {
                            file_windows += 1; total_windows += 1;
                            file_pnl_sum += pnl; file_fills_sum += fills;
                            file_max_dd = file_max_dd.max(max_dd);
                            if pnl > 0.0 { file_profitable += 1; profitable_windows += 1; }
                        }

                        per_file.push(serde_json::json!({
                            "file": csv_file,
                            "confidence": conf,
                            "full_dataset_pnl": pnl,
                            "full_dataset_fills": fills,
                            "full_dataset_max_dd": max_dd,
                            "full_dataset_bars": agg_bars.len(),
                            "rolling_windows_tested": file_windows,
                            "rolling_windows_profitable": file_profitable,
                            "rolling_pass_rate": if file_windows > 0 { file_profitable as f64 / file_windows as f64 } else { 0.0 },
                            "total_fills_across_windows": file_fills_sum,
                            "worst_drawdown_across_windows": file_max_dd,
                        }));
                    }
                }
            }

            let pass_rate = if total_windows > 0 { profitable_windows as f64 / total_windows as f64 } else { 0.0 };
            overall_summary.push(serde_json::json!({
                "confidence": conf,
                "total_traded_windows": total_windows,
                "profitable_windows": profitable_windows,
                "pass_rate": pass_rate,
                "passed_95pct": pass_rate >= 0.95,
            }));
            matrix.extend(per_file);
        }

        let body = serde_json::json!({
            "model": "Trend-Filtered Pullback",
            "params": {"fast": fast, "slow": slow, "timeframe_min": timeframe_min, "cash": cash},
            "contracts_tested": csv_files,
            "confidences_tested": confidences,
            "summary_by_confidence": overall_summary,
            "per_contract_detail": matrix,
        }).to_string();

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // --- Agent: Live Summary (compound) ---
    if path.starts_with("/api/agent/live-summary") {
        let body = {
            let state = live_state.lock().await;
            let status = state.status_json();
            serde_json::json!({
                "engine": status,
                "instructions": "Use /api/live/start?fast=14&slow=35&confidence=0.42&webhook_url=... to start. Use /api/live/stop to stop. Poll this endpoint for updates.",
            }).to_string()
        };
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // --- Agent: Session Analysis (compound) ---
    // Randomly samples N trading sessions per contract, runs each at multiple
    // confidence levels, and returns avg/best/worst PnL stats.
    if path.starts_with("/api/agent/session-analysis") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut fast = 14usize;
        let mut slow = 35usize;
        let mut timeframe_min = 1i64;
        let mut cash = 50000.0;
        let mut sessions_per_file = 10usize;
        let mut session_bars = 120usize; // 2h of 1m bars
        let mut confidences_str = "0.30,0.42,0.50,0.60,0.70,0.80".to_string();
        let mut seed = 42u64;

        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "fast" => fast = kv[1].parse().unwrap_or(14),
                    "slow" => slow = kv[1].parse().unwrap_or(35),
                    "timeframe" => timeframe_min = kv[1].parse().unwrap_or(1),
                    "cash" => cash = kv[1].parse().unwrap_or(50000.0),
                    "sessions" => sessions_per_file = kv[1].parse().unwrap_or(10),
                    "session_bars" => session_bars = kv[1].parse().unwrap_or(120),
                    "confidences" => confidences_str = kv[1].to_string(),
                    "seed" => seed = kv[1].parse().unwrap_or(42),
                    _ => {}
                }
            }
        }

        let confidences: Vec<f64> = confidences_str.split(',')
            .filter_map(|s| s.trim().parse::<f64>().ok())
            .collect();

        // Discover CSV files
        let data_dir = std::path::Path::new("data");
        let mut csv_files: Vec<String> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(data_dir) {
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string().to_lowercase();
                if fname.ends_with(".csv") && (fname.contains("futures") || fname.contains("es") || fname.contains("nq") || fname.contains("cl") || fname.contains("gc") || fname.contains("ym") || fname.contains("rty")) {
                    csv_files.push(entry.file_name().to_string_lossy().to_string());
                }
            }
        }
        csv_files.sort();

        let mut per_contract: Vec<serde_json::Value> = Vec::new();
        let mut all_sessions_detail: Vec<serde_json::Value> = Vec::new();

        for csv_file in &csv_files {
            let csv_path = format!("data/{}", csv_file);
            let bars = if let Ok(source) = market_data::CsvBarSource::open(&csv_path) {
                source.filter_map(Result::ok).collect::<Vec<event_model::Bar>>()
            } else { continue; };
            if bars.len() < 30 { continue; }

            let agg_bars = aggregate_bars(&bars, timeframe_min);
            if agg_bars.len() < session_bars { continue; }

            // Generate random non-overlapping session start indices
            let max_start = agg_bars.len().saturating_sub(session_bars);
            let mut session_starts: Vec<usize> = Vec::new();
            // Simple LCG PRNG seeded per-file for reproducibility
            let file_seed = seed.wrapping_mul(csv_file.len() as u64).wrapping_add(0xDEADBEEF);
            let mut rng_state = file_seed;
            let mut attempts = 0;
            while session_starts.len() < sessions_per_file && attempts < sessions_per_file * 20 {
                attempts += 1;
                rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let idx = (rng_state >> 33) as usize % (max_start + 1);
                // Check no overlap with existing sessions
                let overlaps = session_starts.iter().any(|&s| {
                    (idx >= s && idx < s + session_bars) || (s >= idx && s < idx + session_bars)
                });
                if !overlaps {
                    session_starts.push(idx);
                }
            }
            session_starts.sort();

            let total_available_bars = agg_bars.len();
            let sessions_sampled = session_starts.len();

            // For each confidence level, run all sessions
            let mut conf_results: Vec<serde_json::Value> = Vec::new();

            for &conf in &confidences {
                let mut session_pnls: Vec<f64> = Vec::new();
                let mut session_fills: Vec<u64> = Vec::new();
                let mut session_details: Vec<serde_json::Value> = Vec::new();

                for (session_idx, &start) in session_starts.iter().enumerate() {
                    let end = (start + session_bars).min(agg_bars.len());
                    let window: Vec<event_model::Bar> = agg_bars[start..end].to_vec();

                    if window.len() < 3 { continue; }

                    match run_actual_backtest_bars(&window, fast, slow, 1, cash, conf) {
                        Ok(json_str) => {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json_str) {
                                let pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                                let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.0);
                                let fills = val["fills"].as_u64().unwrap_or(0);

                                // Compute wins from trades array
                                let mut wins = 0u64;
                                if let Some(trades) = val["trades"].as_array() {
                                    for t in trades {
                                        if let Some(p) = t["pnl"].as_f64() {
                                            if p > 0.0 { wins += 1; }
                                        }
                                    }
                                }

                                session_pnls.push(pnl);
                                session_fills.push(fills);

                                let detail = serde_json::json!({
                                    "file": csv_file,
                                    "confidence": conf,
                                    "session": session_idx + 1,
                                    "bar_range": format!("{}-{}", start, end),
                                    "bars": window.len(),
                                    "pnl": pnl,
                                    "fills": fills,
                                    "wins": wins,
                                    "max_dd": max_dd,
                                });
                                session_details.push(detail.clone());
                                all_sessions_detail.push(detail);
                            }
                        }
                        Err(_) => {}
                    }
                }

                // Compute stats
                let n = session_pnls.len();
                let avg_pnl = if n > 0 { session_pnls.iter().sum::<f64>() / n as f64 } else { 0.0 };
                let best_pnl = session_pnls.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                let worst_pnl = session_pnls.iter().cloned().fold(f64::INFINITY, f64::min);
                let total_fills: u64 = session_fills.iter().sum();
                let avg_fills = if n > 0 { total_fills as f64 / n as f64 } else { 0.0 };
                let profitable = session_pnls.iter().filter(|&&p| p > 0.0).count();
                let losing = session_pnls.iter().filter(|&&p| p < 0.0).count();
                let flat = session_pnls.iter().filter(|&&p| p == 0.0).count();
                let median_pnl = if n > 0 {
                    let mut sorted = session_pnls.clone();
                    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
                    if n % 2 == 0 { (sorted[n/2 - 1] + sorted[n/2]) / 2.0 } else { sorted[n/2] }
                } else { 0.0 };

                // Find best and worst session details
                let best_session = session_details.iter()
                    .max_by(|a, b| {
                        let pa = a["pnl"].as_f64().unwrap_or(0.0);
                        let pb = b["pnl"].as_f64().unwrap_or(0.0);
                        pa.partial_cmp(&pb).unwrap()
                    });
                let worst_session = session_details.iter()
                    .min_by(|a, b| {
                        let pa = a["pnl"].as_f64().unwrap_or(0.0);
                        let pb = b["pnl"].as_f64().unwrap_or(0.0);
                        pa.partial_cmp(&pb).unwrap()
                    });

                conf_results.push(serde_json::json!({
                    "confidence": conf,
                    "sessions_tested": n,
                    "avg_pnl": avg_pnl,
                    "median_pnl": median_pnl,
                    "best_session_pnl": if best_pnl.is_finite() { best_pnl } else { 0.0 },
                    "worst_session_pnl": if worst_pnl.is_finite() { worst_pnl } else { 0.0 },
                    "best_session": best_session,
                    "worst_session": worst_session,
                    "profitable_sessions": profitable,
                    "losing_sessions": losing,
                    "flat_sessions": flat,
                    "win_rate": if n > 0 { profitable as f64 / n as f64 } else { 0.0 },
                    "avg_fills_per_session": avg_fills,
                    "total_fills": total_fills,
                }));
            }

            per_contract.push(serde_json::json!({
                "file": csv_file,
                "total_bars": total_available_bars,
                "sessions_sampled": sessions_sampled,
                "session_size_bars": session_bars,
                "session_size_approx": format!("{}h {}m", session_bars / 60, session_bars % 60),
                "results_by_confidence": conf_results,
            }));
        }

        let body = serde_json::json!({
            "model": "Trend-Filtered Pullback",
            "params": {"fast": fast, "slow": slow, "timeframe_min": timeframe_min, "cash": cash},
            "session_config": {
                "sessions_per_contract": sessions_per_file,
                "session_bars": session_bars,
                "selection": "random non-overlapping (seeded)",
                "seed": seed,
            },
            "confidences_tested": confidences,
            "contracts": per_contract,
            "all_session_details": all_sessions_detail,
        }).to_string();

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // Handle Discord Webhook API Requests
    if path.starts_with("/api/discord-webhook") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut webhook_url = String::new();
        let mut signal_type = "entry".to_string();
        let mut symbol = "ES".to_string();
        let mut side = "LONG".to_string();
        let mut price = 5000.0;

        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "webhook_url" => webhook_url = kv[1].to_string(),
                    "signal_type" => signal_type = kv[1].to_string(),
                    "symbol" => symbol = kv[1].to_string(),
                    "side" => side = kv[1].to_string(),
                    "price" => price = kv[1].parse().unwrap_or(5000.0),
                    _ => {}
                }
            }
        }

        if webhook_url.is_empty() {
            let error_json = serde_json::json!({"error": "Missing webhook URL"});
            let header = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                error_json.to_string().len()
            );
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(error_json.to_string().as_bytes()).await?;
            stream.flush().await?;
            return Ok(());
        }

        // Send Discord webhook notification
        let color = match signal_type.as_str() {
            "entry" => if side == "LONG" { 0x00C853 } else { 0xFF1744 },
            "exit" => 0x8c6aab,
            _ => 0x8c6aab,
        };

        let embed = serde_json::json!({
            "embeds": [{
                "title": format!("SleepingLucid {} Signal", signal_type.to_uppercase()),
                "description": format!("{} {} @ {}", side, symbol, price),
                "color": color,
                "fields": [
                    {"name": "Symbol", "value": symbol, "inline": true},
                    {"name": "Side", "value": side, "inline": true},
                    {"name": "Price", "value": format!("{}", price), "inline": true},
                    {"name": "Signal Type", "value": signal_type.to_uppercase(), "inline": true},
                    {"name": "Timestamp", "value": chrono::Utc::now().to_rfc3339(), "inline": true}
                ],
                "footer": {"text": "SleepingLucid Trading Platform"}
            }]
        });

        let client = reqwest::Client::new();
        let send_result = client.post(&webhook_url)
            .header("Content-Type", "application/json")
            .json(&embed)
            .send()
            .await;

        match send_result {
            Ok(response) => {
                if response.status().is_success() {
                    let success_json = serde_json::json!({"success": true, "message": "Signal sent to Discord"});
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        success_json.to_string().len()
                    );
                    stream.write_all(header.as_bytes()).await?;
                    stream.write_all(success_json.to_string().as_bytes()).await?;
                    stream.flush().await?;
                } else {
                    let error_json = serde_json::json!({"error": format!("Discord API error: {}", response.status())});
                    let header = format!(
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        error_json.to_string().len()
                    );
                    stream.write_all(header.as_bytes()).await?;
                    stream.write_all(error_json.to_string().as_bytes()).await?;
                    stream.flush().await?;
                }
            }
            Err(e) => {
                let error_json = serde_json::json!({"error": format!("Failed to send webhook: {}", e)});
                let header = format!(
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    error_json.to_string().len()
                );
                stream.write_all(header.as_bytes()).await?;
                stream.write_all(error_json.to_string().as_bytes()).await?;
                stream.flush().await?;
            }
        }
        return Ok(());
    }

    // Handle Live Execution API
    if path.starts_with("/api/live/start") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut fast = 14usize;
        let mut slow = 35usize;
        let mut qty = 1i64;
        let mut cash = 50000.0;
        let mut confidence = 0.42;
        let mut symbol = "ES".to_string();
        let mut webhook_url = String::new();
        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "fast" => fast = kv[1].parse().unwrap_or(14),
                    "slow" => slow = kv[1].parse().unwrap_or(35),
                    "qty" => qty = kv[1].parse().unwrap_or(1),
                    "cash" => cash = kv[1].parse().unwrap_or(50000.0),
                    "confidence" => confidence = kv[1].parse().unwrap_or(0.42),
                    "symbol" => symbol = kv[1].to_string(),
                    "webhook_url" => webhook_url = kv[1].to_string(),
                    _ => {}
                }
            }
        }
        {
            let mut state = live_state.lock().await;
            state.reset(fast, slow, qty, cash, confidence);
            state.symbol = symbol;
            let effective_webhook = if !webhook_url.is_empty() {
                Some(webhook_url)
            } else {
                std::env::var("DISCORD_WEBHOOK_URL").ok()
            };
            state.discord_webhook_url = effective_webhook;
            state.active = true;
        }
        let body = serde_json::json!({"success": true, "message": "Live execution started"}).to_string();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    if path.starts_with("/api/live/stop") {
        {
            let mut state = live_state.lock().await;
            state.active = false;
        }
        let body = serde_json::json!({"success": true, "message": "Live execution stopped"}).to_string();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    if path.starts_with("/api/live/status") {
        let body = {
            let state = live_state.lock().await;
            state.status_json().to_string()
        };
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // Handle Tradovate API Requests
    if path.starts_with("/api/tradovate/connect") {
        let is_live = path.contains("env=live");
        let mut client = tradovate_client.lock().await;
        if is_live {
            if let Ok(mut cfg) = tradovate::TradovateConfig::from_env() {
                cfg.env = "live".to_string();
                *client = tradovate::TradovateClient::new(cfg);
            }
        } else {
            *client = tradovate::TradovateClient::new_mock(50000.0);
        }
        
        let mut body = String::new();
        match client.authenticate().await {
            Ok(auth) => {
                body = serde_json::json!({"success": true, "auth": auth}).to_string();
            }
            Err(e) => {
                body = serde_json::json!({"success": false, "error": e.to_string()}).to_string();
            }
        }
        
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    if path.starts_with("/api/tradovate/status") {
        let client = tradovate_client.lock().await;
        let body = client.status_snapshot().await.to_string();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    if path.starts_with("/api/tradovate/flatten") {
        let client = tradovate_client.lock().await;
        let mut body = String::new();
        match client.flatten_all().await {
            Ok(_) => {
                body = serde_json::json!({"success": true, "message": "Positions flattened"}).to_string();
            }
            Err(e) => {
                body = serde_json::json!({"success": false, "error": e.to_string()}).to_string();
            }
        }
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    if path.starts_with("/api/tradovate/mock-test") {
        // Run a simulated backtest directly using Tradovate's mock state
        // For simplicity we just use run_actual_backtest logic but wrap its results in tradovate-like output
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut fast = 14; let mut slow = 35; let mut cash = 50000.0;
        let mut symbol = "es_futures_20260515.csv".to_string();
        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "fast" => fast = kv[1].parse().unwrap_or(14),
                    "slow" => slow = kv[1].parse().unwrap_or(35),
                    "cash" => cash = kv[1].parse().unwrap_or(50000.0),
                    "symbol" => symbol = kv[1].to_string(),
                    _ => {}
                }
            }
        }

        let csv_path = format!("data/{}", symbol);
        let mut body = String::new();
        match run_actual_backtest(&csv_path, fast, slow, 1, cash, 0.42, "2026-05-01", "2026-05-18") {
            Ok(report) => {
                body = serde_json::json!({
                    "success": true,
                    "environment": "mock",
                    "report": serde_json::from_str::<serde_json::Value>(&report).unwrap_or(serde_json::json!({}))
                }).to_string();
            }
            Err(e) => {
                body = serde_json::json!({"success": false, "error": e.to_string()}).to_string();
            }
        }

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // --- Batch Robustness Test: rolling weekly + monthly windows across all futures CSVs ---
    if path.starts_with("/api/batch-test") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut fast = 8usize;
        let mut slow = 21usize;
        let mut confidence = 0.55_f64;
        let mut timeframe_min = 1i64;
        let mut cash = 50000.0;

        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "fast" => fast = kv[1].parse().unwrap_or(8),
                    "slow" => slow = kv[1].parse().unwrap_or(21),
                    "confidence" => confidence = kv[1].parse().unwrap_or(0.55),
                    "timeframe" => timeframe_min = kv[1].parse().unwrap_or(1),
                    "cash" => cash = kv[1].parse().unwrap_or(50000.0),
                    _ => {}
                }
            }
        }

        // Discover all tradeable CSV files in data/
        let data_dir = std::path::Path::new("data");
        let mut csv_files: Vec<String> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(data_dir) {
            for entry in entries.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string().to_lowercase();
                if fname.ends_with(".csv") && (fname.contains("futures") || fname.contains("es") || fname.contains("nq") || fname.contains("cl") || fname.contains("gc") || fname.contains("ym") || fname.contains("rty")) {
                    csv_files.push(entry.file_name().to_string_lossy().to_string());
                }
            }
        }
        csv_files.sort();

        let one_hour_ns: i64 = 3600 * 1_000_000_000;
        let mut all_windows: Vec<serde_json::Value> = Vec::new();
        let mut total_windows = 0u32;
        let mut profitable_windows = 0u32;
        let mut zero_trade_windows = 0u32;
        let mut losing_windows = 0u32;

        for csv_file in &csv_files {
            let csv_path = format!("data/{}", csv_file);
            let bars = if let Ok(source) = market_data::CsvBarSource::open(&csv_path) {
                source.filter_map(Result::ok).collect::<Vec<event_model::Bar>>()
            } else {
                continue;
            };
            if bars.len() < 30 { continue; }

            let agg_bars = aggregate_bars(&bars, timeframe_min);
            if agg_bars.len() < 5 { continue; }

            let first_ts = agg_bars.first().unwrap().ts.nanos();
            let last_ts = agg_bars.last().unwrap().ts.nanos();
            let span_hours = (last_ts - first_ts) as f64 / one_hour_ns as f64;

            // Adaptive window sizes based on data span
            // Short data (<48h): use 2h, 4h, 8h windows
            // Medium data (48h-168h): use 8h, 24h windows
            // Long data (>168h/1wk): use 24h, 168h (weekly), 720h (monthly) windows
            let window_sizes_hours: Vec<(f64, &str)> = if span_hours < 48.0 {
                vec![(2.0, "2h"), (4.0, "4h"), (8.0, "8h")]
            } else if span_hours < 168.0 {
                vec![(8.0, "8h"), (24.0, "daily"), (48.0, "2day")]
            } else {
                vec![(24.0, "daily"), (168.0, "weekly"), (720.0, "monthly")]
            };

            for (win_hours, win_label) in &window_sizes_hours {
                let window_ns = (*win_hours * one_hour_ns as f64) as i64;
                let step_ns = window_ns / 2; // 50% overlap

                let mut window_start = first_ts;
                while window_start + window_ns <= last_ts + 1 {
                    let window_end = window_start + window_ns;
                    let window_bars: Vec<event_model::Bar> = agg_bars.iter()
                        .filter(|b| { let t = b.ts.nanos(); t >= window_start && t < window_end })
                        .copied()
                        .collect();

                    if window_bars.len() >= 3 {
                        if let Ok(json) = run_actual_backtest_bars(&window_bars, fast, slow, 1, cash, confidence) {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json) {
                                let pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                                let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.0);
                                let fills = val["fills"].as_u64().unwrap_or(0);
                                let traded = fills > 0;
                                let profitable = traded && pnl > 0.0;
                                if traded { total_windows += 1; }
                                else { zero_trade_windows += 1; }
                                if profitable { profitable_windows += 1; }
                                else if traded { losing_windows += 1; }
                                all_windows.push(serde_json::json!({
                                    "file": csv_file,
                                    "type": win_label,
                                    "bars": window_bars.len(),
                                    "fills": fills,
                                    "pnl": pnl,
                                    "max_dd": max_dd,
                                    "profitable": profitable,
                                }));
                            }
                        }
                    }
                    window_start += step_ns;
                }
            }

            // Always test the full dataset as well
            if let Ok(json) = run_actual_backtest_bars(&agg_bars, fast, slow, 1, cash, confidence) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&json) {
                    let pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                    let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.0);
                    let fills = val["fills"].as_u64().unwrap_or(0);
                    let traded = fills > 0;
                    let profitable = traded && pnl > 0.0;
                    if traded { total_windows += 1; }
                    else { zero_trade_windows += 1; }
                    if profitable { profitable_windows += 1; }
                    else if traded { losing_windows += 1; }
                    all_windows.push(serde_json::json!({
                        "file": csv_file,
                        "type": "full",
                        "bars": agg_bars.len(),
                        "fills": fills,
                        "pnl": pnl,
                        "max_dd": max_dd,
                        "profitable": profitable,
                    }));
                }
            }
        }

        let pass_rate = if total_windows > 0 { profitable_windows as f64 / total_windows as f64 } else { 0.0 };

        let body = serde_json::json!({
            "params": {
                "fast": fast,
                "slow": slow,
                "confidence": confidence,
                "timeframe_min": timeframe_min,
            },
            "csv_files_tested": csv_files.len(),
            "total_traded_windows": total_windows,
            "profitable_windows": profitable_windows,
            "losing_windows": losing_windows,
            "zero_trade_windows": zero_trade_windows,
            "pass_rate": pass_rate,
            "target_rate": 0.95,
            "passed": pass_rate >= 0.95,
            "windows": all_windows,
        }).to_string();

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // --- 15m Quick Iteration Test Harness (Free Model) ---
    if path.starts_with("/api/test-free-model") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut symbol = "es_futures_20250509.csv".to_string();
        let mut start_date_str = "2026-05-01".to_string();
        let mut end_date_str = "2026-05-18".to_string();
        let mut fast_min = 5usize;
        let mut fast_max = 25usize;
        let mut slow_min = 20usize;
        let mut slow_max = 60usize;
        let mut confidence_min = 0.50_f64;
        let mut confidence_max = 0.80_f64;
        let mut confidence_step = 0.10_f64;
        let mut timeframe_min = 1i64;
        let mut cash = 50000.0;

        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "symbol" => symbol = kv[1].to_string(),
                    "start_date" => start_date_str = kv[1].to_string(),
                    "end_date" => end_date_str = kv[1].to_string(),
                    "fast_min" => fast_min = kv[1].parse().unwrap_or(5),
                    "fast_max" => fast_max = kv[1].parse().unwrap_or(25),
                    "slow_min" => slow_min = kv[1].parse().unwrap_or(20),
                    "slow_max" => slow_max = kv[1].parse().unwrap_or(60),
                    "confidence_min" => confidence_min = kv[1].parse().unwrap_or(0.50),
                    "confidence_max" => confidence_max = kv[1].parse().unwrap_or(0.80),
                    "confidence_step" => confidence_step = kv[1].parse().unwrap_or(0.10),
                    "timeframe_min" => timeframe_min = kv[1].parse().unwrap_or(1),
                    "cash" => cash = kv[1].parse().unwrap_or(50000.0),
                    _ => {}
                }
            }
        }

        let csv_path = format!("data/{}", symbol);
        let bars = if let Ok(source) = market_data::CsvBarSource::open(&csv_path) {
            source.filter_map(Result::ok).collect::<Vec<event_model::Bar>>()
        } else {
            Vec::new()
        };

        if bars.is_empty() {
            let body = serde_json::json!({"error": "No CSV data found"}).to_string();
            let header = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(body.as_bytes()).await?;
            stream.flush().await?;
            return Ok(());
        }

        let start_ts = chrono::NaiveDate::parse_from_str(&start_date_str, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|dt| dt.and_utc().timestamp_nanos_opt().unwrap_or(0))
            .unwrap_or(0);
        let end_ts = chrono::NaiveDate::parse_from_str(&end_date_str, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(23, 59, 59))
            .map(|dt| dt.and_utc().timestamp_nanos_opt().unwrap_or(i64::MAX))
            .unwrap_or(i64::MAX);

        let filtered: Vec<event_model::Bar> = bars.into_iter()
            .filter(|b| { let t = b.ts.nanos(); t >= start_ts && t <= end_ts })
            .collect();

        let agg_bars = aggregate_bars(&filtered, timeframe_min);

        // Grid search: fast × slow × confidence
        let mut results = Vec::new();
        let mut best_pnl = f64::NEG_INFINITY;
        let mut best_params = (0usize, 0usize, 0.0f64);

        for fast in (fast_min..=fast_max).step_by(2) {
            for slow in (slow_min..=slow_max).step_by(3) {
                if fast >= slow { continue; }
                let mut conf = confidence_min;
                while conf <= confidence_max + 1e-9 {
                    match run_actual_backtest_bars(&agg_bars, fast, slow, 1, cash, conf) {
                        Ok(report_json) => {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&report_json) {
                                let pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                                let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.01);
                                let fills = val["fills"].as_u64().unwrap_or(0);
                                // Compute wins and profit factor from trades array
                                let mut wins = 0u64;
                                let mut total_profit = 0.0_f64;
                                let mut total_loss = 0.0_f64;
                                if let Some(trades) = val["trades"].as_array() {
                                    for t in trades {
                                        if let Some(p) = t["pnl"].as_f64() {
                                            if p > 0.0 { wins += 1; total_profit += p; }
                                            else { total_loss += p.abs(); }
                                        }
                                    }
                                }
                                let win_rate = if fills > 0 { wins as f64 / fills as f64 } else { 0.0 };
                                let profit_factor = if total_loss > 0.0 { total_profit / total_loss } else { 0.0 };

                                if pnl > best_pnl {
                                    best_pnl = pnl;
                                    best_params = (fast, slow, conf);
                                }

                                results.push(serde_json::json!({
                                    "fast": fast,
                                    "slow": slow,
                                    "confidence": conf,
                                    "pnl": pnl,
                                    "max_dd": max_dd,
                                    "win_rate": win_rate,
                                    "trades": fills,
                                    "profit_factor": profit_factor
                                }));
                            }
                        }
                        Err(_) => {}
                    }
                    conf += confidence_step;
                }
            }
        }

        // Sort by PnL descending
        results.sort_by(|a: &serde_json::Value, b: &serde_json::Value| {
            let pa = a["pnl"].as_f64().unwrap_or(0.0);
            let pb = b["pnl"].as_f64().unwrap_or(0.0);
            pb.partial_cmp(&pa).unwrap_or(std::cmp::Ordering::Equal)
        });

        let body = serde_json::json!({
            "timeframe_min": timeframe_min,
            "total_bars": agg_bars.len(),
            "tested_configs": results.len(),
            "best": {
                "fast": best_params.0,
                "slow": best_params.1,
                "confidence": best_params.2,
                "pnl": best_pnl
            },
            "results": results
        }).to_string();

        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // Handle Optimization API Requests
    // Note: check /api/optimize-paid first since /api/optimize is a prefix of it
    if path.starts_with("/api/optimize-paid") || path.starts_with("/api/optimize") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut symbol = "es_futures_20250509.csv".to_string();
        let mut cash = 25000.0;
        let mut _qty = 1;
        let mut fast_range = "5-20".to_string();
        let mut slow_range = "20-50".to_string();
        let mut _start_date_str = "2026-05-01".to_string();
        let mut _end_date_str = "2026-05-18".to_string();
        let is_paid = path.starts_with("/api/optimize-paid");

        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "symbol" => symbol = kv[1].to_string(),
                    "cash" => cash = kv[1].parse().unwrap_or(25000.0),
                    "qty" => _qty = kv[1].parse().unwrap_or(1),
                    "fast_range" => fast_range = kv[1].to_string(),
                    "slow_range" => slow_range = kv[1].to_string(),
                    "start_date" => _start_date_str = kv[1].to_string(),
                    "end_date" => _end_date_str = kv[1].to_string(),
                    _ => {}
                }
            }
        }

        // Parse ranges (e.g. "5-20" -> min=5, max=20)
        let fast_parts: Vec<usize> = fast_range.split('-').filter_map(|s| s.parse().ok()).collect();
        let slow_parts: Vec<usize> = slow_range.split('-').filter_map(|s| s.parse().ok()).collect();
        let fast_min = fast_parts.first().copied().unwrap_or(5);
        let fast_max = fast_parts.get(1).copied().unwrap_or(20);
        let slow_min = slow_parts.first().copied().unwrap_or(20);
        let slow_max = slow_parts.get(1).copied().unwrap_or(50);

        // Run actual backtests for each parameter combination
        let mut results = Vec::new();
        let step_fast = if is_paid { 2 } else { 5 };
        let step_slow = if is_paid { 5 } else { 10 };

        for fast in (fast_min..=fast_max).step_by(step_fast) {
            for slow in (slow_min..=slow_max).step_by(step_slow) {
                if fast >= slow {
                    continue;
                }
                // Run the real backtester for this parameter combo
                let csv_path = format!("data/{}", symbol);
                match run_actual_backtest(&csv_path, fast, slow, 1, cash, 0.60, "2026-05-01", "2026-05-18") {
                    Ok(report_json) => {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&report_json) {
                            let pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                            let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.01);
                            let fills = val["fills"].as_u64().unwrap_or(0);
                            let wins = val["wins"].as_u64().unwrap_or(0);
                            let win_rate = if fills > 0 { wins as f64 / fills as f64 } else { 0.0 };

                            // Compute Sharpe/Sortino from equity curve
                            let mut returns = Vec::new();
                            if let Some(eq_curve) = val["equity_curve"].as_array() {
                                let mut prev_eq = cash;
                                for (i, item) in eq_curve.iter().enumerate() {
                                    if let Some(arr) = item.as_array() {
                                        if arr.len() == 2 {
                                            if let Some(curr_eq) = arr[1].as_f64() {
                                                if i > 0 && prev_eq > 0.0 {
                                                    returns.push((curr_eq - prev_eq) / prev_eq);
                                                }
                                                prev_eq = curr_eq;
                                            }
                                        }
                                    }
                                }
                            }
                            let n = returns.len();
                            let mean = if n > 0 { returns.iter().sum::<f64>() / n as f64 } else { 0.0 };
                            let variance = if n > 1 {
                                returns.iter().map(|&r| (r - mean).powi(2)).sum::<f64>() / (n - 1) as f64
                            } else { 0.0 };
                            let std_dev = variance.sqrt();
                            let ann = (252.0 * 5040.0_f64).sqrt();
                            let sharpe = if std_dev > 0.0 { (mean / std_dev) * ann } else { 0.0 };
                            let sharpe = sharpe.clamp(-10.0, 10.0);

                            let ds_var = if n > 1 {
                                returns.iter().map(|&r| if r < 0.0 { (r - mean).powi(2) } else { 0.0 }).sum::<f64>() / (n - 1) as f64
                            } else { 0.0 };
                            let sortino = if ds_var.sqrt() > 0.0 { (mean / ds_var.sqrt()) * ann } else { 0.0 };
                            let sortino = sortino.clamp(-10.0, 10.0);

                            results.push(serde_json::json!({
                                "fast": fast,
                                "slow": slow,
                                "sharpe": sharpe,
                                "sortino": sortino,
                                "pnl": pnl,
                                "win_rate": win_rate,
                                "max_dd": max_dd
                            }));
                        }
                    }
                    Err(_) => {
                        // Skip failed parameter combos
                    }
                }
            }
        }

        let response_json = serde_json::json!({
            "results": results,
            "tier": if is_paid { "paid" } else { "free" },
            "symbol": symbol,
            "cash": cash
        });

        let body = response_json.to_string();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        return Ok(());
    }

    // Handle Backtest API Requests
    if path.starts_with("/api/backtest") {
        let query_str = path.split('?').nth(1).unwrap_or("");
        let mut fast = 10;
        let mut slow = 30;
        let mut cash = 50000.0;
        let mut qty = 1;
        let mut symbol = "es_futures_20260515.csv".to_string();
        let mut start_date_str = "2026-05-01".to_string();
        let mut end_date_str = "2026-05-18".to_string();
        let mut confidence_threshold = 0.60;

        for pair in query_str.split('&') {
            let kv: Vec<&str> = pair.split('=').collect();
            if kv.len() == 2 {
                match kv[0] {
                    "fast" => fast = kv[1].parse().unwrap_or(10),
                    "slow" => slow = kv[1].parse().unwrap_or(30),
                    "cash" => cash = kv[1].parse().unwrap_or(50000.0),
                    "qty" => qty = kv[1].parse().unwrap_or(1),
                    "symbol" => symbol = kv[1].to_string(),
                    "start_date" => start_date_str = kv[1].to_string(),
                    "end_date" => end_date_str = kv[1].to_string(),
                    "confidence_threshold" => {
                        let pct: f64 = kv[1].parse().unwrap_or(60.0);
                        confidence_threshold = pct / 100.0;
                    }
                    _ => {}
                }
            }
        }

        // Downloader for CME/Yahoo contracts
        let is_yahoo_symbol = symbol.contains('=') || !symbol.ends_with(".csv");
        let csv_path = if is_yahoo_symbol {
            match market_data::YahooBarSource::fetch(&symbol, 30).await {
                Ok(_) => {
                    let date_str = chrono::Utc::now().format("%Y%m%d").to_string();
                    format!("data/{}_{}.csv", symbol.to_lowercase(), date_str)
                }
                Err(e) => {
                    println!("Error fetching Yahoo Finance data: {:?}", e);
                    format!("data/{}", symbol)
                }
            }
        } else {
            format!("data/{}", symbol)
        };

        let csv_path_clone = csv_path.clone();
        let start_date_clone = start_date_str.clone();
        let end_date_clone = end_date_str.clone();

        let run_result = std::panic::catch_unwind(move || {
            run_actual_backtest(
                &csv_path_clone,
                fast,
                slow,
                qty,
                cash,
                confidence_threshold,
                &start_date_clone,
                &end_date_clone,
            )
        });

        match run_result {
            Ok(Ok(report_json)) => {
                if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&report_json) {
                    let mut profile = volume_profile::VolumeProfile::new(0.25);
                    
                    let bars = if let Ok(source) = market_data::CsvBarSource::open(&csv_path) {
                        source.filter_map(Result::ok).collect::<Vec<event_model::Bar>>()
                    } else {
                        let mut synthetic_bars = Vec::new();
                        let mut current_price = 5000.0;
                        let mut current_time = core_types::Ts::from_nanos(1715731200000000000);
                        for i in 0..1000 {
                            let change = ((i as f64 * 0.05).sin() * 5.0) + ((i as f64 * 0.13).cos() * 2.0);
                            current_price += change;
                            synthetic_bars.push(event_model::Bar {
                                ts: current_time,
                                duration_ns: 5_000_000_000,
                                open: core_types::Price::new(current_price - 1.0),
                                high: core_types::Price::new(current_price + 2.0),
                                low: core_types::Price::new(current_price - 2.0),
                                close: core_types::Price::new(current_price),
                                volume: 1500,
                            });
                            current_time = core_types::Ts::from_nanos(current_time.nanos() + 5_000_000_000);
                        }
                        synthetic_bars
                    };

                    let start_ts = chrono::NaiveDate::parse_from_str(&start_date_str, "%Y-%m-%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                        .map(|dt| dt.and_utc().timestamp_nanos_opt().unwrap_or(0))
                        .unwrap_or(0);

                    let end_ts = chrono::NaiveDate::parse_from_str(&end_date_str, "%Y-%m-%d")
                        .ok()
                        .and_then(|d| d.and_hms_opt(23, 59, 59))
                        .map(|dt| dt.and_utc().timestamp_nanos_opt().unwrap_or(i64::MAX))
                        .unwrap_or(i64::MAX);

                    let filtered_bars: Vec<event_model::Bar> = bars.into_iter()
                        .filter(|b| {
                            let t = b.ts.nanos();
                            t >= start_ts && t <= end_ts
                        })
                        .collect();

                    for bar in &filtered_bars {
                        profile.add_bar(bar);
                    }

                    let va = profile.value_area(0.70).unwrap_or(volume_profile::ValueAreaInfo {
                        poc: profile.point_of_control().map(|(p, _)| p).unwrap_or(5000.0),
                        poc_volume: profile.total_volume() / 10,
                        val: profile.min_price + 2.0,
                        vah: profile.max_price - 2.0,
                        va_volume: profile.total_volume() / 2,
                    });

                    val["volume_profile"] = serde_json::json!({
                        "poc": va.poc,
                        "val": va.val,
                        "vah": va.vah,
                        "vwap": profile.vwap().unwrap_or(va.poc),
                        "total_volume": profile.total_volume(),
                        "max_price": profile.max_price,
                        "min_price": profile.min_price
                    });

                    let range_val = if profile.max_price > profile.min_price { profile.max_price - profile.min_price } else { 0.0 };
                    let fib_382 = profile.max_price - range_val * 0.382;
                    let fib_500 = profile.max_price - range_val * 0.500;
                    let fib_618 = profile.max_price - range_val * 0.618;

                    let backtest_orb_high = filtered_bars.iter().take(30).map(|b| b.high.value()).fold(f64::NEG_INFINITY, f64::max);
                    let backtest_orb_low = filtered_bars.iter().take(30).map(|b| b.low.value()).fold(f64::INFINITY, f64::min);

                    val["fib_orb"] = serde_json::json!({
                        "orb_high": if backtest_orb_high == f64::NEG_INFINITY { 5000.0 } else { backtest_orb_high },
                        "orb_low": if backtest_orb_low == f64::INFINITY { 5000.0 } else { backtest_orb_low },
                        "fib_382": fib_382,
                        "fib_500": fib_500,
                        "fib_618": fib_618
                    });

                    // Upgraded Institutional Analytics Core
                    let mut returns = Vec::new();
                    if let Some(eq_curve) = val["equity_curve"].as_array() {
                        let mut prev_eq = cash;
                        for (i, item) in eq_curve.iter().enumerate() {
                            if let Some(arr) = item.as_array() {
                                if arr.len() == 2 {
                                    if let Some(curr_eq) = arr[1].as_f64() {
                                        if i > 0 && prev_eq > 0.0 {
                                            returns.push((curr_eq - prev_eq) / prev_eq);
                                        }
                                        prev_eq = curr_eq;
                                    }
                                }
                            }
                        }
                    }

                    let n = returns.len();
                    let mean = if n > 0 { returns.iter().sum::<f64>() / n as f64 } else { 0.0 };
                    let variance = if n > 1 {
                        returns.iter().map(|&r| (r - mean).powi(2)).sum::<f64>() / (n - 1) as f64
                    } else {
                        0.0
                    };
                    let std_dev = variance.sqrt();

                    let ann_factor = (252.0 * 5040.0 as f64).sqrt();
                    let sharpe = if std_dev > 0.0 { (mean / std_dev) * ann_factor } else { 0.0 };
                    let sharpe = if sharpe.is_nan() || sharpe.is_infinite() { 0.0 } else { sharpe.clamp(-10.0, 10.0) };

                    let downside_variance = if n > 1 {
                        let downside_diffs: Vec<f64> = returns.iter()
                            .map(|&r| if r < 0.0 { (r - mean).powi(2) } else { 0.0 })
                            .collect();
                        downside_diffs.iter().sum::<f64>() / (n - 1) as f64
                    } else {
                        0.0
                    };
                    let downside_std_dev = downside_variance.sqrt();
                    let sortino = if downside_std_dev > 0.0 { (mean / downside_std_dev) * ann_factor } else { 0.0 };
                    let sortino = if sortino.is_nan() || sortino.is_infinite() { 0.0 } else { sortino.clamp(-10.0, 10.0) };

                    let realized_pnl = val["realized_pnl"].as_f64().unwrap_or(0.0);
                    let max_dd = val["max_drawdown"].as_f64().unwrap_or(0.01);
                    
                    let net_profit_pct = realized_pnl / cash;
                    let max_dd_pct = max_dd / cash;
                    let calmar = if max_dd_pct > 0.0 { net_profit_pct / max_dd_pct } else { 0.0 };
                    let calmar = if calmar.is_nan() || calmar.is_infinite() { 0.0 } else { calmar.clamp(-10.0, 10.0) };

                    let benchmark_r = 0.08 / (252.0 * 5040.0);
                    let tracking_variance = if n > 1 {
                        returns.iter().map(|&r| (r - benchmark_r).powi(2)).sum::<f64>() / (n - 1) as f64
                    } else {
                        0.0001
                    };
                    let tracking_error = tracking_variance.sqrt();
                    let info_ratio = if tracking_error > 0.0 { (mean - benchmark_r) / tracking_error } else { 0.0 };
                    let info_ratio = if info_ratio.is_nan() || info_ratio.is_infinite() { 0.0 } else { info_ratio.clamp(-10.0, 10.0) };

                    let mut sorted_returns = returns.clone();
                    sorted_returns.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    
                    let var_95 = if !sorted_returns.is_empty() {
                        let idx = (sorted_returns.len() as f64 * 0.05) as usize;
                        let val = sorted_returns[idx.min(sorted_returns.len() - 1)];
                        val.abs() * cash
                    } else {
                        0.0
                    };

                    let expected_shortfall = if !sorted_returns.is_empty() {
                        let cutoff_idx = (sorted_returns.len() as f64 * 0.05) as usize;
                        let slice = &sorted_returns[0..cutoff_idx.max(1)];
                        let avg_worst_r = slice.iter().sum::<f64>() / slice.len() as f64;
                        avg_worst_r.abs() * cash
                    } else {
                        0.0
                    };

                    let fills_count = val["fills"].as_u64().unwrap_or(0);
                    let slippage_impact = 0.01 * std_dev * (qty as f64).sqrt();
                    let total_ac_slippage = fills_count as f64 * slippage_impact * cash;

                    // Box-Muller Monte Carlo engine
                    let mut ending_values = Vec::with_capacity(1000);
                    {
                        let mut rng = rand::thread_rng();
                        for _ in 0..1000 {
                            let mut path_equity = cash;
                            for _ in 0..n.min(200) {
                                let u1: f64 = rng.gen();
                                let u2: f64 = rng.gen();
                                let ln_val: f64 = u1.ln();
                                let z0 = (-2.0 * ln_val).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
                                let simulated_r = mean + std_dev * z0;
                                path_equity *= 1.0 + simulated_r;
                            }
                            ending_values.push(path_equity);
                        }
                    }
                    ending_values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let mc_10 = ending_values[100];
                    let mc_50 = ending_values[500];
                    let mc_90 = ending_values[900];

                    val["institutional_stats"] = serde_json::json!({
                        "sharpe": sharpe,
                        "sortino": sortino,
                        "calmar": calmar,
                        "information_ratio": info_ratio,
                        "var_95": var_95,
                        "expected_shortfall": expected_shortfall,
                        "almgren_chriss_slippage": total_ac_slippage,
                        "mc_10": mc_10,
                        "mc_50": mc_50,
                        "mc_90": mc_90
                    });

                    let final_json = serde_json::to_string(&val).unwrap_or(report_json);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        final_json.len()
                    );
                    stream.write_all(header.as_bytes()).await?;
                    stream.write_all(final_json.as_bytes()).await?;
                } else {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        report_json.len()
                    );
                    stream.write_all(header.as_bytes()).await?;
                    stream.write_all(report_json.as_bytes()).await?;
                }
            }
            _ => {
                let error_payload = serde_json::json!({
                    "error": format!("Failed to run backtest on data/{}", symbol)
                }).to_string();
                let header = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    error_payload.len()
                );
                stream.write_all(header.as_bytes()).await?;
                stream.write_all(error_payload.as_bytes()).await?;
            }
        }
        stream.flush().await?;
        return Ok(());
    }

    if method != "GET" {
        let response = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n";
        stream.write_all(response.as_bytes()).await?;
        return Ok(());
    }

    // Serve embedded static files
    let file_path = if path == "/" || path == "/index.html" {
        "index.html"
    } else {
        path.trim_start_matches('/')
    };

    if let Some(file) = Asset::get(file_path) {
        let content_type = match file_path.split('.').last() {
            Some("html") => "text/html",
            Some("css") => "text/css",
            Some("js") => "application/javascript",
            _ => "application/octet-stream",
        };
        let body = file.data.as_ref();
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            content_type,
            body.len()
        );
        stream.write_all(header.as_bytes()).await?;
        stream.write_all(body).await?;
    } else {
        let response = "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\n\r\nNot Found";
        stream.write_all(response.as_bytes()).await?;
    }

    stream.flush().await?;
    Ok(())
}

struct MultiStrategyConsensusStrategy {
    strategy_id: core_types::ids::StrategyId,
    symbol: String,
    fast: usize,
    slow: usize,
    qty: i64,
    confidence_threshold: f64,
    regimes: std::sync::Arc<Vec<regime_filter::RegimeSnapshot>>,
    idx: usize,
    fast_ma_acc: f64,
    slow_ma_acc: f64,
    volume_profile: volume_profile::VolumeProfile,
    orb_high: f64,
    orb_low: f64,
    bar_count: usize,
    current_position_qty: i64,
    // RSI state
    rsi_period: usize,
    rsi_avg_gain: f64,
    rsi_avg_loss: f64,
    rsi_prev_close: f64,
    rsi_count: usize,
    // Bollinger state
    bb_period: usize,
    bb_num_std: f64,
    bb_closes: std::collections::VecDeque<f64>,
    // VWAP Deviation state
    vwap_cum_vol: f64,
    vwap_cum_pv: f64,
    vwap_cum_pv2: f64,
    vwap_count: usize,
    // Live execution: current regime snapshot
    live_regime_snap: Option<regime_filter::RegimeSnapshot>,
    // ATR state for adaptive thresholds
    atr_period: usize,
    atr_sum: f64,
    atr_prev_close: f64,
    atr_count: usize,
    atr_value: f64,
    // Anti-churn: bars since last signal
    bars_since_signal: usize,
    flatten_cooldown: usize,
    // Trailing stop
    entry_price: f64,
    best_price_since_entry: f64,
    trailing_stop_atr_mult: f64,
    // Previous MA cross state for crossover detection
    prev_fast_above_slow: Option<bool>,
    // Time-based exit: max bars to hold a position
    max_hold_bars: usize,
    bars_in_position: usize,
}

impl strategy_api::Strategy for MultiStrategyConsensusStrategy {
    fn id(&self) -> &core_types::ids::StrategyId {
        &self.strategy_id
    }

    fn on_start(&mut self, _meta: &core_types::InstrumentMeta) {}

    fn on_bar(&mut self, _ctx: &strategy_api::StrategyCtx<'_>, bar: &event_model::Bar, out: &mut Vec<event_model::OrderIntent>) {
        self.volume_profile.add_bar(bar);
        self.bar_count += 1;

        let price = bar.close.value();
        
        let fast_alpha = 2.0 / (self.fast as f64 + 1.0);
        let slow_alpha = 2.0 / (self.slow as f64 + 1.0);
        
        if self.fast_ma_acc == 0.0 {
            self.fast_ma_acc = price;
        } else {
            self.fast_ma_acc = fast_alpha * price + (1.0 - fast_alpha) * self.fast_ma_acc;
        }
        
        if self.slow_ma_acc == 0.0 {
            self.slow_ma_acc = price;
        } else {
            self.slow_ma_acc = slow_alpha * price + (1.0 - slow_alpha) * self.slow_ma_acc;
        }

        // ATR calculation (true range)
        let tr = if self.atr_count == 0 {
            bar.high.value() - bar.low.value()
        } else {
            let hl = bar.high.value() - bar.low.value();
            let hc = (bar.high.value() - self.atr_prev_close).abs();
            let lc = (bar.low.value() - self.atr_prev_close).abs();
            hl.max(hc).max(lc)
        };
        self.atr_prev_close = price;
        self.atr_count += 1;
        if self.atr_count <= self.atr_period {
            self.atr_sum += tr;
            if self.atr_count == self.atr_period {
                self.atr_value = self.atr_sum / self.atr_period as f64;
            }
        } else {
            self.atr_value = (self.atr_value * (self.atr_period - 1) as f64 + tr) / self.atr_period as f64;
        }

        // ORB: first ~30 minutes scaled by bar duration (e.g. 2 bars for 15m)
        let orb_bars = (30.max(self.fast)).min(10);
        if self.bar_count <= orb_bars {
            self.orb_high = self.orb_high.max(bar.high.value());
            self.orb_low = self.orb_low.min(bar.low.value());
        }

        let snap = if self.idx < self.regimes.len() {
            self.regimes.get(self.idx)
        } else {
            self.live_regime_snap.as_ref()
        };
        self.idx += 1;

        // Compute RSI
        let rsi_val = {
            if self.rsi_count == 0 {
                self.rsi_prev_close = price;
                self.rsi_count += 1;
                None
            } else {
                let change = price - self.rsi_prev_close;
                self.rsi_prev_close = price;
                self.rsi_count += 1;
                let gain = if change > 0.0 { change } else { 0.0 };
                let loss = if change < 0.0 { -change } else { 0.0 };
                if self.rsi_count <= self.rsi_period {
                    self.rsi_avg_gain += gain / self.rsi_period as f64;
                    self.rsi_avg_loss += loss / self.rsi_period as f64;
                    None
                } else {
                    self.rsi_avg_gain = (self.rsi_avg_gain * (self.rsi_period - 1) as f64 + gain) / self.rsi_period as f64;
                    self.rsi_avg_loss = (self.rsi_avg_loss * (self.rsi_period - 1) as f64 + loss) / self.rsi_period as f64;
                    if self.rsi_avg_loss == 0.0 { Some(100.0) }
                    else {
                        let rs = self.rsi_avg_gain / self.rsi_avg_loss;
                        Some(100.0 - (100.0 / (1.0 + rs)))
                    }
                }
            }
        };

        // Compute Bollinger Bands
        if self.bb_closes.len() == self.bb_period {
            self.bb_closes.pop_front();
        }
        self.bb_closes.push_back(price);
        let bb_bands = if self.bb_closes.len() >= self.bb_period {
            let sum: f64 = self.bb_closes.iter().sum();
            let mean = sum / self.bb_period as f64;
            let var: f64 = self.bb_closes.iter().map(|&x| (x - mean).powi(2)).sum::<f64>() / self.bb_period as f64;
            let sd = var.sqrt();
            Some((mean - self.bb_num_std * sd, mean, mean + self.bb_num_std * sd))
        } else {
            None
        };

        // Compute VWAP z-score
        let typical = (bar.high.value() + bar.low.value() + price) / 3.0;
        let vol_f = bar.volume as f64;
        self.vwap_cum_vol += vol_f;
        self.vwap_cum_pv += typical * vol_f;
        self.vwap_cum_pv2 += typical * typical * vol_f;
        self.vwap_count += 1;
        let vwap_z = if self.vwap_cum_vol > 0.0 && self.vwap_count >= 20 {
            let vw = self.vwap_cum_pv / self.vwap_cum_vol;
            let var = (self.vwap_cum_pv2 / self.vwap_cum_vol) - vw * vw;
            let sd = if var > 0.0 { var.sqrt() } else { 0.0 };
            if sd > 0.001 { Some((price - vw) / sd) } else { None }
        } else {
            None
        };

        if self.bar_count < self.slow {
            return;
        }

        // Use ATR for adaptive thresholds (fallback to 0.5 for 1m bars)
        let atr = if self.atr_value > 0.0 { self.atr_value } else { 0.5 };

        // Track MA cross state for trend
        let fast_above_slow = self.fast_ma_acc > self.slow_ma_acc;
        self.prev_fast_above_slow = Some(fast_above_slow);

        let has_long = self.current_position_qty > 0;
        let has_short = self.current_position_qty < 0;

        // Track time in position
        if has_long || has_short {
            self.bars_in_position += 1;
        } else {
            self.bars_in_position = 0;
        }

        // === EXIT LOGIC (checked before entry) ===

        // Profit target: exit at 1.0 * ATR profit
        let profit_target = atr * 1.0;
        if has_long && self.entry_price > 0.0 && price >= self.entry_price + profit_target {
            out.push(event_model::OrderIntent {
                ts: bar.ts, strategy: self.strategy_id.clone(),
                symbol: core_types::Symbol(self.symbol.clone()),
                side: core_types::Side::Sell,
                qty: core_types::Qty(self.current_position_qty),
                order_type: event_model::OrderType::Market,
                client_tag: "profit-target".to_string(),
            });
            self.entry_price = 0.0;
            self.best_price_since_entry = 0.0;
            self.bars_in_position = 0;
            self.bars_since_signal = 0;
            return;
        }
        if has_short && self.entry_price > 0.0 && price <= self.entry_price - profit_target {
            out.push(event_model::OrderIntent {
                ts: bar.ts, strategy: self.strategy_id.clone(),
                symbol: core_types::Symbol(self.symbol.clone()),
                side: core_types::Side::Buy,
                qty: core_types::Qty(self.current_position_qty.abs()),
                order_type: event_model::OrderType::Market,
                client_tag: "profit-target".to_string(),
            });
            self.entry_price = 0.0;
            self.best_price_since_entry = 0.0;
            self.bars_in_position = 0;
            self.bars_since_signal = 0;
            return;
        }

        // Hard stop loss: exit at 1.5 * ATR loss
        let stop_loss = atr * 1.5;
        if has_long && self.entry_price > 0.0 && price <= self.entry_price - stop_loss {
            out.push(event_model::OrderIntent {
                ts: bar.ts, strategy: self.strategy_id.clone(),
                symbol: core_types::Symbol(self.symbol.clone()),
                side: core_types::Side::Sell,
                qty: core_types::Qty(self.current_position_qty),
                order_type: event_model::OrderType::Market,
                client_tag: "stop-loss".to_string(),
            });
            self.entry_price = 0.0;
            self.best_price_since_entry = 0.0;
            self.bars_in_position = 0;
            self.bars_since_signal = 0;
            return;
        }
        if has_short && self.entry_price > 0.0 && price >= self.entry_price + stop_loss {
            out.push(event_model::OrderIntent {
                ts: bar.ts, strategy: self.strategy_id.clone(),
                symbol: core_types::Symbol(self.symbol.clone()),
                side: core_types::Side::Buy,
                qty: core_types::Qty(self.current_position_qty.abs()),
                order_type: event_model::OrderType::Market,
                client_tag: "stop-loss".to_string(),
            });
            self.entry_price = 0.0;
            self.best_price_since_entry = 0.0;
            self.bars_in_position = 0;
            self.bars_since_signal = 0;
            return;
        }

        // Time-based exit: force flatten after max_hold_bars
        if (has_long || has_short) && self.bars_in_position >= self.max_hold_bars {
            if has_long {
                out.push(event_model::OrderIntent {
                    ts: bar.ts, strategy: self.strategy_id.clone(),
                    symbol: core_types::Symbol(self.symbol.clone()),
                    side: core_types::Side::Sell,
                    qty: core_types::Qty(self.current_position_qty),
                    order_type: event_model::OrderType::Market,
                    client_tag: "time-exit".to_string(),
                });
            } else {
                out.push(event_model::OrderIntent {
                    ts: bar.ts, strategy: self.strategy_id.clone(),
                    symbol: core_types::Symbol(self.symbol.clone()),
                    side: core_types::Side::Buy,
                    qty: core_types::Qty(self.current_position_qty.abs()),
                    order_type: event_model::OrderType::Market,
                    client_tag: "time-exit".to_string(),
                });
            }
            self.entry_price = 0.0;
            self.best_price_since_entry = 0.0;
            self.bars_in_position = 0;
            self.bars_since_signal = 0;
            return;
        }

        // === ENTRY LOGIC: Trend-filtered pullback ===
        // Step 1: Determine trend using MA relationship
        let uptrend = self.fast_ma_acc > self.slow_ma_acc;

        // Step 2: Count pullback signals (how oversold/overbought in trend direction)
        let mut pullback_score = 0u32;

        // Pullback detector 1: RSI in pullback zone
        if let Some(rsi) = rsi_val {
            if uptrend && rsi < 45.0 { pullback_score += 1; }
            if !uptrend && rsi > 55.0 { pullback_score += 1; }
        }

        // Pullback detector 2: Price below/above Bollinger Band
        if let Some((lower, _middle, upper)) = bb_bands {
            if uptrend && price < lower { pullback_score += 1; }
            if !uptrend && price > upper { pullback_score += 1; }
        }

        // Pullback detector 3: Price deviation from VWAP
        let vwap = self.volume_profile.vwap().unwrap_or(price);
        let vwap_dev = (price - vwap) / atr;
        if uptrend && vwap_dev < -0.3 { pullback_score += 1; }
        if !uptrend && vwap_dev > 0.3 { pullback_score += 1; }

        // Pullback detector 4: Price near slow MA support/resistance
        let ma_dist = (price - self.slow_ma_acc) / atr;
        if uptrend && ma_dist > -0.5 && ma_dist < 0.3 { pullback_score += 1; }
        if !uptrend && ma_dist < 0.5 && ma_dist > -0.3 { pullback_score += 1; }

        // Pullback detector 5: VWAP z-score extreme
        if let Some(z) = vwap_z {
            if uptrend && z < -0.5 { pullback_score += 1; }
            if !uptrend && z > 0.5 { pullback_score += 1; }
        }

        // Regime Filter: suppress in inactive
        let mut regime_ok = true;
        if let Some(s) = snap {
            if s.regime == regime_filter::MarketRegime::Inactive {
                regime_ok = false;
            }
        }

        // Minimum pullback signals required (configurable via confidence)
        // confidence 0.40 → need 2 signals, 0.60 → need 3, 0.80 → need 4
        let min_signals = ((self.confidence_threshold * 5.0).ceil() as u32).max(1).min(5);
        // Post-exit cooldown: wait at least 5 bars after last exit before re-entering
        // bars_since_signal resets to 0 on exit; entry_price == 0 + no position means we exited
        let cooldown_ok = self.bars_since_signal >= 5;
        let entry_signal = regime_ok && cooldown_ok && pullback_score >= min_signals && !(has_long || has_short);

        self.bars_since_signal += 1;

        if entry_signal {
            self.bars_since_signal = 0;
            if uptrend {
                out.push(event_model::OrderIntent {
                    ts: bar.ts, strategy: self.strategy_id.clone(),
                    symbol: core_types::Symbol(self.symbol.clone()),
                    side: core_types::Side::Buy,
                    qty: core_types::Qty(self.qty),
                    order_type: event_model::OrderType::Market,
                    client_tag: "pullback-entry".to_string(),
                });
                self.entry_price = price;
                self.best_price_since_entry = price;
                self.bars_in_position = 0;
            } else {
                out.push(event_model::OrderIntent {
                    ts: bar.ts, strategy: self.strategy_id.clone(),
                    symbol: core_types::Symbol(self.symbol.clone()),
                    side: core_types::Side::Sell,
                    qty: core_types::Qty(self.qty),
                    order_type: event_model::OrderType::Market,
                    client_tag: "pullback-entry".to_string(),
                });
                self.entry_price = price;
                self.best_price_since_entry = price;
                self.bars_in_position = 0;
            }
        }
    }

    fn on_position_update(&mut self, evt: &event_model::PositionUpdateEvt) {
        if evt.symbol == core_types::Symbol(self.symbol.clone()) {
            self.current_position_qty = evt.net_qty.value();
        }
    }
}

fn run_actual_backtest(
    csv_path: &str,
    fast: usize,
    slow: usize,
    qty: i64,
    cash: f64,
    confidence_threshold: f64,
    start_date_str: &str,
    end_date_str: &str,
) -> Result<String, anyhow::Error> {
    use core_types::InstrumentMeta;
    use event_model::Bar;
    use market_data::CsvBarSource;
    use prop_rules::{PropRules, PropRulesConfig};
    use regime_filter::RegimeClassifier;
    use backtester::{BacktestConfig, Backtester};
    use execution_sim::SlippageModel;

    let meta = InstrumentMeta::es_like();
    
    // Load CSV or generate synthetic fallback
    let bars = if let Ok(source) = CsvBarSource::open(csv_path) {
        source.filter_map(Result::ok).collect::<Vec<Bar>>()
    } else {
        println!("CSV path {} not found, falling back to synthetic bar generator.", csv_path);
        let mut synthetic_bars = Vec::new();
        let mut current_price = 5000.0;
        let mut current_time = core_types::Ts::from_nanos(1715731200000000000); // May 15 2026
        for i in 0..1000 {
            let change = ((i as f64 * 0.05).sin() * 5.0) + ((i as f64 * 0.13).cos() * 2.0);
            current_price += change;
            synthetic_bars.push(Bar {
                ts: current_time,
                duration_ns: 5_000_000_000, // 5 seconds
                open: core_types::Price::new(current_price - 1.0),
                high: core_types::Price::new(current_price + 2.0),
                low: core_types::Price::new(current_price - 2.0),
                close: core_types::Price::new(current_price),
                volume: 1500,
            });
            current_time = core_types::Ts::from_nanos(current_time.nanos() + 5_000_000_000);
        }
        synthetic_bars
    };

    if bars.is_empty() {
        return Err(anyhow::anyhow!("No bars loaded"));
    }

    // Filter bars by date range
    let start_ts = chrono::NaiveDate::parse_from_str(start_date_str, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| dt.and_utc().timestamp_nanos_opt().unwrap_or(0))
        .unwrap_or(0);

    let end_ts = chrono::NaiveDate::parse_from_str(end_date_str, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(23, 59, 59))
        .map(|dt| dt.and_utc().timestamp_nanos_opt().unwrap_or(i64::MAX))
        .unwrap_or(i64::MAX);

    let filtered_bars: Vec<Bar> = bars.into_iter()
        .filter(|bar| {
            let ts = bar.ts.nanos();
            ts >= start_ts && ts <= end_ts
        })
        .collect();

    if filtered_bars.is_empty() {
        return Err(anyhow::anyhow!("No bars found within date range"));
    }

    let mut rules_cfg = PropRulesConfig::typical_50k_eval();
    rules_cfg.starting_balance = cash;
    let rules = PropRules::new(rules_cfg);

    let mut classifier = RegimeClassifier::default_es();
    let mut regimes = Vec::with_capacity(filtered_bars.len());
    for bar in &filtered_bars {
        regimes.push(classifier.on_bar(bar, None));
    }
    let regimes_arc = std::sync::Arc::new(regimes.clone());

    let strategy = MultiStrategyConsensusStrategy {
        strategy_id: core_types::ids::StrategyId::new("multi-strategy-consensus"),
        symbol: meta.symbol.to_string(),
        fast,
        slow,
        qty,
        confidence_threshold,
        regimes: regimes_arc,
        idx: 0,
        fast_ma_acc: 0.0,
        slow_ma_acc: 0.0,
        volume_profile: volume_profile::VolumeProfile::new(0.25),
        orb_high: f64::NEG_INFINITY,
        orb_low: f64::INFINITY,
        bar_count: 0,
        current_position_qty: 0,
        rsi_period: 14,
        rsi_avg_gain: 0.0,
        rsi_avg_loss: 0.0,
        rsi_prev_close: 0.0,
        rsi_count: 0,
        bb_period: 20,
        bb_num_std: 2.0,
        bb_closes: std::collections::VecDeque::with_capacity(20),
        vwap_cum_vol: 0.0,
        vwap_cum_pv: 0.0,
        vwap_cum_pv2: 0.0,
        vwap_count: 0,
        live_regime_snap: None,
        atr_period: 14,
        atr_sum: 0.0,
        atr_prev_close: 0.0,
        atr_count: 0,
        atr_value: 0.0,
        bars_since_signal: 0,
        flatten_cooldown: 4,
        entry_price: 0.0,
        best_price_since_entry: 0.0,
        trailing_stop_atr_mult: 1.5,
        prev_fast_above_slow: None,
        max_hold_bars: 25,
        bars_in_position: 0,
    };

    let cfg = BacktestConfig::single(meta, cash, SlippageModel::default());
    let bt = Backtester::new(cfg, strategy, rules);
    let mut report = bt.run(filtered_bars.iter().copied());
    report.regimes = regimes;

    let json_str = serde_json::to_string(&report)?;
    Ok(json_str)
}

/// Run backtest on pre-loaded bars (used by 15m aggregation test harness).
fn run_actual_backtest_bars(
    bars: &[event_model::Bar],
    fast: usize,
    slow: usize,
    qty: i64,
    cash: f64,
    confidence_threshold: f64,
) -> Result<String, anyhow::Error> {
    use core_types::InstrumentMeta;
    use event_model::Bar;
    use prop_rules::{PropRules, PropRulesConfig};
    use regime_filter::RegimeClassifier;
    use backtester::{BacktestConfig, Backtester};
    use execution_sim::SlippageModel;

    let meta = InstrumentMeta::es_like();
    if bars.is_empty() {
        return Err(anyhow::anyhow!("No bars provided"));
    }

    let mut rules_cfg = PropRulesConfig::typical_50k_eval();
    rules_cfg.starting_balance = cash;
    let rules = PropRules::new(rules_cfg);

    let mut classifier = RegimeClassifier::default_es();
    let mut regimes = Vec::with_capacity(bars.len());
    for bar in bars {
        regimes.push(classifier.on_bar(bar, None));
    }
    let regimes_arc = std::sync::Arc::new(regimes.clone());

    let strategy = MultiStrategyConsensusStrategy {
        strategy_id: core_types::ids::StrategyId::new("multi-strategy-consensus"),
        symbol: meta.symbol.to_string(),
        fast,
        slow,
        qty,
        confidence_threshold,
        regimes: regimes_arc,
        idx: 0,
        fast_ma_acc: 0.0,
        slow_ma_acc: 0.0,
        volume_profile: volume_profile::VolumeProfile::new(0.25),
        orb_high: f64::NEG_INFINITY,
        orb_low: f64::INFINITY,
        bar_count: 0,
        current_position_qty: 0,
        rsi_period: 14,
        rsi_avg_gain: 0.0,
        rsi_avg_loss: 0.0,
        rsi_prev_close: 0.0,
        rsi_count: 0,
        bb_period: 20,
        bb_num_std: 2.0,
        bb_closes: std::collections::VecDeque::with_capacity(20),
        vwap_cum_vol: 0.0,
        vwap_cum_pv: 0.0,
        vwap_cum_pv2: 0.0,
        vwap_count: 0,
        live_regime_snap: None,
        atr_period: 14,
        atr_sum: 0.0,
        atr_prev_close: 0.0,
        atr_count: 0,
        atr_value: 0.0,
        bars_since_signal: 0,
        flatten_cooldown: 4,
        entry_price: 0.0,
        best_price_since_entry: 0.0,
        trailing_stop_atr_mult: 1.5,
        prev_fast_above_slow: None,
        max_hold_bars: 25,
        bars_in_position: 0,
    };

    let cfg = BacktestConfig::single(meta, cash, SlippageModel::default());
    let bt = Backtester::new(cfg, strategy, rules);
    let mut report = bt.run(bars.iter().copied());
    report.regimes = regimes;

    let json_str = serde_json::to_string(&report)?;
    Ok(json_str)
}

