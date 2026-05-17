//! Historical market-data ingestion.
//!
//! At MVP scope we provide:
//!
//! 1. A CSV bar reader (`CsvBarSource`).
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
use rand::Rng;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde::Deserialize;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

/// Iterator-based market-data source. Implementors must yield events in
/// non-decreasing timestamp order — this is an invariant the replay engine
/// depends on for determinism.
pub trait BarSource: Iterator<Item = Bar> + Send {}
impl<T: Iterator<Item = Bar> + Send> BarSource for T {}

/// CSV row layout for `CsvBarSource`.
#[derive(Debug, Deserialize)]
struct CsvBarRow {
    /// Closing timestamp, nanoseconds since Unix epoch.
    ts_ns: i64,
    /// Bar duration, nanoseconds.
    duration_ns: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: u64,
}

/// CSV bar reader. Headers must match the field names of `CsvBarRow`.
pub struct CsvBarSource {
    reader: csv::DeserializeRecordsIntoIter<BufReader<File>, CsvBarRow>,
}

impl CsvBarSource {
    /// Open `path` for reading.
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let rdr = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(BufReader::new(file));
        Ok(Self {
            reader: rdr.into_deserialize::<CsvBarRow>(),
        })
    }
}

impl Iterator for CsvBarSource {
    type Item = Bar;

    fn next(&mut self) -> Option<Self::Item> {
        let row = self.reader.next()?.ok()?;
        Some(Bar {
            ts: Ts::from_nanos(row.ts_ns),
            duration_ns: row.duration_ns,
            open: Price::new(row.open),
            high: Price::new(row.high),
            low: Price::new(row.low),
            close: Price::new(row.close),
            volume: row.volume,
        })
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
