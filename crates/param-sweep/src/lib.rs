//! Parameter sweep with parallel backtesting and heatmap output.
//!
//! This module provides utilities for running backtests across multiple
//! parameter combinations in parallel using rayon, and generating
//! heatmap visualizations of the results.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use backtester::{BacktestConfig, BacktestReport, Backtester};
use event_model::Bar;
use prop_rules::PropRules;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;
use strategy_api::Strategy;

/// A single parameter combination and its backtest result.
#[derive(Debug, Clone, Serialize)]
pub struct SweepResult {
    /// Parameter values for this run.
    pub params: HashMap<String, f64>,
    /// Backtest report.
    pub report: BacktestReport,
}

/// Parameter grid definition.
#[derive(Debug, Clone)]
pub struct ParamGrid {
    /// Parameter names and their value ranges.
    pub params: Vec<(String, Vec<f64>)>,
}

impl ParamGrid {
    /// Create a new parameter grid.
    pub fn new() -> Self {
        Self { params: Vec::new() }
    }

    /// Add a parameter with its possible values.
    pub fn add(mut self, name: impl Into<String>, values: Vec<f64>) -> Self {
        self.params.push((name.into(), values));
        self
    }

    /// Generate all parameter combinations (Cartesian product).
    pub fn combinations(&self) -> Vec<HashMap<String, f64>> {
        if self.params.is_empty() {
            return vec![HashMap::new()];
        }

        let mut result = vec![HashMap::new()];
        for (name, values) in &self.params {
            let mut new_result = Vec::with_capacity(result.len() * values.len());
            for combo in &result {
                for val in values {
                    let mut new_combo = combo.clone();
                    new_combo.insert(name.clone(), *val);
                    new_result.push(new_combo);
                }
            }
            result = new_result;
        }
        result
    }
}

impl Default for ParamGrid {
    fn default() -> Self {
        Self::new()
    }
}

/// Configuration for a parameter sweep.
#[derive(Debug, Clone)]
pub struct SweepConfig<F> {
    /// Parameter grid to sweep over.
    pub grid: ParamGrid,
    /// Backtest configuration template.
    pub backtest_cfg: BacktestConfig,
    /// Prop rules template.
    pub rules: PropRules,
    /// Strategy factory function (takes params, returns strategy).
    pub strategy_factory: F,
    /// Bars to use for all backtests.
    pub bars: Vec<Bar>,
}

/// Run a parameter sweep with parallel execution.
pub fn run_sweep<S: Strategy + Send + 'static, F: Fn(&HashMap<String, f64>) -> Option<S> + Sync + Send>(
    config: SweepConfig<F>,
) -> Vec<SweepResult> {
    let combinations = config.grid.combinations();
    
    // Clone bars for each thread (cheap since we're cloning Vec<Bar>)
    let bars = config.bars;
    
    combinations
        .into_par_iter()
        .filter_map(|params| {
            let strategy = (config.strategy_factory)(&params)?;
            let backtester = Backtester::new(
                config.backtest_cfg.clone(),
                strategy,
                config.rules.clone(),
            );
            let report = backtester.run(bars.clone());
            
            Some(SweepResult {
                params,
                report,
            })
        })
        .collect()
}

/// Generate heatmap data from sweep results.
///
/// Returns a 2D grid of values suitable for visualization.
pub fn generate_heatmap(
    results: &[SweepResult],
    x_param: &str,
    y_param: &str,
    metric: &str,
) -> HeatmapData {
    // Extract unique x and y values
    let mut x_values: Vec<f64> = results
        .iter()
        .map(|r| r.params.get(x_param).copied().unwrap_or(0.0))
        .collect();
    x_values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    x_values.dedup();
    
    let mut y_values: Vec<f64> = results
        .iter()
        .map(|r| r.params.get(y_param).copied().unwrap_or(0.0))
        .collect();
    y_values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    y_values.dedup();
    
    // Build the grid
    let mut grid = vec![vec![0.0f64; x_values.len()]; y_values.len()];
    
    for result in results {
        let x = result.params.get(x_param).copied().unwrap_or(0.0);
        let y = result.params.get(y_param).copied().unwrap_or(0.0);
        
        let x_idx = x_values.iter().position(|&v| (v - x).abs() < 1e-9).unwrap();
        let y_idx = y_values.iter().position(|&v| (v - y).abs() < 1e-9).unwrap();
        
        let value = extract_metric(&result.report, metric);
        grid[y_idx][x_idx] = value;
    }
    
    HeatmapData {
        x_param: x_param.to_string(),
        y_param: y_param.to_string(),
        metric: metric.to_string(),
        x_values,
        y_values,
        grid,
    }
}

/// Extract a metric from a backtest report.
fn extract_metric(report: &BacktestReport, metric: &str) -> f64 {
    match metric {
        "final_equity" => report.final_equity,
        "realized_pnl" => report.realized_pnl,
        "max_drawdown" => report.max_drawdown,
        "peak_equity" => report.peak_equity,
        "bars" => report.bars as f64,
        "intents" => report.intents as f64,
        "fills" => report.fills as f64,
        "contracts_traded" => report.contracts_traded as f64,
        "prop_violations" => report.prop_violations as f64,
        _ => 0.0,
    }
}

/// Heatmap data structure.
#[derive(Debug, Clone, Serialize)]
pub struct HeatmapData {
    /// X-axis parameter name.
    pub x_param: String,
    /// Y-axis parameter name.
    pub y_param: String,
    /// Metric being visualized.
    pub metric: String,
    /// X-axis values.
    pub x_values: Vec<f64>,
    /// Y-axis values.
    pub y_values: Vec<f64>,
    /// 2D grid of metric values (y_values.len() x x_values.len()).
    pub grid: Vec<Vec<f64>>,
}

impl HeatmapData {
    /// Convert to CSV format for easy plotting.
    pub fn to_csv(&self) -> String {
        let mut csv = String::new();
        
        // Header
        csv.push_str(&format!("{},{}", self.x_param, self.y_param));
        csv.push_str(&format!(",{}\n", self.metric));
        
        // Data
        for (y_idx, &y_val) in self.y_values.iter().enumerate() {
            for (x_idx, &x_val) in self.x_values.iter().enumerate() {
                let value = self.grid[y_idx][x_idx];
                csv.push_str(&format!("{},{},{}\n", x_val, y_val, value));
            }
        }
        
        csv
    }
    
    /// Find the best (highest) parameter combination.
    pub fn find_best(&self) -> (f64, f64, f64) {
        let mut best_x = 0.0;
        let mut best_y = 0.0;
        let mut best_value = f64::NEG_INFINITY;
        
        for (y_idx, &y_val) in self.y_values.iter().enumerate() {
            for (x_idx, &x_val) in self.x_values.iter().enumerate() {
                let value = self.grid[y_idx][x_idx];
                if value > best_value {
                    best_value = value;
                    best_x = x_val;
                    best_y = y_val;
                }
            }
        }
        
        (best_x, best_y, best_value)
    }
}

impl fmt::Display for HeatmapData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Heatmap: {} vs {} ({})", self.x_param, self.y_param, self.metric)?;
        writeln!(f, "X values: {:?}", self.x_values)?;
        writeln!(f, "Y values: {:?}", self.y_values)?;
        let (best_x, best_y, best_val) = self.find_best();
        writeln!(f, "Best: {}={}, {}={}, value={}", self.x_param, best_x, self.y_param, best_y, best_val)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::InstrumentMeta;
    use strategy_api::{Strategy, StrategyCtx};
    
    struct DummyStrategy {
        id: core_types::StrategyId,
    }
    
    impl Strategy for DummyStrategy {
        fn id(&self) -> &core_types::StrategyId {
            &self.id
        }
        
        fn on_start(&mut self, _meta: &InstrumentMeta) {}
        
        fn on_bar(&mut self, _ctx: &StrategyCtx, _bar: &Bar, _out: &mut Vec<event_model::OrderIntent>) {}
        
        fn on_position_update(&mut self, _evt: &event_model::PositionUpdateEvt) {}
    }
    
    #[test]
    fn param_grid_combinations() {
        let grid = ParamGrid::new()
            .add("fast", vec![5.0, 10.0, 15.0])
            .add("slow", vec![20.0, 30.0]);
        
        let combos = grid.combinations();
        assert_eq!(combos.len(), 6); // 3 x 2
    }
    
    #[test]
    fn heatmap_generation() {
        let results = vec![
            SweepResult {
                params: {
                    let mut map = HashMap::new();
                    map.insert("x".to_string(), 1.0);
                    map.insert("y".to_string(), 2.0);
                    map
                },
                report: BacktestReport {
                    final_equity: 100.0,
                    ..Default::default()
                },
            },
            SweepResult {
                params: {
                    let mut map = HashMap::new();
                    map.insert("x".to_string(), 1.0);
                    map.insert("y".to_string(), 3.0);
                    map
                },
                report: BacktestReport {
                    final_equity: 200.0,
                    ..Default::default()
                },
            },
        ];
        
        let heatmap = generate_heatmap(&results, "x", "y", "final_equity");
        assert_eq!(heatmap.x_values.len(), 1);
        assert_eq!(heatmap.y_values.len(), 2);
    }
}
