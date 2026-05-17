# trading-platform

Futures-focused, prop-firm-compliant, event-driven Rust **signal generation
platform**. The system detects optimal entry/exit points and delivers signals
with minimal latency — the human operator decides whether to act.

**This is NOT an auto-trading bot.** Signals are advisory; execution is manual.

## Implemented phases

- Phase 0–4: Core event model, replay, backtest, risk engine, prop-firm rules
- Phase 5: Validation framework (CPCV, Deflated Sharpe, PBO)
- Phase 6: Signal model (entry/exit, confidence, targets, expiry)
- Phase 7: Feature engine (online incremental indicators)
- Phase 8: Signal generator (strategy → signal adapter with confidence gating)
- Phase 9: Feed handler (async WebSocket data connection)
- Phase 10: Signal server (WebSocket delivery + webhook dispatch)

## Design principles

1. **Signal-first** — the system emits actionable signals, not orders.
2. **Minimal latency** — streaming indicators, zero-alloc hot path, async I/O.
3. **Research / production parity** via a single canonical `Event` stream.
4. **Deterministic replay** — same input + same seed = same output.
5. **Fail-closed risk** — every signal must pass confidence + urgency gates.
6. **No retail-bot nonsense** — fills are modeled, not assumed; slippage is
   explicit; PnL accounting includes mark-to-market and realized.

## Workspace layout

```text
trading-platform/
├── Cargo.toml                 # workspace
└── crates/
    ├── core-types/            # Price, Qty, Symbol, Side, InstrumentMeta, Clock
    ├── event-model/           # Canonical Event enum + envelope
    ├── market-data/           # CSV ingestion + synthetic bar generator
    ├── replay-engine/         # Deterministic, sorted, replayable event source
    ├── prop-rules/            # Trailing/daily DD, kill switches, session
    ├── risk-engine/           # Equity, PnL, drawdown, position state
    ├── execution-sim/         # Slippage + fill model (backtest only)
    ├── strategy-api/          # Strategy trait + sample MA-cross strategy
    ├── backtester/            # End-to-end backtest orchestration + report
    ├── stats/                 # Sharpe, DSR, Sortino, Calmar, max DD
    ├── walk-forward/          # Purged K-Fold + CPCV (combinatorial CV)
    ├── pbo/                   # Probability of Backtest Overfitting
    ├── signal-model/          # Signal types: action, confidence, targets, expiry
    ├── feature-engine/        # Online indicators: EMA, SMA, RSI, ATR, VWAP, BB, MACD
    ├── signal-gen/            # Strategy→Signal adapter + confidence gating
    ├── feed-handler/          # Async WebSocket market data (Tokio)
    ├── signal-server/         # WebSocket server + webhook delivery
    └── cli/                   # `tp` binary
```

## Quick start

```powershell
# from the trading-platform/ directory
cargo build --release
cargo test  --workspace

# Run a synthetic backtest
cargo run -p cli --release -- run-backtest --bars 5000 --seed 42

# Run CPCV validation + PBO over MA parameter grid
cargo run -p cli --release -- validate --bars 5000 --folds 6 --embargo 10

# Print prop-firm rule config
cargo run -p cli --release -- dump-rules

# Print default runtime config as JSON
cargo run -p cli --release -- dump-config
```

## Discord signal notifications

The platform sends rich embeds to Discord on every entry/exit signal:

- **Entry signals** — contract, direction, entry price, stop-loss, take-profit,
  risk/reward ratio, dollar risk, confidence meter
- **Exit signals** — P&L result showing exactly how much you would have made or
  lost if you followed the signal to a T (in dollars, points, and ticks)

### Setup

1. Copy `config.example.json` → `config.json`
2. Replace `discord_webhook` with your Discord webhook URL
3. Run:

```powershell
# Start with config file (recommended)
cargo run --bin tp -- serve --config config.json

# Or pass webhook directly
cargo run --bin tp -- serve --bars 2000 --delay-ms 500 \
  --discord-webhook "https://discord.com/api/webhooks/..."

# Full speed replay (no delay between bars)
cargo run --bin tp -- serve --config config.json --delay-ms 0
```

### Supported CME contracts

| Symbol | Contract | Point Value | Tick Size |
|--------|----------|-------------|-----------|
| ES | E-mini S&P 500 | $50 | 0.25 |
| NQ | E-mini NASDAQ-100 | $20 | 0.25 |
| YM | E-mini Dow | $5 | 1.0 |
| RTY | E-mini Russell 2000 | $50 | 0.10 |
| CL | Crude Oil | $1000 | 0.01 |
| GC | Gold | $100 | 0.10 |
| MES | Micro E-mini S&P 500 | $5 | 0.25 |
| MNQ | Micro E-mini NASDAQ-100 | $2 | 0.25 |

## Signal delivery architecture

```text
┌─────────────────────────────────────────────────────────────┐
│  Real-Time Data Feed (WebSocket)                            │
│       ↓                                                     │
│  Feature Engine (EMA, RSI, ATR, VWAP — O(1) per bar)       │
│       ↓                                                     │
│  Signal Generator (strategy logic + confidence gate)        │
│       ↓                                                     │
│  Signal Server (dedup, history, broadcast)                  │
│       ↓                                                     │
│  ┌─────────────────┬────────────────────┐                   │
│  │ WebSocket push  │ Webhook (Discord,  │                   │
│  │ (dashboard)     │ Telegram, custom)  │                   │
│  └─────────────────┴────────────────────┘                   │
│       ↓                                                     │
│  YOU (manual execution decision)                            │
└─────────────────────────────────────────────────────────────┘
```

> **Important:** the bundled MA-cross strategy is a *plumbing test*, not an
> alpha claim. It exists to validate the signal flow end-to-end.

## What this deliberately does NOT include

- Automatic order execution / broker submission
- Limit-order-book reconstruction (a placeholder fill model is used)
- Distributed deployment, gRPC, NATS, Kafka
- Reinforcement learning, GPU, deep nets

## Next phases (planned)

- Phase 12: Concrete exchange adapters (CME via Rithmic, Databento, etc.)
- Phase 13: Dashboard UI (web-based signal viewer)
- Phase 14: Advanced strategies (microstructure, order flow, ML features)
- Phase 15: Observability (OpenTelemetry, Prometheus, alerting)

## License

Dual-licensed under MIT or Apache-2.0.
