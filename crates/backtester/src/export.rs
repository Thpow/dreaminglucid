use crate::BacktestReport;
use csv::Writer;
use serde::Serialize;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

#[derive(Serialize)]
struct TradeCsvRow {
    entry_ts_ns: i64,
    exit_ts_ns: i64,
    symbol: String,
    side: String,
    qty: i64,
    entry_price: f64,
    exit_price: f64,
    realized_pnl: f64,
    mfe: f64,
    mae: f64,
    bars_held: u32,
}

/// Export the trades list to a CSV file.
pub fn export_trades_csv(report: &BacktestReport, path: impl AsRef<Path>) -> Result<(), std::io::Error> {
    let file = File::create(path)?;
    let mut writer = Writer::from_writer(BufWriter::new(file));

    for trade in &report.trades {
        writer.serialize(TradeCsvRow {
            entry_ts_ns: trade.entry_ts_ns,
            exit_ts_ns: trade.exit_ts_ns,
            symbol: trade.symbol.clone(),
            side: if trade.side_sign > 0 { "BUY".to_string() } else { "SELL".to_string() },
            qty: trade.qty,
            entry_price: trade.entry_price,
            exit_price: trade.exit_price,
            realized_pnl: trade.pnl,
            mfe: trade.mfe,
            mae: trade.mae,
            bars_held: trade.bars_held,
        })?;
    }
    writer.flush()?;
    Ok(())
}

#[derive(Serialize)]
struct EquityCsvRow {
    ts: i64,
    equity: f64,
    drawdown_dollars: f64,
}

/// Export the equity curve to a CSV file.
pub fn export_equity_curve_csv(report: &BacktestReport, path: impl AsRef<Path>) -> Result<(), std::io::Error> {
    let file = File::create(path)?;
    let mut writer = Writer::from_writer(BufWriter::new(file));

    let mut peak = f64::NEG_INFINITY;
    for &(ts, eq) in &report.equity_curve {
        if eq > peak {
            peak = eq;
        }
        let dd = if peak > 0.0 { peak - eq } else { 0.0 };
        writer.serialize(EquityCsvRow {
            ts,
            equity: eq,
            drawdown_dollars: dd,
        })?;
    }
    writer.flush()?;
    Ok(())
}

#[derive(Serialize)]
struct SignalQualityCsvRow {
    ts: i64,
    regime: String,
    vol_state: String,
    trend_state: String,
    session: String,
    atr_percentile: f64,
    adx: f64,
}

/// Export the signal log to a CSV file.
/// Note: Real signal quality metrics are handled by `tp dump-signals`.
/// This exports basic strategy intent events if collected.
pub fn export_signal_log_csv(report: &BacktestReport, path: impl AsRef<Path>) -> Result<(), std::io::Error> {
    let file = File::create(path)?;
    let mut writer = Writer::from_writer(BufWriter::new(file));

    // Basic export of regimes matched to the equity curve timestamps
    for (i, regime) in report.regimes.iter().enumerate() {
        let ts = report.equity_curve.get(i).map(|(t, _)| *t).unwrap_or(0);
        writer.serialize(SignalQualityCsvRow {
            ts,
            regime: format!("{:?}", regime.regime),
            vol_state: format!("{:?}", regime.vol_state),
            trend_state: format!("{:?}", regime.trend_state),
            session: format!("{:?}", regime.session),
            atr_percentile: regime.atr_percentile,
            adx: regime.adx,
        })?;
    }
    
    writer.flush()?;
    Ok(())
}
