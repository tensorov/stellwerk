//! Hand-rolled statistics for the measurement pipeline; no new crates.
//! Absent or invalid inputs are errors/options, never zero effect or a clean result.

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const ALPHA: f64 = 0.05;
pub const POWER: f64 = 0.8;
/// Reference effect size at which `REQUIRED_PAIRS_CONSTANT` is defined.
pub const REFERENCE_DELTA: f64 = 0.05;
/// Pre-registered minimum detectable paired difference.
pub const DELTA: f64 = 0.12;
pub const REQUIRED_PAIRS_CONSTANT: f64 = 3136.0;
pub const TOKENS_PER_SECOND: f64 = 60.0;
pub const MAX_HOURS_PER_ARM: f64 = 12.0;
pub const MAX_EPISODE_OUTPUT_TOKENS: u64 = 600;
pub const MAX_PREFIX_TOKENS: u64 = 2000;
pub const PARALLELISM: usize = 4;

#[derive(Debug, Error, PartialEq)]
pub enum StatsError {
    #[error("pi_d must be in (0, 1], got {0}")]
    InvalidPiD(f64),
    #[error("delta must be in (0, 1), got {0}")]
    InvalidDelta(f64),
    #[error("alpha must be in (0, 1), got {0}")]
    InvalidAlpha(f64),
    #[error("power must be in (0, 1), got {0}")]
    InvalidPower(f64),
    #[error("tokens per second must be positive, got {0}")]
    InvalidRate(f64),
    #[error("proportion numerator {successes} exceeds denominator {total}")]
    InvalidProportion { successes: u64, total: u64 },
    #[error("paired interval is undefined for an empty or degenerate table")]
    UndefinedPairedInterval,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ConfidenceInterval {
    pub low: f64,
    pub high: f64,
}

impl ConfidenceInterval {
    pub fn includes_zero(self) -> bool {
        self.low <= 0.0 && self.high >= 0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerPlan {
    pub n_pairs: u64,
    pub pi_d_micros: u64,
    pub delta_micros: u64,
}

/// Contracted paired design: `n_pairs = 3136 * pi_d * (0.05 / delta)^2`.
/// The constant 3136 is anchored at the 0.05 reference delta; the
/// pre-registered target is [`DELTA`] (currently 0.12).
pub fn required_pairs(pi_d: f64, delta: f64) -> Result<u64, StatsError> {
    if !(pi_d > 0.0 && pi_d <= 1.0) {
        return Err(StatsError::InvalidPiD(pi_d));
    }
    if !(delta > 0.0 && delta < 1.0) {
        return Err(StatsError::InvalidDelta(delta));
    }
    Ok((REQUIRED_PAIRS_CONSTANT * pi_d * (REFERENCE_DELTA / delta).powi(2)).ceil() as u64)
}

pub fn projected_hours(tokens: u64, tokens_per_second: f64) -> Result<f64, StatsError> {
    if !(tokens_per_second > 0.0 && tokens_per_second.is_finite()) {
        return Err(StatsError::InvalidRate(tokens_per_second));
    }
    Ok(tokens as f64 / tokens_per_second / 3600.0)
}

pub fn plan_hours(
    n_pairs: u64,
    tokens_per_pair: u64,
    tokens_per_second: f64,
) -> Result<f64, StatsError> {
    projected_hours(n_pairs.saturating_mul(tokens_per_pair), tokens_per_second)
}

pub fn z_alpha(alpha: f64) -> Result<f64, StatsError> {
    if !(alpha > 0.0 && alpha < 1.0) {
        return Err(StatsError::InvalidAlpha(alpha));
    }
    inverse_normal_cdf(1.0 - alpha / 2.0).ok_or(StatsError::InvalidAlpha(alpha))
}

pub fn z_power(power: f64) -> Result<f64, StatsError> {
    if !(power > 0.0 && power < 1.0) {
        return Err(StatsError::InvalidPower(power));
    }
    inverse_normal_cdf(power).ok_or(StatsError::InvalidPower(power))
}

pub fn wilson_interval(
    successes: u64,
    total: u64,
    alpha: f64,
) -> Result<ConfidenceInterval, StatsError> {
    if successes > total {
        return Err(StatsError::InvalidProportion { successes, total });
    }
    let z = z_alpha(alpha)?;
    if total == 0 {
        return Ok(ConfidenceInterval {
            low: 0.0,
            high: 1.0,
        });
    }
    let n = total as f64;
    let p = successes as f64 / n;
    let z2 = z * z;
    let denom = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / denom;
    let margin = z * ((p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt()) / denom;
    Ok(ConfidenceInterval {
        low: (center - margin).max(0.0),
        high: (center + margin).min(1.0),
    })
}

/// Newcombe Wilson interval for the difference of two independent proportions.
pub fn difference_interval(
    successes_a: u64,
    total_a: u64,
    successes_b: u64,
    total_b: u64,
    alpha: f64,
) -> Result<ConfidenceInterval, StatsError> {
    let a = wilson_interval(successes_a, total_a, alpha)?;
    let b = wilson_interval(successes_b, total_b, alpha)?;
    let pa = if total_a == 0 {
        0.0
    } else {
        successes_a as f64 / total_a as f64
    };
    let pb = if total_b == 0 {
        0.0
    } else {
        successes_b as f64 / total_b as f64
    };
    let diff = pa - pb;
    let low = diff - ((pa - a.low).powi(2) + (b.high - pb).powi(2)).sqrt();
    let high = diff + ((a.high - pa).powi(2) + (pb - b.low).powi(2)).sqrt();
    Ok(ConfidenceInterval {
        low: low.max(-1.0),
        high: high.min(1.0),
    })
}

/// Newcombe paired score interval (method 10) for `p1 - p2`.
///
/// The table is `a` both true, `b` left only, `c` right only, `d` neither.
/// Returns an error when the paired correlation is undefined (an empty
/// marginal), leaving the interval unclassified instead of fabricating one.
pub fn paired_difference_interval(
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    alpha: f64,
) -> Result<ConfidenceInterval, StatsError> {
    let total = a
        .checked_add(b)
        .and_then(|n| n.checked_add(c))
        .and_then(|n| n.checked_add(d))
        .ok_or(StatsError::UndefinedPairedInterval)?;
    if total == 0 {
        return Err(StatsError::UndefinedPairedInterval);
    }
    let n = total as f64;
    let p1 = (a + b) as f64 / n;
    let p2 = (a + c) as f64 / n;
    let l1u1 = wilson_interval(a + b, total, alpha)?;
    let l2u2 = wilson_interval(a + c, total, alpha)?;
    let denom = ((a + b) as f64 * (a + c) as f64 * (b + d) as f64 * (c + d) as f64).sqrt();
    if denom == 0.0 {
        return Err(StatsError::UndefinedPairedInterval);
    }
    let phi = (a as f64 * d as f64 - b as f64 * c as f64) / denom;
    let diff = p1 - p2;
    let lower_term = (p1 - l1u1.low).powi(2) - 2.0 * phi * (p1 - l1u1.low) * (l2u2.high - p2)
        + (l2u2.high - p2).powi(2);
    let upper_term = (l1u1.high - p1).powi(2) - 2.0 * phi * (l1u1.high - p1) * (p2 - l2u2.low)
        + (p2 - l2u2.low).powi(2);
    Ok(ConfidenceInterval {
        low: (diff - lower_term.max(0.0).sqrt()).max(-1.0),
        high: (diff + upper_term.max(0.0).sqrt()).min(1.0),
    })
}

pub fn mcnemar_p(b: u64, c: u64) -> f64 {
    let total = b + c;
    if total == 0 {
        return 1.0;
    }
    let k = b.min(c);
    let n = total as f64;
    let ln2 = std::f64::consts::LN_2;
    let mut log_term = -n * ln2;
    let mut log_sum = log_term;
    for j in 1..=k {
        log_term += ((total - j + 1) as f64 / j as f64).ln();
        let max = log_sum.max(log_term);
        log_sum = max + ((log_sum - max).exp() + (log_term - max).exp()).ln();
    }
    (2.0 * log_sum.exp()).min(1.0)
}

/// Normal CDF via Abramowitz-Stegun erf approximation (~7e-8 error).
pub fn normal_cdf(z: f64) -> f64 {
    0.5 * (1.0 + erf(z / std::f64::consts::SQRT_2))
}

fn erf(x: f64) -> f64 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let y = 1.0
        - (((((1.061_405_429 * t - 1.453_152_027) * t + 1.421_413_741) * t - 0.284_496_736) * t
            + 0.254_829_592)
            * t)
            * (-x * x).exp();
    sign * y
}

/// Inverse normal CDF: Winitzki seed plus Newton refinement using `normal_cdf`.
fn inverse_normal_cdf(p: f64) -> Option<f64> {
    if !(p > 0.0 && p < 1.0) {
        return None;
    }
    let sign = if p < 0.5 { -1.0 } else { 1.0 };
    let tail = p.min(1.0 - p);
    let a = 0.147;
    let ln = (4.0 * tail * (1.0 - tail)).ln();
    let t = 2.0 / (std::f64::consts::PI * a) + ln / 2.0;
    let seed = ((t * t - ln / a).sqrt() - t).sqrt();
    let mut z = sign * std::f64::consts::SQRT_2 * seed;
    for _ in 0..3 {
        let derivative = (-0.5 * z * z).exp() / (2.0 * std::f64::consts::PI).sqrt();
        if derivative <= 0.0 {
            break;
        }
        z -= (normal_cdf(z) - p) / derivative;
    }
    z.is_finite().then_some(z)
}
