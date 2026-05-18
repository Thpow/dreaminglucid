#!/usr/bin/env python3
"""
Download ES futures data from Yahoo Finance for backtesting.
Downloads 1-minute intraday data for specified date.
"""

import yfinance as yf
import pandas as pd
from datetime import datetime, timedelta
import sys

def download_es_data(date_str: str, output_file: str):
    """
    Download ES futures 1-minute data for a specific date.
    
    Args:
        date_str: Date in YYYY-MM-DD format (e.g., '2025-05-09')
        output_file: Output CSV file path
    """
    
    # ES futures ticker on Yahoo Finance
    ticker = "ES=F"
    
    # Parse date
    target_date = datetime.strptime(date_str, '%Y-%m-%d')
    
    # Download data for the specific day (Yahoo needs a range)
    start_date = target_date
    end_date = target_date + timedelta(days=1)
    
    print(f"Downloading ES futures data for {date_str}...")
    print(f"Ticker: {ticker}")
    print(f"Interval: 1 minute")
    
    try:
        # Download 1-minute data
        data = yf.download(
            ticker,
            start=start_date,
            end=end_date,
            interval="1m",
            progress=True
        )
        
        if data.empty:
            print(f"\n⚠️  No data available for {date_str}")
            print("This might be because:")
            print("  1. The date is a weekend/holiday")
            print("  2. The date is in the future")
            print("  3. Yahoo Finance doesn't have data for this date")
            
            # Try downloading recent data instead
            print("\nAttempting to download most recent available data...")
            end_date = datetime.now()
            start_date = end_date - timedelta(days=7)
            
            data = yf.download(
                ticker,
                start=start_date,
                end=end_date,
                interval="1m",
                progress=True
            )
            
            if data.empty:
                print("❌ Failed to download any data")
                return False
            
            # Get the most recent trading day
            latest_date = data.index[-1].date()
            print(f"\n✓ Using data from most recent trading day: {latest_date}")
            data = data[data.index.date == latest_date]
        
        # Convert to required CSV format
        # Required columns: ts_ns, duration_ns, open, high, low, close, volume
        
        # Flatten multi-level columns if present
        if isinstance(data.columns, pd.MultiIndex):
            data.columns = data.columns.get_level_values(0)
        
        df = pd.DataFrame({
            'ts_ns': data.index.astype('int64'),  # astype('int64') on DatetimeIndex returns nanoseconds
            'duration_ns': [60_000_000_000] * len(data),  # 1 minute in nanoseconds
            'open': data['Open'].values.flatten() if hasattr(data['Open'].values, 'flatten') else data['Open'].values,
            'high': data['High'].values.flatten() if hasattr(data['High'].values, 'flatten') else data['High'].values,
            'low': data['Low'].values.flatten() if hasattr(data['Low'].values, 'flatten') else data['Low'].values,
            'close': data['Close'].values.flatten() if hasattr(data['Close'].values, 'flatten') else data['Close'].values,
            'volume': data['Volume'].fillna(0).astype(int).values.flatten() if hasattr(data['Volume'].fillna(0).astype(int).values, 'flatten') else data['Volume'].fillna(0).astype(int).values
        })
        
        # Remove any NaN rows
        df = df.dropna()
        
        # Save to CSV
        df.to_csv(output_file, index=False)
        
        print(f"\n✓ Successfully downloaded {len(df)} bars")
        print(f"✓ Saved to: {output_file}")
        print(f"\nData summary:")
        print(f"  Date: {data.index[0].date()} to {data.index[-1].date()}")
        print(f"  Time range: {data.index[0].time()} to {data.index[-1].time()}")
        print(f"  Bars: {len(df)}")
        print(f"  Price range: ${df['low'].min():.2f} - ${df['high'].max():.2f}")
        
        return True
        
    except Exception as e:
        print(f"❌ Error downloading data: {e}")
        return False

if __name__ == '__main__':
    # Download data for last Friday (May 9, 2025)
    # Note: If this date is in the future or no data available, 
    # it will download the most recent trading day
    
    date = "2025-05-09"  # Last Friday
    output = "data/es_futures_20250509.csv"
    
    # Create data directory if it doesn't exist
    import os
    os.makedirs("data", exist_ok=True)
    
    success = download_es_data(date, output)
    
    if success:
        print("\n" + "="*60)
        print("Data ready for backtesting!")
        print("="*60)
    else:
        print("\n" + "="*60)
        print("Failed to download data")
        print("="*60)
        sys.exit(1)
