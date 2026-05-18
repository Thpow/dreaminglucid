# Opus Agent Prompt: Full-Featured Trading Platform

---

## CONTEXT

You are building a complete futures trading platform in Rust. The existing codebase at `c:\Users\thoma\OneDrive\Documents\GitHub\dreaminglucid` already has:

- **Workspace crates**: core-types, event-model, market-data, backtester, strategy-api, prop-rules, risk-engine, execution-sim, feature-engine, signal-gen, signal-model, signal-server, feed-handler, runtime, cli, stats, walk-forward, pbo
- **Working CLI**: `tp` binary with `run-backtest`, `validate`, `serve`, `backtest-report`, `run-csv-backtest` commands
- **CSV ingestion**: `CsvBarSource` reads bars from CSV with columns `ts_ns,duration_ns,open,high,low,close,volume`
- **Backtester**: `Backtester` struct with `BacktestReport` output containing bars, intents, fills, P&L, drawdown, prop violations
- **Strategy trait**: `Strategy` with `on_bar()`, `on_position_update()`, `on_start()` hooks
- **MA-cross baseline**: `MaCross` strategy (fast/slow SMA crossover)
- **Prop rules**: `PropRules` with trailing drawdown, daily loss limits, kill switch
- **Feature engine**: EMA, SMA, RSI, ATR, VWAP, BollingerBands, MACD (online incremental)
- **Signal model**: Entry/exit signals with confidence, targets, expiry
- **Signal server**: WebSocket broadcast + Discord webhook delivery
- **Runtime**: Tokio-based orchestrator wiring feed → features → signals → server

The data pipeline currently supports:
- Yahoo Finance 1-minute bars (free, last 30 days)
- Synthetic bar generation (deterministic, seed-based)
- CSV file ingestion

---

## YOUR TASK

Build **four tiers** of the platform, plus a unified dashboard UI. Everything must compile and run. No stubs, no TODOs, no placeholder implementations.

---

## TIER 1: FREE BACKTEST — Full Featured

**Goal**: Maximum backtesting capability using only free data sources. No paid APIs. No recurring costs.

### Data Sources (implement all)

1. **Yahoo Finance** (`yfinance` Python bridge or direct HTTP)
   - 1-minute bars for ES, NQ, YM, RTY, CL, GC futures
   - Last 30 days rolling window
   - Auto-detect most recent trading day
   - Cache downloaded data locally in `data/` directory
   - Handle delisted/expired contract errors gracefully

2. **Alpaca Markets** (free tier API)
   - Historical bars for SPY, QQQ, IWM as ES/NQ/RTY proxies
   - 2 years of 1-minute data
   - Paper trading API for order simulation
   - Real-time WebSocket stream during market hours

3. **Twelve Data** (free tier — 800 API calls/day)
   - 1-minute bars for futures where available
   - 5+ years of daily bars
   - WebSocket real-time feed (free tier limited)

4. **CSV file ingestion** (already exists — enhance it)
   - Auto-detect column mapping (handle different CSV formats)
   - Support gzip/zip compressed CSV
   - Batch import multiple files
   - Validate timestamps are monotonically increasing
   - Auto-fix common timestamp issues (seconds vs milliseconds vs nanoseconds)

### Backtesting Engine (enhance existing)

5. **Multi-symbol backtesting**
   - Run same strategy across ES, NQ, YM, CL simultaneously
   - Correlation matrix between symbols
   - Portfolio-level P&L and risk metrics
   - Cross-symbol signal comparison

6. **Parameter sweeping**
   - Grid search over MA periods (fast: 5-50 step 5, slow: 20-200 step 10)
   - Heatmap output (fast vs slow vs Sharpe)
   - Auto-select best parameters by Sharpe, Sortino, or Calmar
   - Parallel execution using rayon

7. **Walk-forward validation** (enhance existing `walk-forward` crate)
   - Purged K-fold cross-validation
   - Combinatorial Purged Cross-Validation (CPCV)
   - Train/validate/test split with embargo periods
   - Out-of-sample performance metrics per fold
   - Parameter stability score (how often same params win)

8. **Monte Carlo simulation**
   - Reshuffle trade order (1000+ permutations)
   - Randomize entry/exit timing within bars
   - Vary slippage assumptions
   - Output confidence intervals for all metrics
   - Worst-case drawdown distribution

9. **Volume profile** (new `volume-profile` crate)
   - Build from OHLCV bars (distribute volume across high-low range)
   - Point of Control (POC) identification
   - Value Area (70% volume concentration)
   - Volume-weighted average price (VWAP)
   - Volume profile by session (RTH vs ETH)
   - Naked POC detection (untested levels)
   - Volume gap identification

10. **Market regime detection** (new `regime-filter` crate)
    - Volatility regime: compression, normal, expansion
    - Trend regime: trending, mean-reverting, choppy
    - ADX-based trend strength (threshold = 20)
    - ATR percentile ranking (40-85% = tradeable)
    - Session-based regime (open auction, lunch chop, afternoon trend, close)
    - Regime transition detection (state changes)

11. **Signal quality scoring**
    - Confidence score per signal (0.0-1.0)
    - Historical accuracy by confidence bucket
    - Signal-to-noise ratio
    - False signal rate by regime
    - Time-decay scoring (recent signals weighted higher)

12. **Risk analytics**
    - Sharpe ratio (annualized)
    - Sortino ratio (downside deviation only)
    - Calmar ratio (return / max drawdown)
    - Profit factor (gross profit / gross loss)
    - Expectancy per trade
    - Ulcer index
    - Maximum favorable/adverse excursion (MFE/MAE)
    - Consecutive win/loss streaks
    - Daily P&L distribution
    - Hourly P&L heatmap

### Output

13. **JSON report** (already exists — enhance)
    - All metrics above
    - Trade-by-trade breakdown with entry/exit timestamps
    - Equity curve array (timestamp + equity per bar)
    - Drawdown curve array
    - Rolling Sharpe (30-day window)
    - Regime timeline

14. **CSV export**
    - Trades CSV (entry_time, exit_time, symbol, side, qty, entry_px, exit_px, pnl, mfe, mae)
    - Equity curve CSV
    - Signal log CSV

---

## TIER 2: PREMIUM BACKTEST — Paid Data

**Goal**: Institutional-grade backtesting with paid data sources. Activated by API keys in config.

### Data Sources

15. **Databento** historical API
    - MBO (Market By Order) — full order book reconstruction
    - MBP-10 (Market By Price, 10 levels) — aggregated depth
    - Trades (Time & Sales) — every tick
    - OHLCV bars at any resolution
    - Statistics (imbalance, volatility surfaces)
    - Years of history available
    - Cost: $50-200/mo for historical only

16. **Polygon.io** futures plan
    - 1-second and 1-minute bars
    - Trades and quotes
    - 2+ years history
    - Cost: $199/mo

17. **FirstRate Data** (one-time purchase)
    - Tick-level ES data
    - Download once, use forever
    - Cost: $40-60 one-time
    - Parse their binary/CSV format

### Premium Backtesting Features

18. **Order book simulation**
    - Reconstruct limit order book from MBO data
    - Simulate limit order fills (queue position estimation)
    - Market impact model (Almgren-Chriss or similar)
    - Iceberg order detection
    - Spoofing/layering pattern detection
    - Order book imbalance signals
    - Depth-weighted bid/ask
    - Order flow toxicity (VPIN)

19. **Tick-level backtesting**
    - Process every tick, not just bars
    - Sub-second signal generation
    - Realistic fill simulation with queue position
    - Latency modeling (exchange + network + processing)
    - Burst detection (high-frequency activity clusters)

20. **Multi-asset portfolio backtesting**
    - ES + NQ + YM + CL + GC simultaneously
    - Dynamic position sizing across assets
    - Correlation-based risk allocation
    - Kelly criterion position sizing
    - Risk parity weighting

21. **Stress testing**
    - Historical scenario replay (2008, 2020 COVID, 2022 rate hikes)
    - Volatility shock simulation (VIX spike to 40, 60, 80)
    - Liquidity crisis simulation (spread widening)
    - Flash crash simulation
    - Circuit breaker simulation

22. **Execution algorithms**
    - TWAP (Time-Weighted Average Price)
    - VWAP (Volume-Weighted Average Price)
    - Implementation shortfall
    - Iceberg orders
    - Pegged orders
    - Compare algo performance vs market orders

23. **Advanced analytics**
    - Omega ratio
    - Kappa ratio (higher moments)
    - Value at Risk (VaR) — historical, parametric, Monte Carlo
    - Conditional VaR (CVaR / Expected Shortfall)
    - Maximum drawdown duration
    - Time under water
    - Return distribution statistics (skewness, kurtosis, Jarque-Bera)
    - Autocorrelation of returns
    - Variance ratio test (trend vs random walk)
    - Hurst exponent

---

## TIER 3: LIVE EXECUTION EQUIVALENCE — Free Data

**Goal**: Simulate live trading as realistically as possible using only free data. The system should behave identically to live mode but use delayed/free data.

### Live Simulation Mode

24. **Paper trading engine** (new `paper-trading` crate)
    - Simulated brokerage account with cash, positions, orders
    - Realistic order state machine (pending → partial → filled → cancelled)
    - Commission modeling (per contract fees)
    - Margin requirements
    - Day trading margin vs overnight margin
    - Pattern day trader rules
    - Buying power calculation

25. **Delayed data replay**
    - Replay historical days as if they were live
    - Configurable delay (real-time, 2x, 5x, 10x speed)
    - Bar-by-bar streaming with realistic timing
    - Session-aware (only stream during market hours)
    - Weekend/holiday gap simulation

26. **Live signal generation**
    - Same code path as production (no if-live-else-backtest branching)
    - Signal expiry and auto-cancellation
    - Signal deduplication
    - Confidence gating (min_confidence threshold)
    - Cooldown enforcement
    - Max signals per session

27. **Position tracking**
    - Real-time P&L (mark-to-market)
    - Open position monitoring
    - Stop-loss monitoring (trigger on bar close)
    - Take-profit monitoring
    - Trailing stop updates
    - Position sizing validation

28. **Risk management** (live mode)
    - Pre-trade risk checks (max position, max order value, max loss)
    - Real-time drawdown monitoring
    - Daily loss limit enforcement
    - Trailing drawdown limit
    - Kill switch activation and manual reset
    - Risk dashboard (current exposure, available buying power)

29. **Notification system**
    - Console output (colored, structured)
    - Discord webhook (already exists — enhance)
    - Telegram bot (new)
    - Email alerts for critical events (kill switch, large drawdown)
    - Sound alerts (optional)

---

## TIER 4: LIVE EXECUTION — Full Featured

**Goal**: Production-ready live trading with paid data and broker connections. Nothing held back.

### Live Data Feeds

30. **Databento live** (primary)
    - Real-time MBO/MBP-10 streaming
    - Sub-millisecond latency
    - Redundant feed connections
    - Automatic reconnection with gap detection
    - Heartbeat monitoring
    - Feed health metrics

31. **Interactive Brokers** (broker + data)
    - TWS API or IB Gateway connection
    - Real-time bars (5 seconds)
    - Market data subscriptions (Level 1, Level 2)
    - Account data (positions, orders, P&L)
    - Order placement and management
    - Execution reports

32. **Rithmic** (professional)
    - R | API connection
    - DMA to CME
    - Ultra-low latency market data
    - Order routing
    - Drop-copy session for execution reports

### Live Execution Features

33. **Order management system** (new `oms` crate)
    - Order creation, modification, cancellation
    - Parent/child order relationships (bracket orders)
    - OCO (One-Cancels-Other) orders
    - Order state machine with timeouts
    - Idempotency keys (prevent duplicate orders)
    - Order audit trail (every state change logged)
    - Rate limiting per broker API limits

34. **Position management**
    - Multi-account support
    - Position reconciliation (system vs broker)
    - Average entry price calculation
    - Realized P&L tracking
    - Wash sale detection
    - Tax lot assignment (FIFO, LIFO)

35. **Execution quality analysis**
    - Slippage measurement (expected vs actual fill)
    - Fill latency measurement
    - Queue position estimation
    - Venue analysis (which exchange filled)
    - Execution cost summary
    - Implementation shortfall

36. **Risk firewall** (independent of strategy)
    - Hard limits that CANNOT be overridden by strategy
    - Max position size (absolute)
    - Max order value
    - Max daily loss (hard stop)
    - Max drawdown from peak
    - Kill switch (manual + automatic)
    - Circuit breaker on connection loss
    - Fat-finger check (order size vs typical)
    - Price sanity check (order price vs last trade)

37. **System health monitoring**
    - Feed latency (data age at consumption)
    - Processing latency (bar → signal time)
    - Order latency (signal → order sent time)
    - Memory usage
    - CPU usage
    - Disk usage (log rotation)
    - Error rate
    - Restart count

38. **Persistence**
    - SQLite database for all state
    - Schema: accounts, positions, orders, fills, signals, metrics
    - Automatic backup
    - Point-in-time recovery
    - Query API for analytics

39. **Compliance & audit**
    - Every decision logged with rationale
    - Order audit trail (full lifecycle)
    - Signal audit trail (generation → approval → execution → fill)
    - Daily summary reports
    - Export for tax/regulatory purposes

---

## TIER 5: DASHBOARD UI

**Goal**: A single-page web dashboard with a 2001 Bloomberg-terminal aesthetic but modern UX practices. Dark background, monospace fonts, amber/green/red color palette, dense information display, no whitespace waste.

### Technology

- **Frontend**: Vanilla HTML + CSS + JavaScript (no frameworks — minimal, fast, reliable)
- **Backend**: Serve static files from Rust (embed in binary with `rust-embed`)
- **Data**: WebSocket connection to existing signal server for real-time updates
- **Charts**: Canvas-based (no library — draw directly for performance and aesthetic control)

### Visual Design

40. **Color palette**
    - Background: `#0a0a0a` (near-black)
    - Surface: `#1a1a1a` (dark panels)
    - Border: `#333333` (subtle separation)
    - Text primary: `#cccccc` (light gray)
    - Text secondary: `#888888` (dim)
    - Accent green: `#00ff00` (profit, buy, active)
    - Accent red: `#ff3333` (loss, sell, danger)
    - Accent amber: `#ffaa00` (warning, neutral)
    - Accent blue: `#4488ff` (info, links)
    - Chart grid: `#1a1a1a` (barely visible)

41. **Typography**
    - Primary: `"Courier New", monospace` (terminal feel)
    - Sizes: 11px body, 13px headers, 9px labels
    - Line height: 1.2 (dense)
    - Letter spacing: 0 (tight)

42. **Layout** (CSS Grid, no scrolling unless content overflows)
    ```
    ┌──────────────────────────────────────────────────────────────┐
    │  [TP] DREAMLUCID │ ES 7520.50 ▲12.25 │ 14:32:17 ET │ ● LIVE │  ← header bar
    ├──────────┬──────────┬──────────┬──────────┬──────────────────┤
    │ POSITION │  P&L     │  RISK    │  SIGNALS │  PRICE CHART     │
    │          │          │          │          │                  │
    │ LONG 1   │ +$612.50 │ DD $157  │ BUY ▲    │  ▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄  │
    │ @ 7508   │ UNRL $0  │ PEAK 50K │ 14:30    │  ██████████████  │
    │ STOP 7495│ DAY -$103│ LIM OK   │ SELL ▼   │  ▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀  │
    │ TP 7530  │ WIN 2/7  │ FLAT OK  │ 14:15    │                  │
    │          │          │          │          │                  │
    ├──────────┴──────────┴──────────┴──────────┴──────────────────┤
    │  VOL PROFILE  │  REGIME    │  METRICS   │  ORDER BOOK       │
    │               │            │            │                   │
    │  ▓▓▓▓▓▓▓▓▓▓▓ │  TRENDING  │  SHRP 1.2  │  BID     ASK      │
    │  ▓▓▓▓▓▓▓▓▓▓▓ │  ADX 28.4  │  SORT 1.8  │  7520.50 7521.00  │
    │  ▓▓▓▓▓▓▓▓▓▓▓ │  VOL 65%   │  CALM 0.9  │  100     50       │
    │  ░░░░░░░░░░░░ │  SESS NY   │  PF   1.5  │  7520.25 7521.25  │
    │  POC 7518.50  │            │  EXP $12   │  200     75       │
    └───────────────┴────────────┴────────────┴───────────────────┘
    ```

### Dashboard Panels

43. **Header bar** (always visible, 32px height)
    - Platform name: `[TP] DREAMLUCID`
    - Current symbol and price with change indicator
    - Current time (ET)
    - Connection status indicator (● green = live, ● amber = delayed, ● red = disconnected)
    - Mode badge: LIVE | PAPER | BACKTEST | REPLAY

44. **Position panel** (top left)
    - Current position: symbol, side, quantity, entry price
    - Stop-loss level (with distance in points)
    - Take-profit level(s)
    - Unrealized P&L (color-coded: green positive, red negative)
    - Position duration (time since entry)
    - Flatten button (with confirmation dialog)

45. **P&L panel** (top center-left)
    - Realized P&L today
    - Unrealized P&L
    - Total P&L
    - Daily P&L (reset at session start)
    - Win/Loss count
    - Win rate percentage
    - Best/worst trade today
    - Mini equity curve (sparkline, last 50 bars)

46. **Risk panel** (top center-right)
    - Current drawdown from peak ($ and %)
    - Peak equity
    - Daily loss limit (progress bar: ████████░░ 80%)
    - Trailing drawdown limit (progress bar)
    - Kill switch status (ARMED green / FIRED red)
    - Margin used / available
    - Position size vs max allowed

47. **Signals panel** (top right)
    - Most recent signals (last 5, scrollable)
    - Each signal: direction arrow, timestamp, price, confidence bar
    - Color-coded: green = entry long, red = exit/entry short
    - Click to expand signal details (targets, rationale)
    - Signal count today

48. **Price chart** (center, largest panel)
    - Candlestick chart (drawn on Canvas)
    - Last 200 bars visible
    - MA lines overlay (fast = amber, slow = blue)
    - Entry markers (green triangle up)
    - Exit markers (red triangle down)
    - Stop-loss line (red dashed horizontal)
    - Take-profit line (green dashed horizontal)
    - Volume bars below price (proportional height, opacity-based)
    - Grid lines at round numbers
    - Hover tooltip: OHLCV values
    - Scrollable/zoomable (click-drag to pan, scroll to zoom)

49. **Volume profile** (bottom left)
    - Horizontal histogram (volume at price)
    - POC line highlighted
    - Value area shaded
    - Current price marker
    - Session-segmented (RTH vs ETH colors)

50. **Regime panel** (bottom center-left)
    - Current regime name (large text)
    - ADX value with trend strength bar
    - Volatility percentile with gauge
    - Session indicator (NY OPEN / LUNCH / PM / CLOSE)
    - Regime history sparkline (last 20 classifications as colored dots)

51. **Metrics panel** (bottom center-right)
    - Rolling Sharpe ratio (30-day)
    - Sortino ratio
    - Calmar ratio
    - Profit factor
    - Expectancy per trade
    - Number labels with 2 decimal places

52. **Order book panel** (bottom right)
    - Top 5 bid levels (green text, right-aligned sizes)
    - Spread indicator (middle, size)
    - Top 5 ask levels (red text, left-aligned sizes)
    - Depth visualization (horizontal bars proportional to size)
    - Imbalance ratio (bid volume / total volume)
    - Only shown when live/Databento data available

### Interactivity

53. **Mode switching** (top bar dropdown or sidebar)
    - LIVE: Connect to broker + live data
    - PAPER: Simulated trading with delayed data
    - BACKTEST: Run historical backtest (config panel slides in)
    - REPLAY: Replay historical day as live simulation

54. **Backtest config panel** (slides in from right when BACKTEST mode)
    - Date range picker (start/end)
    - Symbol selector (ES, NQ, YM, CL, GC)
    - Strategy selector (MA Cross, Mean Revert, Breakout, Ensemble)
    - Parameter inputs (fast MA, slow MA, ATR period, confidence threshold)
    - Run button → progress bar → results overlay
    - Results: P&L, Sharpe, win rate, trade count, equity curve chart

55. **Keyboard shortcuts**
    - `F1`: Toggle help overlay
    - `F2`: Switch to LIVE mode
    - `F3`: Switch to PAPER mode
    - `F4`: Switch to BACKTEST mode
    - `F5`: Switch to REPLAY mode
    - `Esc`: Close any overlay/panel
    - `Space`: Pause/resume data feed (replay mode)
    - `← →`: Speed control (replay mode)

### Data Flow

56. **WebSocket protocol** (enhance existing signal server)
    - Message types: `signal`, `position`, `risk_update`, `bar`, `order_book`, `regime`, `metrics`, `status`
    - JSON format
    - Binary mode for high-frequency (order book updates)
    - Reconnection with exponential backoff
    - Missed message detection (sequence numbers)

57. **State management** (client-side)
    - Single state object (no Redux, no frameworks)
    - Immutable updates (spread operator)
    - Render loop: state change → diff → update only changed DOM nodes
    - 60fps target for order book updates (requestAnimationFrame)
    - Throttle chart redraws to 10fps

---

## IMPLEMENTATION RULES

1. **Everything must compile** with `cargo build --release`. Zero warnings, zero errors.
2. **No stubs, no TODOs, no `unimplemented!()`**. Every function has a real implementation.
3. **All new crates** must be added to workspace `Cargo.toml` and have their own `Cargo.toml`.
4. **All new CLI commands** must be added to the `Cmd` enum with proper clap attributes.
5. **Config via JSON file** (`config.json` at project root). Include `config.example.json` with all fields documented.
6. **API keys** read from environment variables or config file, never hardcoded.
7. **Error handling**: Use `anyhow::Result` for CLI, proper error types for libraries. Never `unwrap()` in production code paths — use `?` or proper match.
8. **Logging**: Use `tracing` crate throughout. Info level for normal operation, debug for details, error for failures.
9. **Testing**: At minimum, one integration test per tier that proves the full pipeline works end-to-end.
10. **Documentation**: Every public function has a doc comment. Every crate has a module-level doc comment explaining its purpose.

---

## FILE STRUCTURE (what to create/modify)

```
dreaminglucid/
├── config.example.json              ← NEW: all config options documented
├── config.json                      ← NEW: user's actual config (gitignored)
├── Cargo.toml                       ← MODIFY: add new workspace members
├── crates/
│   ├── cli/src/main.rs              ← MODIFY: add all new commands
│   ├── market-data/src/lib.rs       ← MODIFY: add Yahoo/Alpaca/TwelveData sources
│   ├── backtester/src/lib.rs        ← MODIFY: add multi-symbol, param sweep
│   ├── strategy-api/src/lib.rs      ← MODIFY: add EnhancedMaCross, ensemble
│   ├── feature-engine/src/          ← MODIFY: add ADX, Hurst, regime features
│   ├── signal-gen/src/              ← MODIFY: add confidence scoring
│   ├── signal-server/src/           ← MODIFY: add WebSocket protocol v2
│   ├── runtime/src/lib.rs           ← MODIFY: add all four tiers
│   ├── walk-forward/src/            ← MODIFY: add CPCV, stability score
│   ├── stats/src/                   ← MODIFY: add all advanced metrics
│   ├── volume-profile/              ← NEW: volume profile crate
│   ├── regime-filter/               ← NEW: regime detection crate
│   ├── paper-trading/               ← NEW: paper trading engine
│   ├── oms/                         ← NEW: order management system
│   ├── risk-firewall/               ← NEW: independent risk checks
│   ├── data-sources/                ← NEW: unified data source abstraction
│   │   ├── yahoo.rs
│   │   ├── alpaca.rs
│   │   ├── twelvedata.rs
│   │   ├── databento.rs
│   │   ├── polygon.rs
│   │   └── firstrate.rs
│   ├── broker-adapters/             ← NEW: broker connections
│   │   ├── ibkr.rs
│   │   └── rithmic.rs
│   └── dashboard/                   ← NEW: embedded web dashboard
│       ├── Cargo.toml
│       ├── src/lib.rs               ← serves static files + WebSocket proxy
│       └── static/
│           ├── index.html           ← single-page dashboard
│           ├── app.js               ← all client-side logic
│           └── style.css            ← all styling
```

---

## VERIFICATION CHECKLIST

After implementation, verify:

- [ ] `cargo build --release` succeeds with zero warnings
- [ ] `cargo test --workspace` all pass
- [ ] `cargo run -- run-csv-backtest --csv data/es_futures_20250509.csv` works and shows correct dates (not 1970)
- [ ] `cargo run -- free-backtest --symbol ES --days 30` runs and outputs JSON report
- [ ] `cargo run -- premium-backtest --symbol ES --start 2024-01-01 --end 2026-05-15` runs with Databento key
- [ ] `cargo run -- paper-trade --config config.json` starts paper trading mode
- [ ] `cargo run -- live --config config.json` starts live mode (requires broker connection)
- [ ] `cargo run -- serve-dashboard` starts dashboard at http://localhost:9090
- [ ] Dashboard loads, shows all panels, connects via WebSocket
- [ ] Dashboard mode switching works (LIVE/PAPER/BACKTEST/REPLAY)
- [ ] Dashboard keyboard shortcuts work
- [ ] Volume profile panel populates with data
- [ ] Regime panel shows correct classification
- [ ] Price chart renders candlesticks with indicators
- [ ] Order book panel shows depth (when live data available)
- [ ] Backtest config panel slides in, accepts parameters, runs backtest, shows results
