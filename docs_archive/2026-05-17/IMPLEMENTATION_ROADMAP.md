# Implementation Roadmap: Professional ES Trading System

## Critical Issues to Fix First

### 🔴 PRIORITY 1: Timestamp Bug (BLOCKING)

**Current Problem**:
```
Date range: 1970-01-01 0:00:01.7788032 +00:00:00
```

**Root Cause**: Timestamps are in seconds, not nanoseconds

**Fix**:

```python
# download_es_data.py - Line 82
# WRONG:
'ts_ns': (data.index.astype('int64')),

# CORRECT:
'ts_ns': (data.index.astype('int64') * 1_000_000_000),  # Convert seconds to nanoseconds
```

**Impact**: Without this fix, ALL time-based logic is broken:
- Session filtering
- Volatility calculations
- Risk windows
- Prop violations

**Action**: Fix immediately before any other work.

---

## Phase 1: Infrastructure Fixes (Week 1)

### 1.1 Fix Timestamp Conversion ⚡ CRITICAL

**File**: `download_es_data.py`

```python
def download_es_data(date_str: str, output_file: str):
    # ... existing code ...
    
    # FIX: Proper timestamp conversion
    df = pd.DataFrame({
        'ts_ns': (data.index.astype('int64') * 1_000_000_000),  # seconds → nanoseconds
        'duration_ns': [60_000_000_000] * len(data),
        'open': data['Open'].values.flatten() if hasattr(data['Open'].values, 'flatten') else data['Open'].values,
        'high': data['High'].values.flatten() if hasattr(data['High'].values, 'flatten') else data['High'].values,
        'low': data['Low'].values.flatten() if hasattr(data['Low'].values, 'flatten') else data['Low'].values,
        'close': data['Close'].values.flatten() if hasattr(data['Close'].values, 'flatten') else data['Close'].values,
        'volume': data['Volume'].fillna(0).astype(int).values.flatten() if hasattr(data['Volume'].fillna(0).astype(int).values, 'flatten') else data['Volume'].fillna(0).astype(int).values
    })
```

**Test**:
```powershell
python download_es_data.py
cargo run -p cli --release -- run-csv-backtest --csv data/es_futures_20250509.csv
# Verify dates are correct (2026, not 1970)
```

### 1.2 Add Volatility Regime Filter

**New Crate**: `crates/regime-filter/`

```rust
// crates/regime-filter/src/lib.rs
use core_types::Price;
use std::collections::VecDeque;

pub struct VolatilityRegime {
    atr_window: VecDeque<f64>,
    atr_period: usize,
    percentile_lookback: usize,
    historical_atr: VecDeque<f64>,
}

impl VolatilityRegime {
    pub fn new(atr_period: usize, percentile_lookback: usize) -> Self {
        Self {
            atr_window: VecDeque::with_capacity(atr_period),
            atr_period,
            percentile_lookback,
            historical_atr: VecDeque::with_capacity(percentile_lookback),
        }
    }
    
    pub fn update(&mut self, high: Price, low: Price, prev_close: Price) -> Option<f64> {
        let true_range = (high.value() - low.value())
            .max((high.value() - prev_close.value()).abs())
            .max((low.value() - prev_close.value()).abs());
        
        self.atr_window.push_back(true_range);
        if self.atr_window.len() > self.atr_period {
            self.atr_window.pop_front();
        }
        
        if self.atr_window.len() < self.atr_period {
            return None;
        }
        
        let atr: f64 = self.atr_window.iter().sum::<f64>() / self.atr_period as f64;
        
        self.historical_atr.push_back(atr);
        if self.historical_atr.len() > self.percentile_lookback {
            self.historical_atr.pop_front();
        }
        
        Some(atr)
    }
    
    pub fn atr_percentile(&self, current_atr: f64) -> Option<f64> {
        if self.historical_atr.len() < self.percentile_lookback {
            return None;
        }
        
        let mut sorted: Vec<f64> = self.historical_atr.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        
        let rank = sorted.iter().filter(|&&x| x < current_atr).count();
        Some(rank as f64 / sorted.len() as f64 * 100.0)
    }
    
    pub fn should_trade(&self, current_atr: f64) -> bool {
        if let Some(percentile) = self.atr_percentile(current_atr) {
            // Trade only in moderate volatility (40-85 percentile)
            percentile >= 40.0 && percentile <= 85.0
        } else {
            false
        }
    }
}
```

### 1.3 Add ADX (Trend Strength) Filter

```rust
// crates/feature-engine/src/adx.rs
pub struct ADX {
    period: usize,
    plus_dm: VecDeque<f64>,
    minus_dm: VecDeque<f64>,
    tr: VecDeque<f64>,
    adx_values: VecDeque<f64>,
}

impl ADX {
    pub fn new(period: usize) -> Self {
        Self {
            period,
            plus_dm: VecDeque::with_capacity(period),
            minus_dm: VecDeque::with_capacity(period),
            tr: VecDeque::with_capacity(period),
            adx_values: VecDeque::with_capacity(period),
        }
    }
    
    pub fn update(&mut self, high: f64, low: f64, prev_high: f64, prev_low: f64, prev_close: f64) -> Option<f64> {
        // Calculate directional movement
        let up_move = high - prev_high;
        let down_move = prev_low - low;
        
        let plus_dm = if up_move > down_move && up_move > 0.0 { up_move } else { 0.0 };
        let minus_dm = if down_move > up_move && down_move > 0.0 { down_move } else { 0.0 };
        
        // Calculate true range
        let tr = (high - low)
            .max((high - prev_close).abs())
            .max((low - prev_close).abs());
        
        self.plus_dm.push_back(plus_dm);
        self.minus_dm.push_back(minus_dm);
        self.tr.push_back(tr);
        
        if self.plus_dm.len() > self.period {
            self.plus_dm.pop_front();
            self.minus_dm.pop_front();
            self.tr.pop_front();
        }
        
        if self.plus_dm.len() < self.period {
            return None;
        }
        
        // Calculate smoothed values
        let plus_di = self.plus_dm.iter().sum::<f64>() / self.tr.iter().sum::<f64>() * 100.0;
        let minus_di = self.minus_dm.iter().sum::<f64>() / self.tr.iter().sum::<f64>() * 100.0;
        
        // Calculate DX
        let dx = ((plus_di - minus_di).abs() / (plus_di + minus_di)) * 100.0;
        
        self.adx_values.push_back(dx);
        if self.adx_values.len() > self.period {
            self.adx_values.pop_front();
        }
        
        if self.adx_values.len() < self.period {
            return None;
        }
        
        // ADX is smoothed DX
        Some(self.adx_values.iter().sum::<f64>() / self.period as f64)
    }
    
    pub fn is_trending(&self, adx_value: f64) -> bool {
        adx_value > 20.0  // Standard threshold
    }
}
```

### 1.4 Add Session Filter

```rust
// crates/session-filter/src/lib.rs
use core_types::Ts;
use chrono::{DateTime, Utc, Timelike};

pub struct SessionFilter {
    allowed_windows: Vec<(u32, u32, u32, u32)>, // (start_hour, start_min, end_hour, end_min)
}

impl SessionFilter {
    pub fn es_optimal() -> Self {
        Self {
            allowed_windows: vec![
                (13, 30, 15, 0),  // 09:30-11:00 ET (in UTC: 13:30-15:00)
                (17, 30, 19, 30), // 13:30-15:30 ET (in UTC: 17:30-19:30)
            ],
        }
    }
    
    pub fn should_trade(&self, ts: Ts) -> bool {
        let dt: DateTime<Utc> = DateTime::from_timestamp(ts.nanos() / 1_000_000_000, 0)
            .unwrap_or_else(|| Utc::now());
        
        let hour = dt.hour();
        let minute = dt.minute();
        
        for (start_h, start_m, end_h, end_m) in &self.allowed_windows {
            let current_mins = hour * 60 + minute;
            let start_mins = start_h * 60 + start_m;
            let end_mins = end_h * 60 + end_m;
            
            if current_mins >= start_mins && current_mins < end_mins {
                return true;
            }
        }
        
        false
    }
}
```

---

## Phase 2: Volume Profile Implementation (Week 2)

### 2.1 Volume Profile Data Structure

```rust
// crates/volume-profile/src/lib.rs
use core_types::Price;
use std::collections::HashMap;

pub struct VolumeProfile {
    tick_size: f64,
    profile: HashMap<i64, u64>, // price_level -> volume
    total_volume: u64,
}

impl VolumeProfile {
    pub fn new(tick_size: f64) -> Self {
        Self {
            tick_size,
            profile: HashMap::new(),
            total_volume: 0,
        }
    }
    
    pub fn add_bar(&mut self, open: Price, high: Price, low: Price, close: Price, volume: u64) {
        // Distribute volume across price range
        let price_range = high.value() - low.value();
        if price_range == 0.0 {
            self.add_volume(close, volume);
            return;
        }
        
        let num_levels = ((price_range / self.tick_size) as usize).max(1);
        let volume_per_level = volume / num_levels as u64;
        
        for i in 0..num_levels {
            let price = low.value() + (i as f64 * self.tick_size);
            self.add_volume(Price::new(price), volume_per_level);
        }
    }
    
    fn add_volume(&mut self, price: Price, volume: u64) {
        let level = self.price_to_level(price);
        *self.profile.entry(level).or_insert(0) += volume;
        self.total_volume += volume;
    }
    
    fn price_to_level(&self, price: Price) -> i64 {
        (price.value() / self.tick_size).round() as i64
    }
    
    fn level_to_price(&self, level: i64) -> f64 {
        level as f64 * self.tick_size
    }
    
    pub fn point_of_control(&self) -> Option<f64> {
        self.profile
            .iter()
            .max_by_key(|(_, &vol)| vol)
            .map(|(&level, _)| self.level_to_price(level))
    }
    
    pub fn value_area(&self, percentage: f64) -> Option<(f64, f64)> {
        if self.total_volume == 0 {
            return None;
        }
        
        let target_volume = (self.total_volume as f64 * percentage) as u64;
        
        // Sort by volume
        let mut sorted: Vec<_> = self.profile.iter().collect();
        sorted.sort_by_key(|(_, &vol)| std::cmp::Reverse(vol));
        
        let mut accumulated = 0u64;
        let mut min_level = i64::MAX;
        let mut max_level = i64::MIN;
        
        for (&level, &vol) in sorted {
            accumulated += vol;
            min_level = min_level.min(level);
            max_level = max_level.max(level);
            
            if accumulated >= target_volume {
                break;
            }
        }
        
        Some((self.level_to_price(min_level), self.level_to_price(max_level)))
    }
    
    pub fn volume_at_price(&self, price: Price) -> u64 {
        let level = self.price_to_level(price);
        *self.profile.get(&level).unwrap_or(&0)
    }
}
```

### 2.2 Integrate Volume Profile into Strategy

```rust
// crates/strategy-api/src/lib.rs - Enhanced MaCross
pub struct EnhancedMaCross {
    // Existing fields...
    volume_profile: VolumeProfile,
    vol_regime: VolatilityRegime,
    adx: ADX,
    session_filter: SessionFilter,
    cooldown_bars: usize,
    bars_since_trade: usize,
}

impl Strategy for EnhancedMaCross {
    fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar, out: &mut Vec<OrderIntent>) {
        // 1. Session filter
        if !self.session_filter.should_trade(bar.ts) {
            return;
        }
        
        // 2. Update volume profile
        self.volume_profile.add_bar(bar.open, bar.high, bar.low, bar.close, bar.volume);
        
        // 3. Update volatility regime
        let atr = self.vol_regime.update(bar.high, bar.low, prev_close);
        if let Some(atr_val) = atr {
            if !self.vol_regime.should_trade(atr_val) {
                return; // Wrong volatility regime
            }
        }
        
        // 4. Update ADX
        let adx = self.adx.update(bar.high.value(), bar.low.value(), ...);
        if let Some(adx_val) = adx {
            if !self.adx.is_trending(adx_val) {
                return; // Not trending enough
            }
        }
        
        // 5. Cooldown check
        if self.bars_since_trade < self.cooldown_bars {
            self.bars_since_trade += 1;
            return;
        }
        
        // 6. Volume profile context
        let poc = self.volume_profile.point_of_control();
        let current_price = bar.close.value();
        
        // Only trade if price is near POC (liquidity)
        if let Some(poc_price) = poc {
            let distance_from_poc = (current_price - poc_price).abs();
            if distance_from_poc > 10.0 { // More than 10 points from POC
                return; // Low liquidity area
            }
        }
        
        // 7. Original MA cross logic (now filtered)
        // ... existing crossover code ...
        
        // 8. Reset cooldown on trade
        if !out.is_empty() {
            self.bars_since_trade = 0;
        }
    }
}
```

---

## Phase 3: Execution Improvements (Week 3)

### 3.1 Volatility-Adjusted Stops

```rust
// crates/execution-sim/src/lib.rs
pub struct VolatilityAdjustedStop {
    atr_multiplier: f64,
}

impl VolatilityAdjustedStop {
    pub fn calculate_stop(&self, entry_price: Price, atr: f64, side: Side) -> Price {
        let stop_distance = atr * self.atr_multiplier;
        
        match side {
            Side::Buy => Price::new(entry_price.value() - stop_distance),
            Side::Sell => Price::new(entry_price.value() + stop_distance),
        }
    }
}
```

### 3.2 Realistic Slippage Model

```rust
// crates/execution-sim/src/slippage.rs
pub struct RealisticSlippage {
    base_slippage_ticks: f64,
    volume_impact_factor: f64,
    volatility_impact_factor: f64,
}

impl RealisticSlippage {
    pub fn calculate(&self, qty: i64, atr: f64, volume: u64) -> f64 {
        let base = self.base_slippage_ticks * 0.25; // ES tick size
        
        // Volume impact: larger orders = more slippage
        let volume_impact = (qty as f64 / 10.0) * self.volume_impact_factor;
        
        // Volatility impact: higher vol = more slippage
        let vol_impact = atr * self.volatility_impact_factor;
        
        base + volume_impact + vol_impact
    }
}
```

---

## Phase 4: Regime Classification (Week 4)

### 4.1 Market Regime Classifier

```rust
// crates/regime-classifier/src/lib.rs
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarketRegime {
    Trend,
    MeanRevert,
    HighVol,
    LowVol,
    RiskOff,
    PostNews,
}

pub struct RegimeClassifier {
    adx_threshold: f64,
    vol_percentile_high: f64,
    vol_percentile_low: f64,
}

impl RegimeClassifier {
    pub fn classify(&self, adx: f64, vol_percentile: f64, vix: Option<f64>) -> MarketRegime {
        // High volatility regime
        if vol_percentile > self.vol_percentile_high {
            return MarketRegime::HighVol;
        }
        
        // Low volatility regime
        if vol_percentile < self.vol_percentile_low {
            return MarketRegime::LowVol;
        }
        
        // Risk-off (VIX spike)
        if let Some(vix_val) = vix {
            if vix_val > 30.0 {
                return MarketRegime::RiskOff;
            }
        }
        
        // Trending vs mean-reverting
        if adx > self.adx_threshold {
            MarketRegime::Trend
        } else {
            MarketRegime::MeanRevert
        }
    }
}
```

### 4.2 Strategy Ensemble

```rust
// crates/strategy-ensemble/src/lib.rs
pub struct StrategyEnsemble {
    ma_cross: EnhancedMaCross,
    mean_revert: MeanReversionStrategy,
    breakout: BreakoutStrategy,
    regime: RegimeClassifier,
}

impl StrategyEnsemble {
    pub fn on_bar(&mut self, ctx: &StrategyCtx<'_>, bar: &Bar) -> Vec<OrderIntent> {
        let regime = self.regime.classify(adx, vol_percentile, vix);
        
        match regime {
            MarketRegime::Trend => self.ma_cross.on_bar(ctx, bar),
            MarketRegime::MeanRevert => self.mean_revert.on_bar(ctx, bar),
            MarketRegime::HighVol => self.breakout.on_bar(ctx, bar),
            MarketRegime::LowVol | MarketRegime::RiskOff => vec![], // Don't trade
            MarketRegime::PostNews => vec![], // Wait for stabilization
        }
    }
}
```

---

## Testing & Validation

### Walk-Forward Testing

```rust
// crates/walk-forward/src/lib.rs
pub struct WalkForwardConfig {
    pub train_days: usize,
    pub test_days: usize,
    pub step_days: usize,
}

pub fn walk_forward_test(
    bars: &[Bar],
    config: WalkForwardConfig,
) -> Vec<WalkForwardResult> {
    let mut results = Vec::new();
    
    let mut start = 0;
    while start + config.train_days + config.test_days < bars.len() {
        let train_end = start + config.train_days;
        let test_end = train_end + config.test_days;
        
        // Train on in-sample
        let train_bars = &bars[start..train_end];
        let optimized_params = optimize_parameters(train_bars);
        
        // Test on out-of-sample
        let test_bars = &bars[train_end..test_end];
        let test_result = backtest_with_params(test_bars, optimized_params);
        
        results.push(test_result);
        
        start += config.step_days;
    }
    
    results
}
```

---

## Priority Order

1. ✅ **Fix timestamps** (1 hour)
2. ✅ **Add volatility filter** (4 hours)
3. ✅ **Add ADX filter** (4 hours)
4. ✅ **Add session filter** (2 hours)
5. ✅ **Add cooldown logic** (2 hours)
6. ✅ **Volume profile** (8 hours)
7. ✅ **Volatility stops** (4 hours)
8. ✅ **Regime classifier** (8 hours)
9. ✅ **Walk-forward testing** (8 hours)

**Total**: ~40 hours (1 week full-time)

---

## Success Metrics

### Before Improvements
- Loss: -$1,036.50
- Prop violations: 732
- Kill switch: Fired
- Win rate: Unknown (likely <40%)

### Target After Improvements
- Positive expectancy
- Prop violations: <10
- Kill switch: Not fired
- Win rate: >50%
- Sharpe ratio: >1.0
- Max drawdown: <$500

---

## Next Steps

1. **Fix timestamp bug** (do this NOW)
2. **Re-run backtest** with correct dates
3. **Implement filters** one at a time
4. **Test each addition** independently
5. **Combine incrementally**
6. **Validate on QuantConnect** (free)
7. **Move to Databento** when profitable
