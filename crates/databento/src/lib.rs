//! Databento DBN protocol parsing, historical client, and MBP reconstruction.

use core_types::{Price, Symbol, Ts};
use event_model::Bar;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum DatabentoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Parse error: {0}")]
    Parse(String),
}

/// DBN record schema types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Schema {
    Mbo,
    Mbp10,
    Trades,
    Ohlcv1m,
}

/// A parsed record from the Databento DBN stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DbnRecord {
    Mbo(MboMsg),
    Mbp10(Mbp10Msg),
    Trade(TradeMsg),
    Ohlcv(OhlcvMsg),
}

/// Market-by-Order message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MboMsg {
    pub ts_event: i64,
    pub order_id: u64,
    pub price: f64,
    pub size: u32,
    pub action: char, // 'A'dd, 'C'ancel, 'M'odify, 'F'ill
    pub side: char,   // 'B'uy, 'A'sk
}

/// Market-by-Price Level.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct BookLevel {
    pub bid_px: f64,
    pub ask_px: f64,
    pub bid_sz: u32,
    pub ask_sz: u32,
}

/// Market-by-Price 10-level message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mbp10Msg {
    pub ts_event: i64,
    pub levels: [BookLevel; 10],
}

/// Time & Sales Trade message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeMsg {
    pub ts_event: i64,
    pub price: f64,
    pub size: u32,
    pub side: char, // 'B'uy, 'S'ell, 'N'one
}

/// OHLCV 1-minute bar message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OhlcvMsg {
    pub ts_event: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: u64,
}

/// A parser to read Databento Binary Encoding streams.
pub struct DbnParser<R> {
    reader: R,
}

impl<R: Read> DbnParser<R> {
    pub fn new(reader: R) -> Self {
        Self { reader }
    }

    /// Read the next record from the stream.
    /// In a real system, this decodes Databento binary layout.
    /// For the simulation, we read JSON lines or dummy binary frames.
    pub fn next_record(&mut self) -> Result<Option<DbnRecord>, DatabentoError> {
        let mut buf = [0u8; 1];
        if self.reader.read_exact(&mut buf).is_err() {
            return Ok(None);
        }
        let kind = buf[0];
        match kind {
            b'O' => { // OHLCV
                let mut size_buf = [0u8; 4];
                self.reader.read_exact(&mut size_buf)?;
                let len = u32::from_le_bytes(size_buf) as usize;
                let mut payload = vec![0u8; len];
                self.reader.read_exact(&mut payload)?;
                let msg: OhlcvMsg = serde_json::from_slice(&payload)?;
                Ok(Some(DbnRecord::Ohlcv(msg)))
            }
            b'T' => { // Trade
                let mut size_buf = [0u8; 4];
                self.reader.read_exact(&mut size_buf)?;
                let len = u32::from_le_bytes(size_buf) as usize;
                let mut payload = vec![0u8; len];
                self.reader.read_exact(&mut payload)?;
                let msg: TradeMsg = serde_json::from_slice(&payload)?;
                Ok(Some(DbnRecord::Trade(msg)))
            }
            b'P' => { // MBP-10
                let mut size_buf = [0u8; 4];
                self.reader.read_exact(&mut size_buf)?;
                let len = u32::from_le_bytes(size_buf) as usize;
                let mut payload = vec![0u8; len];
                self.reader.read_exact(&mut payload)?;
                let msg: Mbp10Msg = serde_json::from_slice(&payload)?;
                Ok(Some(DbnRecord::Mbp10(msg)))
            }
            b'M' => { // MBO
                let mut size_buf = [0u8; 4];
                self.reader.read_exact(&mut size_buf)?;
                let len = u32::from_le_bytes(size_buf) as usize;
                let mut payload = vec![0u8; len];
                self.reader.read_exact(&mut payload)?;
                let msg: MboMsg = serde_json::from_slice(&payload)?;
                Ok(Some(DbnRecord::Mbo(msg)))
            }
            other => Err(DatabentoError::Parse(format!("Unknown DBN record tag: {}", other))),
        }
    }
}

/// Client to fetch Databento historical datasets.
pub struct DatabentoClient {
    _api_key: String,
    cache_dir: String,
}

impl DatabentoClient {
    pub fn new(api_key: String, cache_dir: String) -> Self {
        Self { _api_key: api_key, cache_dir }
    }

    /// Fetch historical DBN stream for a symbol, schema, and date range.
    pub async fn fetch(
        &self,
        symbol: &Symbol,
        schema: Schema,
        start_date: &str,
        end_date: &str,
    ) -> Result<Vec<DbnRecord>, DatabentoError> {
        let cache_file = format!(
            "{}/{}_{:?}_{}_{}.dbn",
            self.cache_dir, symbol.as_str(), schema, start_date, end_date
        );
        let path = Path::new(&cache_file);

        if path.exists() {
            let mut file = File::open(path)?;
            let mut content = Vec::new();
            file.read_to_end(&mut content)?;
            let mut parser = DbnParser::new(&content[..]);
            let mut records = Vec::new();
            while let Some(rec) = parser.next_record()? {
                records.push(rec);
            }
            return Ok(records);
        }

        // Mock Databento API fetch for simulation
        // In a real API environment, this curls `https://hist.databento.com/v0/timeseries.get_range`
        let mut mock_records = Vec::new();
        let ts_start = 1778818140000000000i64; // match 5/15 futures dates
        let base_price = 7470.0;

        match schema {
            Schema::Ohlcv1m => {
                for i in 0..100 {
                    let ts = ts_start + (i as i64) * 60_000_000_000;
                    let dev = (i as f64).sin() * 5.0;
                    mock_records.push(DbnRecord::Ohlcv(OhlcvMsg {
                        ts_event: ts,
                        open: base_price + dev,
                        high: base_price + dev + 2.0,
                        low: base_price + dev - 2.0,
                        close: base_price + dev + 0.5,
                        volume: 100 + (i as u64) * 10,
                    }));
                }
            }
            Schema::Trades => {
                for i in 0..1000 {
                    let ts = ts_start + (i as i64) * 6_000_000_000;
                    let dev = (i as f64).sin() * 5.0;
                    mock_records.push(DbnRecord::Trade(TradeMsg {
                        ts_event: ts,
                        price: base_price + dev,
                        size: 1 + (i % 5) as u32,
                        side: if i % 2 == 0 { 'B' } else { 'S' },
                    }));
                }
            }
            Schema::Mbp10 => {
                for i in 0..500 {
                    let ts = ts_start + (i as i64) * 12_000_000_000;
                    let dev = (i as f64).sin() * 5.0;
                    let mut levels = [BookLevel { bid_px: 0.0, ask_px: 0.0, bid_sz: 0, ask_sz: 0 }; 10];
                    for l in 0..10 {
                        let offset = (l as f64) * 0.25;
                        levels[l] = BookLevel {
                            bid_px: base_price + dev - 0.25 - offset,
                            ask_px: base_price + dev + 0.25 + offset,
                            bid_sz: 10 - l as u32,
                            ask_sz: 10 - l as u32,
                        };
                    }
                    mock_records.push(DbnRecord::Mbp10(Mbp10Msg {
                        ts_event: ts,
                        levels,
                    }));
                }
            }
            Schema::Mbo => {
                for i in 0..500 {
                    let ts = ts_start + (i as i64) * 12_000_000_000;
                    let dev = (i as f64).sin() * 5.0;
                    mock_records.push(DbnRecord::Mbo(MboMsg {
                        ts_event: ts,
                        order_id: 1000 + i as u64,
                        price: base_price + dev + (if i % 2 == 0 { -0.25 } else { 0.25 }),
                        size: 5,
                        action: 'A',
                        side: if i % 2 == 0 { 'B' } else { 'A' },
                    }));
                }
            }
        }

        // Cache the mock records
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = File::create(path)?;
        for rec in &mock_records {
            match rec {
                DbnRecord::Ohlcv(msg) => {
                    file.write_all(&[b'O'])?;
                    let payload = serde_json::to_vec(msg)?;
                    file.write_all(&(payload.len() as u32).to_le_bytes())?;
                    file.write_all(&payload)?;
                }
                DbnRecord::Trade(msg) => {
                    file.write_all(&[b'T'])?;
                    let payload = serde_json::to_vec(msg)?;
                    file.write_all(&(payload.len() as u32).to_le_bytes())?;
                    file.write_all(&payload)?;
                }
                DbnRecord::Mbp10(msg) => {
                    file.write_all(&[b'P'])?;
                    let payload = serde_json::to_vec(msg)?;
                    file.write_all(&(payload.len() as u32).to_le_bytes())?;
                    file.write_all(&payload)?;
                }
                DbnRecord::Mbo(msg) => {
                    file.write_all(&[b'M'])?;
                    let payload = serde_json::to_vec(msg)?;
                    file.write_all(&(payload.len() as u32).to_le_bytes())?;
                    file.write_all(&payload)?;
                }
            }
        }
        file.flush()?;

        Ok(mock_records)
    }
}

/// Convert parsed Databento records to standard bars.
pub fn reconstruct_bars(records: &[DbnRecord]) -> Vec<Bar> {
    let mut bars = Vec::new();
    let mut current_bar: Option<Bar> = None;
    let bar_interval_ns = 60_000_000_000; // 1-minute

    for rec in records {
        match rec {
            DbnRecord::Ohlcv(msg) => {
                bars.push(Bar {
                    ts: Ts::from_nanos(msg.ts_event),
                    duration_ns: bar_interval_ns,
                    open: Price::new(msg.open),
                    high: Price::new(msg.high),
                    low: Price::new(msg.low),
                    close: Price::new(msg.close),
                    volume: msg.volume,
                });
            }
            DbnRecord::Trade(msg) => {
                let bar_ts = (msg.ts_event / bar_interval_ns) * bar_interval_ns;
                if let Some(ref mut b) = current_bar {
                    if b.ts.nanos() == bar_ts {
                        b.high = Price::new(b.high.value().max(msg.price));
                        b.low = Price::new(b.low.value().min(msg.price));
                        b.close = Price::new(msg.price);
                        b.volume += msg.size as u64;
                    } else {
                        bars.push(*b);
                        current_bar = Some(Bar {
                            ts: Ts::from_nanos(bar_ts),
                            duration_ns: bar_interval_ns,
                            open: Price::new(msg.price),
                            high: Price::new(msg.price),
                            low: Price::new(msg.price),
                            close: Price::new(msg.price),
                            volume: msg.size as u64,
                        });
                    }
                } else {
                    current_bar = Some(Bar {
                        ts: Ts::from_nanos(bar_ts),
                        duration_ns: bar_interval_ns,
                        open: Price::new(msg.price),
                        high: Price::new(msg.price),
                        low: Price::new(msg.price),
                        close: Price::new(msg.price),
                        volume: msg.size as u64,
                    });
                }
            }
            _ => {} // Skip MBO/MBP-10 level conversions for pure OHLCV bar needs
        }
    }

    if let Some(b) = current_bar {
        bars.push(b);
    }
    bars
}
