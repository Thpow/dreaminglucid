//! Historical market-data ingestion.
//!
//! At MVP scope we provide:
//!
//! 1. A CSV bar reader (`CsvBarSource`) with auto-detection, gzip support,
//!    timestamp normalization, and validation.
//! 2. A deterministic synthetic bar generator (`SyntheticBarSource`) used by
//!    the CLI's `run-backtest` command and by replay-determinism tests.
//!
//! Both expose `Iterator<Item = Bar>` so the replay engine can consume them
//! through a uniform interface. Parquet/Arrow ingestion is a Phase-2
//! enhancement and slots in behind the same iterator boundary.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{Price, Ts};
use event_model::Bar;
use flate2::read::GzDecoder;
use rand::Rng;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::time::Duration;
use thiserror::Error;

/// Iterator-based market-data source. Implementors must yield events in
/// non-decreasing timestamp order — this is an invariant the replay engine
/// depends on for determinism.
pub trait BarSource: Iterator<Item = Bar> + Send {}
impl<T: Iterator<Item = Bar> + Send> BarSource for T {}

/// Errors that can occur during CSV bar source operations.
#[derive(Debug, Error)]
pub enum CsvBarError {
    /// IO error.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    /// CSV parsing error.
    #[error("CSV parsing error: {0}")]
    Csv(#[from] csv::Error),
    /// Missing required column.
    #[error("Missing required column: {0}")]
    MissingColumn(String),
    /// Invalid timestamp format.
    #[error("Invalid timestamp format: {0}")]
    InvalidTimestamp(String),
    /// Invalid OHLCV relationship.
    #[error("Invalid OHLCV: high < low or close outside [low, high]")]
    InvalidOhlcv,
    /// Non-monotonic timestamp.
    #[error("Non-monotonic timestamp: {0} after {1}")]
    NonMonotonicTimestamp(i64, i64),
}

/// Errors that can occur during Alpaca API operations.
#[derive(Debug, Error)]
pub enum AlpacaError {
    /// HTTP client error.
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    /// API error response.
    #[error("API error: {0}")]
    Api(String),
    /// Invalid symbol.
    #[error("Invalid symbol: {0}")]
    InvalidSymbol(String),
    /// Missing API key.
    #[error("Missing API key or secret")]
    MissingCredentials,
}

/// Errors that can occur during Twelve Data API operations.
#[derive(Debug, Error)]
pub enum TwelveDataError {
    /// HTTP client error.
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    /// API error response.
    #[error("API error: {0}")]
    Api(String),
    /// Invalid symbol.
    #[error("Invalid symbol: {0}")]
    InvalidSymbol(String),
    /// Missing API key.
    #[error("Missing API key")]
    MissingApiKey,
}

/// Column mapping for flexible CSV parsing.
#[derive(Debug, Default)]
struct ColumnMap {
    ts: Option<String>,
    duration: Option<String>,
    open: Option<String>,
    high: Option<String>,
    low: Option<String>,
    close: Option<String>,
    volume: Option<String>,
}

impl ColumnMap {
    /// Auto-detect columns from CSV headers.
    fn detect(headers: &csv::StringRecord) -> Self {
        let mut map = Self::default();
        for header in headers.iter() {
            let lower = header.trim().to_lowercase();
            match lower.as_str() {
                "ts" | "timestamp" | "time" | "ts_ns" | "timestamp_ns" => map.ts = Some(header.to_string()),
                "duration" | "duration_ns" | "bar_duration" => map.duration = Some(header.to_string()),
                "open" => map.open = Some(header.to_string()),
                "high" => map.high = Some(header.to_string()),
                "low" => map.low = Some(header.to_string()),
                "close" => map.close = Some(header.to_string()),
                "vol" | "volume" => map.volume = Some(header.to_string()),
                _ => {}
            }
        }
        map
    }

    /// Validate that all required columns are present.
    fn validate(&self) -> Result<(), CsvBarError> {
        if self.ts.is_none() {
            return Err(CsvBarError::MissingColumn("timestamp".to_string()));
        }
        if self.open.is_none() {
            return Err(CsvBarError::MissingColumn("open".to_string()));
        }
        if self.high.is_none() {
            return Err(CsvBarError::MissingColumn("high".to_string()));
        }
        if self.low.is_none() {
            return Err(CsvBarError::MissingColumn("low".to_string()));
        }
        if self.close.is_none() {
            return Err(CsvBarError::MissingColumn("close".to_string()));
        }
        if self.volume.is_none() {
            return Err(CsvBarError::MissingColumn("volume".to_string()));
        }
        Ok(())
    }

    /// Get column indices from headers.
    fn indices(&self, headers: &csv::StringRecord) -> Result<HashMap<String, usize>, CsvBarError> {
        let mut map = HashMap::new();
        for (i, header) in headers.iter().enumerate() {
            map.insert(header.to_string(), i);
        }
        Ok(map)
    }
}

/// Parse timestamp from various formats to nanoseconds since Unix epoch.
fn parse_timestamp(value: &str) -> Result<i64, CsvBarError> {
    // Try as integer nanoseconds first.
    if let Ok(nanos) = value.parse::<i64>() {
        // Detect if it's in seconds, milliseconds, or microseconds.
        if nanos < 10_000_000_000 {
            // Likely seconds - convert to nanoseconds.
            return Ok(nanos * 1_000_000_000);
        } else if nanos < 10_000_000_000_000 {
            // Likely milliseconds - convert to nanoseconds.
            return Ok(nanos * 1_000_000);
        } else if nanos < 10_000_000_000_000_000 {
            // Likely microseconds - convert to nanoseconds.
            return Ok(nanos * 1_000);
        }
        // Already nanoseconds.
        return Ok(nanos);
    }

    // Try ISO 8601 format with chrono.
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(value) {
        return Ok(dt.timestamp_nanos_opt().unwrap_or(0));
    }

    // Try other common formats.
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.3f",
        "%Y-%m-%d %H:%M:%S%.6f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.3f",
        "%Y-%m-%dT%H:%M:%S%.6f",
        "%d/%m/%Y %H:%M:%S",
        "%m/%d/%Y %H:%M:%S",
    ] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(value, fmt) {
            return Ok(dt.and_utc().timestamp_nanos_opt().unwrap_or(0));
        }
    }

    Err(CsvBarError::InvalidTimestamp(value.to_string()))
}

/// CSV bar reader with auto-detection, gzip support, timestamp normalization,
/// and validation.
pub struct CsvBarSource {
    reader: csv::Reader<Box<dyn BufRead>>,
    col_map: ColumnMap,
    col_indices: HashMap<String, usize>,
    validate_ohlcv: bool,
    last_ts: Option<i64>,
}

impl std::fmt::Debug for CsvBarSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CsvBarSource")
            .field("col_map", &self.col_map)
            .field("col_indices", &self.col_indices)
            .field("validate_ohlcv", &self.validate_ohlcv)
            .field("last_ts", &self.last_ts)
            .finish()
    }
}

impl CsvBarSource {
    /// Open `path` for reading with auto-detection.
    /// Supports both plain and gzipped CSV files.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CsvBarError> {
        let path = path.as_ref();
        let mut file = File::open(path)?;

        // Detect if file is gzipped by reading first two bytes.
        let mut buf = [0u8; 2];
        let bytes_read = file.read(&mut buf).unwrap_or(0);
        let is_gzipped = bytes_read == 2 && buf == [0x1f, 0x8b];
        
        // Rewind file back to beginning
        use std::io::Seek;
        file.rewind()?;

        let reader: Box<dyn BufRead> = if is_gzipped {
            Box::new(BufReader::new(GzDecoder::new(file)))
        } else {
            Box::new(BufReader::new(file))
        };

        Self::from_reader(reader)
    }

    /// Create from any BufRead source (useful for testing).
    pub fn from_reader(reader: Box<dyn BufRead>) -> Result<Self, CsvBarError> {
        let mut rdr = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(reader);

        let headers = rdr.headers()?.clone();
        let col_map = ColumnMap::detect(&headers);
        col_map.validate()?;
        let col_indices = col_map.indices(&headers)?;

        Ok(Self {
            reader: rdr,
            col_map,
            col_indices,
            validate_ohlcv: true,
            last_ts: None,
        })
    }

    /// Disable OHLCV validation (useful for data that may have minor errors).
    pub fn without_validation(mut self) -> Self {
        self.validate_ohlcv = false;
        self
    }

    /// Validate OHLCV relationships.
    fn validate_bar(&self, open: f64, high: f64, low: f64, close: f64) -> Result<(), CsvBarError> {
        if high < low {
            return Err(CsvBarError::InvalidOhlcv);
        }
        if close < low || close > high {
            return Err(CsvBarError::InvalidOhlcv);
        }
        if open < low || open > high {
            return Err(CsvBarError::InvalidOhlcv);
        }
        Ok(())
    }
}

impl Iterator for CsvBarSource {
    type Item = Result<Bar, CsvBarError>;

    fn next(&mut self) -> Option<Self::Item> {
        let record = self.reader.records().next()?;
        let record = match record {
            Ok(r) => r,
            Err(e) => return Some(Err(e.into())),
        };

        // Helper to get column index.
        let get_idx = |name: &str, col_indices: &HashMap<String, usize>| -> Option<usize> {
            col_indices.get(name).copied()
        };

        // Helper to parse f64.
        let parse_f64 = |record: &csv::StringRecord, idx: usize, name: &str| -> Result<f64, CsvBarError> {
            record.get(idx)
                .unwrap_or("0")
                .parse::<f64>()
                .map_err(|_| CsvBarError::InvalidTimestamp(format!("Invalid number for {}", name)))
        };

        // Helper to parse u64.
        let parse_u64 = |record: &csv::StringRecord, idx: usize, name: &str| -> Result<u64, CsvBarError> {
            record.get(idx)
                .unwrap_or("0")
                .parse::<u64>()
                .map_err(|_| CsvBarError::InvalidTimestamp(format!("Invalid number for {}", name)))
        };

        // Parse timestamp.
        let ts_col = self.col_map.ts.as_ref().unwrap();
        let ts_idx = match get_idx(ts_col, &self.col_indices) {
            Some(i) => i,
            None => return Some(Err(CsvBarError::MissingColumn(ts_col.clone()))),
        };
        let ts_value = record.get(ts_idx).unwrap_or("0");
        let ts_ns = match parse_timestamp(ts_value) {
            Ok(t) => t,
            Err(e) => return Some(Err(e)),
        };

        // Check monotonicity.
        if let Some(last) = self.last_ts {
            if ts_ns < last {
                return Some(Err(CsvBarError::NonMonotonicTimestamp(ts_ns, last)));
            }
        }
        self.last_ts = Some(ts_ns);

        // Parse duration (optional, defaults to 1 minute if missing).
        let duration_ns = if let Some(ref dur_col) = self.col_map.duration {
            if let Some(idx) = get_idx(dur_col, &self.col_indices) {
                let value = record.get(idx).unwrap_or("0");
                parse_timestamp(value).unwrap_or(60_000_000_000)
            } else {
                60_000_000_000
            }
        } else {
            60_000_000_000
        };

        // Parse OHLCV.
        let open_col = self.col_map.open.as_ref().unwrap();
        let high_col = self.col_map.high.as_ref().unwrap();
        let low_col = self.col_map.low.as_ref().unwrap();
        let close_col = self.col_map.close.as_ref().unwrap();
        let volume_col = self.col_map.volume.as_ref().unwrap();

        let open_idx = match get_idx(open_col, &self.col_indices) {
            Some(i) => i,
            None => return Some(Err(CsvBarError::MissingColumn(open_col.clone()))),
        };
        let high_idx = match get_idx(high_col, &self.col_indices) {
            Some(i) => i,
            None => return Some(Err(CsvBarError::MissingColumn(high_col.clone()))),
        };
        let low_idx = match get_idx(low_col, &self.col_indices) {
            Some(i) => i,
            None => return Some(Err(CsvBarError::MissingColumn(low_col.clone()))),
        };
        let close_idx = match get_idx(close_col, &self.col_indices) {
            Some(i) => i,
            None => return Some(Err(CsvBarError::MissingColumn(close_col.clone()))),
        };
        let volume_idx = match get_idx(volume_col, &self.col_indices) {
            Some(i) => i,
            None => return Some(Err(CsvBarError::MissingColumn(volume_col.clone()))),
        };

        let open = match parse_f64(&record, open_idx, open_col) {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        let high = match parse_f64(&record, high_idx, high_col) {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        let low = match parse_f64(&record, low_idx, low_col) {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        let close = match parse_f64(&record, close_idx, close_col) {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        let volume = match parse_u64(&record, volume_idx, volume_col) {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };

        // Validate OHLCV.
        if self.validate_ohlcv {
            if let Err(e) = self.validate_bar(open, high, low, close) {
                return Some(Err(e));
            }
        }

        Some(Ok(Bar {
            ts: Ts::from_nanos(ts_ns),
            duration_ns,
            open: Price::new(open),
            high: Price::new(high),
            low: Price::new(low),
            close: Price::new(close),
            volume,
        }))
    }
}

/// Deterministic synthetic bar generator.
///
/// Generates a geometric-Brownian-motion-like price path with mild momentum
/// drift for the MA-cross plumbing test. Same seed -> same sequence.
pub struct SyntheticBarSource {
    rng: ChaCha8Rng,
    last_close: f64,
    drift: f64,
    vol: f64,
    bar_ns: i64,
    next_ts_ns: i64,
    remaining: usize,
}

impl SyntheticBarSource {
    /// Create a new generator.
    ///
    /// * `bars`           – number of bars to emit
    /// * `start_ts`       – timestamp of the first bar's *close*
    /// * `bar_duration_ns`– bar size, nanoseconds
    /// * `start_price`    – initial price
    /// * `seed`           – RNG seed
    pub fn new(
        bars: usize,
        start_ts: Ts,
        bar_duration_ns: i64,
        start_price: f64,
        seed: u64,
    ) -> Self {
        Self {
            rng: ChaCha8Rng::seed_from_u64(seed),
            last_close: start_price,
            drift: 0.0,
            vol: 0.0015,
            bar_ns: bar_duration_ns,
            next_ts_ns: start_ts.nanos(),
            remaining: bars,
        }
    }
}

impl Iterator for SyntheticBarSource {
    type Item = Bar;

    fn next(&mut self) -> Option<Bar> {
        if self.remaining == 0 {
            return None;
        }
        self.remaining -= 1;

        // Light momentum: drift is a slowly-mean-reverting random walk.
        self.drift = 0.95 * self.drift + 0.05 * self.rng.gen_range(-1.0..1.0) * 0.0008;

        let ret = self.drift + self.vol * (self.rng.gen_range(-1.0..1.0));
        let open = self.last_close;
        let close = (open * (1.0 + ret)).max(0.01);
        let high_jitter = self.rng.gen_range(0.0..1.0) * self.vol * open;
        let low_jitter = self.rng.gen_range(0.0..1.0) * self.vol * open;
        let high = open.max(close) + high_jitter;
        let low = (open.min(close) - low_jitter).max(0.01);
        let volume = self.rng.gen_range(100..2000) as u64;

        self.last_close = close;
        let ts = Ts::from_nanos(self.next_ts_ns);
        self.next_ts_ns = self.next_ts_ns.saturating_add(self.bar_ns);

        Some(Bar {
            ts,
            duration_ns: self.bar_ns,
            open: Price::new(open),
            high: Price::new(high),
            low: Price::new(low),
            close: Price::new(close),
            volume,
        })
    }
}

/// Alpaca API bar response structure.
#[derive(Debug, Deserialize)]
struct AlpacaBar {
    t: String,  // Timestamp in RFC3339 format
    o: f64,     // Open
    h: f64,     // High
    l: f64,     // Low
    c: f64,     // Close
    v: u64,     // Volume
}

/// Alpaca API response wrapper.
#[derive(Debug, Deserialize)]
struct AlpacaResponse {
    bars: Vec<AlpacaBar>,
    _symbol: String,
}

/// Alpaca data source using the free tier API.
pub struct AlpacaBarSource {
    client: Client,
    api_key: String,
    api_secret: String,
    symbol: String,
    bars: Vec<Bar>,
    index: usize,
}

impl AlpacaBarSource {
    /// Create a new Alpaca data source.
    ///
    /// API keys can be obtained from https://alpaca.markets/
    /// Free tier allows up to 200 requests per minute and provides
    /// historical data for US stocks and ETFs.
    pub fn new(api_key: String, api_secret: String, symbol: String) -> Self {
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            api_key,
            api_secret,
            symbol,
            bars: Vec::new(),
            index: 0,
        }
    }

    /// Fetch bars from Alpaca API.
    ///
    /// * `start` - Start timestamp (nanoseconds since Unix epoch)
    /// * `end` - End timestamp (nanoseconds since Unix epoch)
    /// * `timeframe` - Bar timeframe (e.g., "1Min", "5Min", "1Hour", "1Day")
    pub async fn fetch_bars(
        &mut self,
        start: i64,
        end: i64,
        timeframe: &str,
    ) -> Result<(), AlpacaError> {
        let start_dt = chrono::DateTime::<chrono::Utc>::from_timestamp_nanos(start);
        let end_dt = chrono::DateTime::<chrono::Utc>::from_timestamp_nanos(end);

        let url = format!(
            "https://data.alpaca.markets/v2/stocks/{}/bars/{}?start={}&end={}&adjustment=raw&feed=iex",
            self.symbol,
            timeframe,
            start_dt.format("%Y-%m-%dT%H:%M:%SZ"),
            end_dt.format("%Y-%m-%dT%H:%M:%SZ")
        );

        let response = self
            .client
            .get(&url)
            .header("APCA-API-KEY-ID", &self.api_key)
            .header("APCA-API-SECRET-KEY", &self.api_secret)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(AlpacaError::Api(format!(
                "HTTP {}: {}",
                status, error_text
            )));
        }

        let alpaca_resp: AlpacaResponse = response.json().await?;

        // Convert Alpaca bars to our Bar format.
        self.bars = alpaca_resp
            .bars
            .into_iter()
            .filter_map(|bar| {
                let ts = chrono::DateTime::parse_from_rfc3339(&bar.t).ok()?;
                let ts_ns = ts.timestamp_nanos_opt()?;
                let duration_ns = match timeframe {
                    "1Min" => 60_000_000_000,
                    "5Min" => 300_000_000_000,
                    "15Min" => 900_000_000_000,
                    "1Hour" => 3_600_000_000_000,
                    "1Day" => 86_400_000_000_000,
                    _ => 60_000_000_000, // Default to 1 minute
                };
                Some(Bar {
                    ts: Ts::from_nanos(ts_ns),
                    duration_ns,
                    open: Price::new(bar.o),
                    high: Price::new(bar.h),
                    low: Price::new(bar.l),
                    close: Price::new(bar.c),
                    volume: bar.v,
                })
            })
            .collect();

        self.index = 0;
        Ok(())
    }
}

impl Iterator for AlpacaBarSource {
    type Item = Bar;

    fn next(&mut self) -> Option<Bar> {
        if self.index < self.bars.len() {
            let bar = self.bars[self.index];
            self.index += 1;
            Some(bar)
        } else {
            None
        }
    }
}

/// Twelve Data API bar response structure (time series format).
#[derive(Debug, Deserialize)]
struct TwelveDataBar {
    datetime: String,
    open: String,
    high: String,
    low: String,
    close: String,
    volume: String,
}

/// Twelve Data API response wrapper.
#[derive(Debug, Deserialize)]
struct TwelveDataResponse {
    values: Option<Vec<TwelveDataBar>>,
    status: String,
    _code: Option<i32>,
    message: Option<String>,
}

/// Twelve Data source using the free tier API.
pub struct TwelveDataBarSource {
    client: Client,
    api_key: String,
    symbol: String,
    bars: Vec<Bar>,
    index: usize,
}

impl TwelveDataBarSource {
    /// Create a new Twelve Data source.
    ///
    /// API key can be obtained from https://twelvedata.com/
    /// Free tier allows 800 requests per day and provides
    /// historical data for stocks, forex, crypto, and indices.
    pub fn new(api_key: String, symbol: String) -> Self {
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            api_key,
            symbol,
            bars: Vec::new(),
            index: 0,
        }
    }

    /// Fetch bars from Twelve Data API.
    ///
    /// * `start` - Start timestamp (nanoseconds since Unix epoch)
    /// * `end` - End timestamp (nanoseconds since Unix epoch)
    /// * `interval` - Bar interval (e.g., "1min", "5min", "1h", "1day")
    /// * `outputsize` - Number of bars to return (max 5000 for free tier)
    pub async fn fetch_bars(
        &mut self,
        start: i64,
        end: i64,
        interval: &str,
        outputsize: u32,
    ) -> Result<(), TwelveDataError> {
        let start_dt = chrono::DateTime::<chrono::Utc>::from_timestamp_nanos(start);
        let end_dt = chrono::DateTime::<chrono::Utc>::from_timestamp_nanos(end);

        let url = format!(
            "https://api.twelvedata.com/time_series?symbol={}&interval={}&start_date={}&end_date={}&outputsize={}&apikey={}",
            self.symbol,
            interval,
            start_dt.format("%Y-%m-%d %H:%M:%S"),
            end_dt.format("%Y-%m-%d %H:%M:%S"),
            outputsize,
            self.api_key
        );

        let response = self.client.get(&url).send().await?;

        if !response.status().is_success() {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            return Err(TwelveDataError::Api(format!(
                "HTTP {}: {}",
                status, error_text
            )));
        }

        let twelve_resp: TwelveDataResponse = response.json().await?;

        if twelve_resp.status != "ok" {
            return Err(TwelveDataError::Api(
                twelve_resp.message.unwrap_or_else(|| "Unknown error".to_string()),
            ));
        }

        let values = twelve_resp.values.ok_or_else(|| {
            TwelveDataError::Api("No data returned".to_string())
        })?;

        // Calculate bar duration based on interval.
        let duration_ns = match interval {
            "1min" => 60_000_000_000,
            "5min" => 300_000_000_000,
            "15min" => 900_000_000_000,
            "30min" => 1_800_000_000_000,
            "1h" => 3_600_000_000_000,
            "4h" => 14_400_000_000_000,
            "1day" => 86_400_000_000_000,
            "1week" => 604_800_000_000_000,
            "1month" => 2_629_746_000_000_000,
            _ => 60_000_000_000, // Default to 1 minute
        };

        // Convert Twelve Data bars to our Bar format.
        self.bars = values
            .into_iter()
            .filter_map(|bar| {
                let open = bar.open.parse::<f64>().ok()?;
                let high = bar.high.parse::<f64>().ok()?;
                let low = bar.low.parse::<f64>().ok()?;
                let close = bar.close.parse::<f64>().ok()?;
                let volume = bar.volume.parse::<u64>().ok()?;

                // Parse timestamp (format: "YYYY-MM-DD HH:MM:SS")
                let ts = chrono::NaiveDateTime::parse_from_str(&bar.datetime, "%Y-%m-%d %H:%M:%S")
                    .ok()?
                    .and_utc()
                    .timestamp_nanos_opt()?;

                Some(Bar {
                    ts: Ts::from_nanos(ts),
                    duration_ns,
                    open: Price::new(open),
                    high: Price::new(high),
                    low: Price::new(low),
                    close: Price::new(close),
                    volume,
                })
            })
            .collect();

        // Sort by timestamp to ensure monotonicity.
        self.bars.sort_by_key(|b| b.ts.nanos());

        self.index = 0;
        Ok(())
    }
}

impl Iterator for TwelveDataBarSource {
    type Item = Bar;

    fn next(&mut self) -> Option<Bar> {
        if self.index < self.bars.len() {
            let bar = self.bars[self.index];
            self.index += 1;
            Some(bar)
        } else {
            None
        }
    }
}

/// Errors that can occur during Yahoo Finance API operations.
#[derive(Debug, Error)]
pub enum YahooError {
    /// HTTP client error.
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    /// API error response.
    #[error("API error: {0}")]
    Api(String),
    /// Invalid symbol.
    #[error("Invalid symbol: {0}")]
    InvalidSymbol(String),
    /// IO error during caching.
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    /// CSV error during caching.
    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),
}

#[derive(Debug, Deserialize)]
struct YahooResponse {
    chart: YahooChart,
}

#[derive(Debug, Deserialize)]
struct YahooChart {
    result: Option<Vec<YahooResult>>,
    error: Option<YahooErrorDetail>,
}

#[derive(Debug, Deserialize)]
struct YahooResult {
    timestamp: Option<Vec<i64>>,
    indicators: YahooIndicators,
}

#[derive(Debug, Deserialize)]
struct YahooIndicators {
    quote: Vec<YahooQuote>,
}

#[derive(Debug, Deserialize)]
struct YahooQuote {
    open: Option<Vec<Option<f64>>>,
    high: Option<Vec<Option<f64>>>,
    low: Option<Vec<Option<f64>>>,
    close: Option<Vec<Option<f64>>>,
    volume: Option<Vec<Option<u64>>>,
}

#[derive(Debug, Deserialize)]
struct YahooErrorDetail {
    _code: String,
    description: String,
}

/// Yahoo Finance direct HTTP data source.
pub struct YahooBarSource {
    bars: Vec<Bar>,
    index: usize,
}

impl YahooBarSource {
    /// Fetch bars from Yahoo Finance.
    /// caches to data/{symbol}_{date}.csv
    pub async fn fetch(symbol: &str, days: usize) -> Result<Self, YahooError> {
        let date_str = chrono::Utc::now().format("%Y%m%d").to_string();
        let data_dir = Path::new("data");
        if !data_dir.exists() {
            let _ = std::fs::create_dir_all(data_dir);
        }
        let cache_path = data_dir.join(format!("{}_{}.csv", symbol.to_lowercase(), date_str));

        if cache_path.exists() {
            if let Ok(csv_source) = CsvBarSource::open(&cache_path) {
                let bars: Vec<Bar> = csv_source.filter_map(Result::ok).collect();
                if !bars.is_empty() {
                    return Ok(YahooBarSource { bars, index: 0 });
                }
            }
        }

        let range = format!("{}d", days);
        let interval = if days <= 7 { "1m" } else if days <= 60 { "5m" } else { "1d" };

        let url = format!(
            "https://query1.finance.yahoo.com/v8/finance/chart/{}?range={}&interval={}&includePrePost=false",
            symbol, range, interval
        );

        let client = Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .build()?;

        let response = client.get(&url).send().await?;
        if !response.status().is_success() {
            return Err(YahooError::Api(format!("HTTP status {}", response.status())));
        }

        let yahoo_resp: YahooResponse = response.json().await?;
        if let Some(err) = yahoo_resp.chart.error {
            return Err(YahooError::Api(err.description));
        }

        let result = yahoo_resp.chart.result.ok_or_else(|| {
            YahooError::Api("No result in response".to_string())
        })?;
        let result_data = result.first().ok_or_else(|| {
            YahooError::Api("Empty result in response".to_string())
        })?;

        let timestamps = result_data.timestamp.as_ref().ok_or_else(|| {
            YahooError::Api("Missing timestamps".to_string())
        })?;

        let quote = result_data.indicators.quote.first().ok_or_else(|| {
            YahooError::Api("Missing quotes".to_string())
        })?;

        let opens = quote.open.as_ref().ok_or_else(|| YahooError::Api("Missing open prices".to_string()))?;
        let highs = quote.high.as_ref().ok_or_else(|| YahooError::Api("Missing high prices".to_string()))?;
        let lows = quote.low.as_ref().ok_or_else(|| YahooError::Api("Missing low prices".to_string()))?;
        let closes = quote.close.as_ref().ok_or_else(|| YahooError::Api("Missing close prices".to_string()))?;
        let volumes = quote.volume.as_ref().ok_or_else(|| YahooError::Api("Missing volumes".to_string()))?;

        let mut bars = Vec::new();
        let duration_ns = match interval {
            "1m" => 60_000_000_000,
            "5m" => 300_000_000_000,
            "15m" => 900_000_000_000,
            "1d" => 86_400_000_000_000,
            _ => 60_000_000_000,
        };

        for i in 0..timestamps.len() {
            let ts = timestamps[i];
            let open = opens.get(i).copied().flatten();
            let high = highs.get(i).copied().flatten();
            let low = lows.get(i).copied().flatten();
            let close = closes.get(i).copied().flatten();
            let volume = volumes.get(i).copied().flatten().unwrap_or(0);

            if let (Some(o), Some(h), Some(l), Some(c)) = (open, high, low, close) {
                bars.push(Bar {
                    ts: Ts::from_nanos(ts * 1_000_000_000),
                    duration_ns,
                    open: Price::new(o),
                    high: Price::new(h),
                    low: Price::new(l),
                    close: Price::new(c),
                    volume,
                });
            }
        }

        // Save to cache
        let file = File::create(&cache_path)?;
        let mut writer = csv::Writer::from_writer(file);
        writer.write_record(&["ts_ns", "duration_ns", "open", "high", "low", "close", "volume"])?;
        for bar in &bars {
            writer.write_record(&[
                bar.ts.nanos().to_string(),
                bar.duration_ns.to_string(),
                bar.open.value().to_string(),
                bar.high.value().to_string(),
                bar.low.value().to_string(),
                bar.close.value().to_string(),
                bar.volume.to_string(),
            ])?;
        }
        writer.flush()?;

        Ok(YahooBarSource { bars, index: 0 })
    }
}

impl Iterator for YahooBarSource {
    type Item = Bar;

    fn next(&mut self) -> Option<Bar> {
        if self.index < self.bars.len() {
            let bar = self.bars[self.index];
            self.index += 1;
            Some(bar)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn synthetic_is_deterministic() {
        let a: Vec<_> =
            SyntheticBarSource::new(1000, Ts::from_nanos(0), 60_000_000_000, 4500.0, 42).collect();
        let b: Vec<_> =
            SyntheticBarSource::new(1000, Ts::from_nanos(0), 60_000_000_000, 4500.0, 42).collect();
        assert_eq!(a, b);
    }

    #[test]
    fn synthetic_timestamps_monotonic() {
        let bars: Vec<_> =
            SyntheticBarSource::new(500, Ts::from_nanos(0), 60_000_000_000, 4500.0, 7).collect();
        for w in bars.windows(2) {
            assert!(w[0].ts <= w[1].ts);
        }
    }

    #[test]
    fn csv_auto_detects_columns() {
        let csv_data = "timestamp,open,high,low,close,volume\n\
                        1715260800000,4500.0,4510.0,4495.0,4505.0,1000\n\
                        1715260860000,4505.0,4520.0,4500.0,4515.0,1200\n";
        let reader: Box<dyn BufRead> = Box::new(Cursor::new(csv_data));
        let source = CsvBarSource::from_reader(reader).unwrap();
        let bars: Vec<_> = source.filter_map(Result::ok).collect();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].open.value(), 4500.0);
        assert_eq!(bars[1].close.value(), 4515.0);
    }

    #[test]
    fn csv_timestamp_auto_fix_seconds() {
        let csv_data = "ts,open,high,low,close,volume\n\
                        1715260800,4500.0,4510.0,4495.0,4505.0,1000\n";
        let reader: Box<dyn BufRead> = Box::new(Cursor::new(csv_data));
        let source = CsvBarSource::from_reader(reader).unwrap();
        let bars: Vec<_> = source.filter_map(Result::ok).collect();
        assert_eq!(bars.len(), 1);
        // Should convert seconds to nanoseconds.
        assert_eq!(bars[0].ts.nanos(), 1715260800 * 1_000_000_000);
    }

    #[test]
    fn csv_timestamp_auto_fix_milliseconds() {
        let csv_data = "timestamp,open,high,low,close,volume\n\
                        1715260800000,4500.0,4510.0,4495.0,4505.0,1000\n";
        let reader: Box<dyn BufRead> = Box::new(Cursor::new(csv_data));
        let source = CsvBarSource::from_reader(reader).unwrap();
        let bars: Vec<_> = source.filter_map(Result::ok).collect();
        assert_eq!(bars.len(), 1);
        // Should convert milliseconds to nanoseconds.
        assert_eq!(bars[0].ts.nanos(), 1715260800000 * 1_000_000);
    }

    #[test]
    fn csv_ohlcv_validation() {
        let csv_data = "ts,open,high,low,close,volume\n\
                        1715260800000,4500.0,4490.0,4495.0,4505.0,1000\n";
        let reader: Box<dyn BufRead> = Box::new(Cursor::new(csv_data));
        let source = CsvBarSource::from_reader(reader).unwrap();
        let bars: Vec<_> = source.collect();
        assert_eq!(bars.len(), 1);
        assert!(bars[0].is_err());
        assert!(matches!(bars[0].as_ref().unwrap_err(), CsvBarError::InvalidOhlcv));
    }

    #[test]
    fn csv_without_validation() {
        let csv_data = "ts,open,high,low,close,volume\n\
                        1715260800000,4500.0,4490.0,4495.0,4505.0,1000\n";
        let reader: Box<dyn BufRead> = Box::new(Cursor::new(csv_data));
        let source = CsvBarSource::from_reader(reader).unwrap().without_validation();
        let bars: Vec<_> = source.filter_map(Result::ok).collect();
        assert_eq!(bars.len(), 1);
        // Should succeed despite invalid OHLCV when validation is disabled.
    }

    #[test]
    fn csv_alternative_column_names() {
        let csv_data = "time,open,high,low,close,vol\n\
                        1715260800000,4500.0,4510.0,4495.0,4505.0,1000\n";
        let reader: Box<dyn BufRead> = Box::new(Cursor::new(csv_data));
        let source = CsvBarSource::from_reader(reader).unwrap();
        let bars: Vec<_> = source.filter_map(Result::ok).collect();
        assert_eq!(bars.len(), 1);
    }

    #[test]
    fn csv_missing_column_error() {
        let csv_data = "ts,open,high,low,close\n\
                        1715260800000,4500.0,4510.0,4495.0,4505.0\n";
        let reader: Box<dyn BufRead> = Box::new(Cursor::new(csv_data));
        let result = CsvBarSource::from_reader(reader);
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), CsvBarError::MissingColumn(_)));
    }
}
