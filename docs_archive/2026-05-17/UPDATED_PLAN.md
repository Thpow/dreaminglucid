# Updated Implementation Plan (Current State: May 17, 2026)

## Current Status: Tier 1 ~60% Complete

### ✅ Completed Infrastructure
- Multi-symbol backtester (BacktestConfig accepts Vec<<InstrumentMeta>)
- CSV ingestion with auto-detection, gzip support, timestamp normalization, OHLCV validation
- Alpaca data source (free tier API) - fully implemented
- Twelve Data source (free tier API) - fully implemented
- Parameter sweep with rayon parallelism + heatmap output (param-sweep crate)
- Walk-forward with parameter stability scoring (enhanced walk-forward crate)
- Monte Carlo simulation for equity curve robustness (monte-carlo crate)
- Trade log + equity curve capture in BacktestReport
- **Volume profile crate** - fully implemented (POC, Value Area, VWAP, volume gaps, naked POCs, session segmentation)
- **Regime filter crate** - fully implemented (volatility/trend/session regimes, composite classifier, transition detection)

### ❌ Remaining Tier 1 Work
1. Signal quality scoring (new crate needed)
2. Enhanced JSON report (rolling Sharpe, regime timeline)
3. CSV exports (trades, equity curve, signal log)
4. CLI integration (free-backtest command)
5. Yahoo Finance direct integration (currently only CSV/Alpaca/TwelveData)

---

## Phase 1: Complete Tier 1 (FREE BACKTEST) - ~12 hours

### 1.1 Signal Quality Scoring (4 hours)
**New crate:** `crates/signal-quality/`

Implement:
- Confidence score per signal (0.0-1.0) based on multiple factors
- Historical accuracy tracking by confidence bucket
- Signal-to-noise ratio calculation
- False signal rate by regime
- Time-decay scoring (recent signals weighted higher)

Integration:
- Add to strategy-api as optional trait method
- Track in BacktestReport (signal quality metrics)
- Export to JSON

### 1.2 Enhanced JSON Report (3 hours)
**Modify:** `crates/backtester/src/lib.rs`

Add to BacktestReport:
- Rolling Sharpe ratio (30-day window)
- Rolling Sortino ratio
- Regime timeline array (timestamp + regime per bar)
- Signal quality metrics
- Volume profile snapshots (POC, VA, VWAP per session)

### 1.3 CSV Export Functions (2 hours)
**New module:** `crates/backtester/src/export.rs`

Implement:
- `export_trades_csv()` - trade-by-trade with entry/exit, P&L, MFE/MAE
- `export_equity_curve_csv()` - timestamp + equity per bar
- `export_signal_log_csv()` - signal generation log with confidence
- Add CLI flags to trigger exports

### 1.4 CLI Integration (2 hours)
**Modify:** `crates/cli/src/main.rs`

Add command:
```rust
#[command(name = "free-backtest")]
struct FreeBacktestCmd {
    #[arg(long)]
    symbol: String,  // ES, NQ, YM, CL, GC
    
    #[arg(long)]
    source: DataSource,  // Yahoo, Alpaca, TwelveData, CSV
    
    #[arg(long)]
    days: usize,  // number of days to backtest
    
    #[arg(long)]
    fast: usize,
    #[arg(long)]
    slow: usize,
    #[arg(long)]
    qty: i64,
    #[arg(long)]
    cash: f64,
    
    #[arg(long)]
    export_trades: bool,
    #[arg(long)]
    export_equity: bool,
    #[arg(long)]
    export_signals: bool,
}
```

Wire all features:
- Data source selection
- Regime filtering (optional)
- Volume profile integration (optional)
- Parameter sweep (optional)
- Monte Carlo (optional)
- Walk-forward (optional)
- CSV exports

### 1.5 Yahoo Finance Direct Integration (1 hour)
**Modify:** `crates/market-data/src/lib.rs`

Add:
- Direct HTTP fetch from Yahoo Finance API (no Python bridge)
- Auto-detect most recent trading day
- Cache in `data/` directory
- Handle delisted/expired contract errors

---

## Phase 2: Tier 2 (PREMIUM BACKTEST) - ~20 hours

### 2.1 Databento Historical Integration (6 hours)
**New crate:** `crates/databento/`

Implement:
- MBO (Market By Order) parsing
- MBP-10 (Market By Price) parsing
- Trades (Time & Sales) parsing
- OHLCV bar reconstruction
- Historical API client with authentication

### 2.2 Order Book Simulation (4 hours)
**New crate:** `crates/order-book/`

Implement:
- Limit order book reconstruction from MBO
- Queue position estimation
- Market impact model (Almgren-Chriss)
- Order book imbalance signals
- Depth-weighted bid/ask

### 2.3 Tick-Level Backtesting (4 hours)
**Modify:** `crates/backtester/`

Add:
- Tick-by-tick processing mode
- Sub-second signal generation
- Queue position-based fill simulation
- Latency modeling

### 2.4 Multi-Asset Portfolio (3 hours)
**Modify:** `crates/backtester/`

Add:
- Portfolio-level P&L tracking
- Correlation matrix between symbols
- Dynamic position sizing across assets
- Kelly criterion position sizing
- Risk parity weighting

### 2.5 Stress Testing (3 hours)
**New crate:** `crates/stress-test/`

Implement:
- Historical scenario replay (2008, 2020, 2022)
- Volatility shock simulation
- Liquidity crisis simulation
- Flash crash simulation

---

## Phase 3: Tier 3 (LIVE EXECUTION EQUIVALENCE) - ~16 hours

### 3.1 Paper Trading Engine (5 hours)
**New crate:** `crates/paper-trading/`

Implement:
- Simulated brokerage account
- Order state machine
- Commission modeling
- Margin requirements
- Day trading margin vs overnight margin
- Pattern day trader rules

### 3.2 Delayed Data Replay (4 hours)
**Modify:** `crates/replay-engine/`

Add:
- Configurable replay speed (real-time, 2x, 5x, 10x)
- Session-aware streaming
- Weekend/holiday gap simulation
- Bar-by-bar realistic timing

### 3.3 Live Signal Generation (3 hours)
**Modify:** `crates/signal-gen/`

Add:
- Signal expiry and auto-cancellation
- Signal deduplication
- Confidence gating
- Cooldown enforcement
- Max signals per session

### 3.4 Risk Management (Live Mode) (4 hours)
**Modify:** `crates/risk-engine/`

Add:
- Pre-trade risk checks
- Real-time drawdown monitoring
- Daily loss limit enforcement
- Trailing drawdown limit
- Kill switch activation
- Risk dashboard data

---

## Phase 4: Tier 4 (LIVE EXECUTION) - ~24 hours

### 4.1 Databento Live Feed (6 hours)
**Modify:** `crates/databento/`

Add:
- Real-time MBO/MBP-10 streaming
- Sub-millisecond latency
- Redundant feed connections
- Automatic reconnection
- Heartbeat monitoring

### 4.2 Interactive Brokers Adapter (6 hours)
**New crate:** `crates/ibkr/`

Implement:
- TWS API or IB Gateway connection
- Real-time bars (5 seconds)
- Market data subscriptions
- Account data streaming
- Order placement and management
- Execution reports

### 4.3 Order Management System (6 hours)
**New crate:** `crates/oms/`

Implement:
- Order creation, modification, cancellation
- Parent/child order relationships (bracket orders)
- OCO (One-Cancels-Other) orders
- Order state machine with timeouts
- Idempotency keys
- Order audit trail
- Rate limiting

### 4.4 Position Management (3 hours)
**Modify:** `crates/oms/`

Add:
- Multi-account support
- Position reconciliation
- Average entry price calculation
- Realized P&L tracking
- Wash sale detection
- Tax lot assignment

### 4.5 Risk Firewall (3 hours)
**New crate:** `crates/risk-firewall/`

Implement:
- Hard limits (cannot be overridden)
- Max position size
- Max order value
- Max daily loss
- Max drawdown from peak
- Kill switch
- Circuit breaker
- Fat-finger check
- Price sanity check

---

## Phase 5: Tier 5 (DASHBOARD UI) - ~20 hours

### 5.1 Dashboard Backend (4 hours)
**New crate:** `crates/dashboard/`

Implement:
- Static file serving (embed with rust-embed)
- WebSocket proxy to signal server
- HTTP API for historical data
- Config.example.json generation

### 5.2 Frontend - HTML Structure (3 hours)
**Create:** `crates/dashboard/static/index.html`

Implement:
- Single-page layout (CSS Grid)
- Bloomberg-terminal aesthetic
- Dark theme, monospace fonts
- All panel containers

### 5.3 Frontend - CSS Styling (4 hours)
**Create:** `crates/dashboard/static/style.css`

Implement:
- Color palette (dark background, amber/green/red accents)
- Typography (Courier New, dense)
- Panel styling
- Responsive layout

### 5.4 Frontend - JavaScript (6 hours)
**Create:** `crates/dashboard/static/app.js`

Implement:
- WebSocket connection and reconnection
- State management (immutable updates)
- Render loop (diff-based DOM updates)
- Canvas-based price chart drawing
- Volume profile rendering
- Order book visualization
- Mode switching logic
- Keyboard shortcuts

### 5.5 Integration Testing (3 hours)
**Test:** End-to-end dashboard functionality

Verify:
- Dashboard loads and connects
- All panels populate
- Mode switching works
- Keyboard shortcuts work
- Charts render correctly
- WebSocket reconnection works

---

## Phase 6: System Hardening - ~8 hours

### 6.1 Persistence (4 hours)
**Modify:** Add SQLite database

Implement:
- Schema: accounts, positions, orders, fills, signals, metrics
- Automatic backup
- Point-in-time recovery
- Query API for analytics

### 6.2 Compliance & Audit (4 hours)
**Modify:** Add logging throughout

Implement:
- Every decision logged with rationale
- Order audit trail
- Signal audit trail
- Daily summary reports
- Export for tax/regulatory

---

## Total Estimated Time: ~100 hours

**Breakdown by Tier:**
- Tier 1 (FREE BACKTEST): 12 hours
- Tier 2 (PREMIUM BACKTEST): 20 hours
- Tier 3 (LIVE EQUIVALENCE): 16 hours
- Tier 4 (LIVE EXECUTION): 24 hours
- Tier 5 (DASHBOARD UI): 20 hours
- Phase 6 (HARDENING): 8 hours

**Recommended Execution Order:**
1. Complete Tier 1 first (fully functional free backtest)
2. Test with real data (Yahoo/Alpaca/TwelveData)
3. If profitable, proceed to Tier 2 (premium data)
4. If still profitable, proceed to Tier 3 (paper trading)
5. If profitable in paper, proceed to Tier 4 (live execution)
6. Build dashboard (Tier 5) in parallel with Tier 3/4
7. Hardening (Phase 6) before live deployment

**Immediate Next Step:** Start Phase 1.1 (Signal Quality Scoring) to complete Tier 1.
