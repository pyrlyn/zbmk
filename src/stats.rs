//! Descriptive statistics over repeated runs: mean, sample standard deviation and
//! percentiles. Pure functions, kept apart so they are tested without running anything.

use schemars::JsonSchema;
use serde::Serialize;

/// Median.
pub const P50: f64 = 50.0;
/// 95th percentile.
pub const P95: f64 = 95.0;
/// 99th percentile.
pub const P99: f64 = 99.0;
const PERCENT: f64 = 100.0;

/// Summary of one metric over the measured runs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, JsonSchema)]
pub struct Summary {
    /// Number of values.
    pub n: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    /// Sample standard deviation (n - 1); 0 for a single value.
    pub stddev: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
}

/// Summarizes `values`; `None` when there are none.
pub fn summarize(values: &[f64]) -> Option<Summary> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let mean = sorted.iter().sum::<f64>() / n as f64;
    let stddev = if n > 1 {
        let squares: f64 = sorted.iter().map(|v| (v - mean).powi(2)).sum();
        (squares / (n - 1) as f64).sqrt()
    } else {
        0.0
    };
    Some(Summary {
        n,
        min: sorted[0],
        max: sorted[n - 1],
        mean,
        stddev,
        p50: percentile_sorted(&sorted, P50),
        p95: percentile_sorted(&sorted, P95),
        p99: percentile_sorted(&sorted, P99),
    })
}

/// Percentile `p` (0..=100) of ascending `sorted` values, interpolating linearly between the
/// two closest ranks (the method spreadsheets and NumPy use by default).
pub fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    match sorted.len() {
        0 => f64::NAN,
        1 => sorted[0],
        n => {
            let rank = (p / PERCENT).clamp(0.0, 1.0) * (n - 1) as f64;
            let low = rank.floor() as usize;
            let high = rank.ceil() as usize;
            let weight = rank - low as f64;
            sorted[low] + (sorted[high] - sorted[low]) * weight
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPSILON: f64 = 1e-9;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < EPSILON
    }

    #[test]
    fn empty_input_has_no_summary() {
        assert!(summarize(&[]).is_none());
    }

    #[test]
    fn single_value_has_zero_stddev_and_equal_percentiles() {
        let s = summarize(&[7.0]).unwrap();
        assert_eq!(
            (s.n, s.min, s.max, s.stddev, s.p50, s.p99),
            (1, 7.0, 7.0, 0.0, 7.0, 7.0)
        );
    }

    #[test]
    fn mean_and_sample_stddev_of_known_values() {
        // Classic example: mean 5, sample variance 32/7.
        let s = summarize(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]).unwrap();
        assert!(close(s.mean, 5.0));
        assert!(close(s.stddev, (32.0_f64 / 7.0).sqrt()));
    }

    #[test]
    fn percentiles_interpolate_between_ranks_regardless_of_input_order() {
        let s = summarize(&[4.0, 1.0, 3.0, 2.0, 5.0]).unwrap();
        assert!(close(s.p50, 3.0));
        assert!(close(s.p95, 4.8));
        assert!(close(s.p99, 4.96));
        assert_eq!((s.min, s.max), (1.0, 5.0));
    }

    #[test]
    fn percentile_bounds_are_min_and_max() {
        let sorted = [1.0, 2.0, 10.0];
        assert!(close(percentile_sorted(&sorted, 0.0), 1.0));
        assert!(close(percentile_sorted(&sorted, PERCENT), 10.0));
    }
}
