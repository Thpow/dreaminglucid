# Free Backtesting Setup Guide

## Current Setup (Yahoo Finance)

### ✅ Already Working
- 1-minute ES bars
- Last 30 days of data
- Free, unlimited usage
- Good for rapid iteration

### Limitations
- Only 30 days history
- No tick data
- No order book
- Timestamp conversion issues

---

## Option 1: QuantConnect (Recommended for Free)

### Why QuantConnect?
- **100% Free** for backtesting
- ES futures data included
- 10+ years of history
- Tick, second, minute resolution
- Cloud-based (no infrastructure needed)
- Python & C# support

### Setup Steps

1. **Sign up**: https://www.quantconnect.com/
2. **Create Algorithm**:

```python
from AlgorithmImports import *

class ESMACrossStrategy(QCAlgorithm):
    def Initialize(self):
        self.SetStartDate(2024, 1, 1)
        self.SetEndDate(2026, 5, 15)
        self.SetCash(50000)
        
        # ES Futures
        self.es = self.AddFuture(Futures.Indices.SP500EMini)
        self.es.SetFilter(0, 90)  # Front month
        
        # MA indicators
        self.fast_ma = self.EMA("ES", 10, Resolution.Minute)
        self.slow_ma = self.EMA("ES", 30, Resolution.Minute)
        
        # Volume profile
        self.volume_profile = {}
        
    def OnData(self, data):
        if not self.fast_ma.IsReady or not self.slow_ma.IsReady:
            return
            
        # Your MA cross logic here
        if self.fast_ma.Current.Value > self.slow_ma.Current.Value:
            if not self.Portfolio.Invested:
                self.SetHoldings(self.es.Symbol, 1.0)
        else:
            if self.Portfolio.Invested:
                self.Liquidate()
                
    def OnOrderEvent(self, orderEvent):
        if orderEvent.Status == OrderStatus.Filled:
            self.Debug(f"Order filled: {orderEvent}")
```

3. **Run Backtest** (free, unlimited)
4. **Export Results** to compare with Rust implementation

### Advantages
- ✅ Free ES futures data
- ✅ Years of history
- ✅ Volume data included
- ✅ Can build volume profile
- ✅ Realistic fills/slippage
- ✅ No data download needed

### Disadvantages
- ❌ Must use their platform
- ❌ Can't use your Rust code directly
- ❌ Limited to their API

---

## Option 2: FirstRate Data (Best for Rust)

### Why FirstRate?
- **$40-60 one-time** purchase
- Download once, use forever
- Tick-level ES data
- Works with your Rust backtester
- No recurring costs

### Setup Steps

1. **Purchase**: https://firstratedata.com/
   - ES Futures Tick Data: ~$50
   - Choose date range (e.g., 2024-2026)

2. **Download CSV/Binary format**

3. **Convert to your format**:

```python
# convert_firstrate.py
import pandas as pd

def convert_firstrate_to_csv(input_file, output_file):
    """Convert FirstRate data to your CSV format"""
    df = pd.read_csv(input_file)
    
    # FirstRate format: Date,Time,Price,Volume
    # Your format: ts_ns,duration_ns,open,high,low,close,volume
    
    # Aggregate to 1-minute bars
    df['timestamp'] = pd.to_datetime(df['Date'] + ' ' + df['Time'])
    df.set_index('timestamp', inplace=True)
    
    bars = df.resample('1min').agg({
        'Price': ['first', 'max', 'min', 'last'],
        'Volume': 'sum'
    })
    
    bars.columns = ['open', 'high', 'low', 'close', 'volume']
    bars['ts_ns'] = (bars.index.astype('int64') // 10**9) * 10**9
    bars['duration_ns'] = 60_000_000_000
    
    bars[['ts_ns', 'duration_ns', 'open', 'high', 'low', 'close', 'volume']].to_csv(
        output_file, index=False
    )

convert_firstrate_to_csv('ES_2024_2026.csv', 'data/es_historical.csv')
```

4. **Run your Rust backtester**:
```powershell
cargo run -p cli --release -- run-csv-backtest \
  --csv data/es_historical.csv \
  --fast 10 --slow 30 --qty 1 --cash 50000
```

### Advantages
- ✅ One-time cost
- ✅ Use with Rust directly
- ✅ Tick-level data
- ✅ Years of history
- ✅ Build volume profiles

### Disadvantages
- ❌ Upfront cost ($50)
- ❌ Manual download/conversion
- ❌ Need to re-purchase for new data

---

## Option 3: Alpaca (Free for Stocks)

### Why Alpaca?
- **100% Free** API
- Real-time & historical data
- Paper trading included
- Easy integration

### Limitations
- ❌ **No ES futures** (stocks/ETFs only)
- ✅ Good for testing infrastructure

### Setup (if you want to test with SPY instead of ES)

```python
# download_alpaca.py
import alpaca_trade_api as tradeapi
import pandas as pd

api = tradeapi.REST(
    'YOUR_KEY_ID',
    'YOUR_SECRET_KEY',
    base_url='https://paper-api.alpaca.markets'
)

# Download SPY (S&P 500 ETF as ES proxy)
bars = api.get_bars(
    'SPY',
    '1Min',
    start='2024-01-01',
    end='2026-05-15'
).df

# Convert to your format
bars['ts_ns'] = (bars.index.astype('int64') // 10**9) * 10**9
bars['duration_ns'] = 60_000_000_000

bars[['ts_ns', 'duration_ns', 'open', 'high', 'low', 'close', 'volume']].to_csv(
    'data/spy_historical.csv', index=False
)
```

---

## Option 4: Hybrid Approach (Recommended)

### Free Development Workflow

```
┌─────────────────────────────────────────────┐
│ PHASE 1: Strategy Development (FREE)        │
├─────────────────────────────────────────────┤
│ Yahoo Finance (30 days)                     │
│   ↓                                         │
│ Quick iteration in Rust                     │
│   ↓                                         │
│ Basic validation                            │
└─────────────────────────────────────────────┘
                    ↓
┌─────────────────────────────────────────────┐
│ PHASE 2: Deep Validation (FREE)             │
├─────────────────────────────────────────────┤
│ QuantConnect (10+ years ES data)            │
│   ↓                                         │
│ Walk-forward testing                        │
│   ↓                                         │
│ Parameter robustness                        │
└─────────────────────────────────────────────┘
                    ↓
┌─────────────────────────────────────────────┐
│ PHASE 3: Microstructure (ONE-TIME $50)      │
├─────────────────────────────────────────────┤
│ FirstRate Data (tick-level)                 │
│   ↓                                         │
│ Volume profile analysis                     │
│   ↓                                         │
│ Order book simulation                       │
└─────────────────────────────────────────────┘
                    ↓
┌─────────────────────────────────────────────┐
│ PHASE 4: Pre-Live ($50-200/mo)              │
├─────────────────────────────────────────────┤
│ Databento Historical                        │
│   ↓                                         │
│ Real order book data                        │
│   ↓                                         │
│ Final validation                            │
└─────────────────────────────────────────────┘
                    ↓
┌─────────────────────────────────────────────┐
│ PHASE 5: Live ($100-500/mo)                 │
├─────────────────────────────────────────────┤
│ Databento Live + IBKR                       │
│   ↓                                         │
│ Paper trading first                         │
│   ↓                                         │
│ Live execution                              │
└─────────────────────────────────────────────┘
```

---

## Immediate Next Steps (100% Free)

### 1. Fix Yahoo Finance Timestamps

Update `download_es_data.py`:

```python
df = pd.DataFrame({
    'ts_ns': (data.index.astype('int64')),  # Already in nanoseconds
    'duration_ns': [60_000_000_000] * len(data),
    'open': data['Open'].values,
    'high': data['High'].values,
    'low': data['Low'].values,
    'close': data['Close'].values,
    'volume': data['Volume'].fillna(0).astype(int).values
})
```

### 2. Set Up QuantConnect Account

1. Go to https://www.quantconnect.com/
2. Sign up (free)
3. Create new algorithm
4. Copy ES strategy template above
5. Run backtest on 2+ years

### 3. Compare Results

Run same strategy on:
- Yahoo Finance (30 days)
- QuantConnect (2 years)

Compare:
- Win rate
- Sharpe ratio
- Max drawdown
- Prop violations

---

## Cost Breakdown

| Phase | Tool | Cost | Duration |
|-------|------|------|----------|
| **Development** | Yahoo Finance | $0 | Ongoing |
| **Validation** | QuantConnect | $0 | Ongoing |
| **Deep Testing** | FirstRate Data | $50 | One-time |
| **Pre-Live** | Databento Historical | $50-200/mo | 1-3 months |
| **Live** | Databento + IBKR | $100-500/mo | Ongoing |

**Total to reach live trading**: $50 one-time + $150-700/mo

---

## Volume Profile with Free Data

### Using QuantConnect (Free)

```python
class VolumeProfileStrategy(QCAlgorithm):
    def Initialize(self):
        self.es = self.AddFuture(Futures.Indices.SP500EMini)
        self.volume_profile = {}
        
    def OnData(self, data):
        for chain in data.FutureChains:
            for contract in chain.Value:
                price = contract.Close
                volume = contract.Volume
                
                # Build volume profile
                price_level = round(price / 0.25) * 0.25  # ES tick size
                if price_level not in self.volume_profile:
                    self.volume_profile[price_level] = 0
                self.volume_profile[price_level] += volume
                
        # Find POC (Point of Control)
        if self.volume_profile:
            poc = max(self.volume_profile, key=self.volume_profile.get)
            self.Debug(f"POC: {poc}, Volume: {self.volume_profile[poc]}")
```

### Using Yahoo Finance (Limited)

You can approximate volume profile from OHLCV:

```python
def build_volume_profile(bars_df):
    """Approximate volume profile from OHLCV bars"""
    profile = {}
    
    for _, bar in bars_df.iterrows():
        # Distribute volume across price range
        price_range = bar['high'] - bar['low']
        if price_range == 0:
            continue
            
        # Simple distribution: assume uniform across range
        num_levels = int(price_range / 0.25) + 1
        volume_per_level = bar['volume'] / num_levels
        
        for i in range(num_levels):
            price = bar['low'] + (i * 0.25)
            price_level = round(price / 0.25) * 0.25
            
            if price_level not in profile:
                profile[price_level] = 0
            profile[price_level] += volume_per_level
    
    return profile
```

---

## Recommendation

**Start with this free stack**:

1. **Yahoo Finance** - Current development (free)
2. **QuantConnect** - Deep validation (free)
3. **FirstRate Data** - Tick data ($50 one-time) when ready

**Then upgrade to**:

4. **Databento** - Live execution ($150-700/mo) when profitable

This gives you **months of free development** before any recurring costs.
