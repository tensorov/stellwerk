//! Output truncation: a long response does not fit into the context, but becomes a hash
//! and the path to the artifact. 2k tokens per output — the cheapest by tokens and the most
//! expensive by money mechanism: the worker lives in a window ~43k. Outside goes
//! hash and path; the body of the output does not go outside.

use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use thiserror::Error;

/// Output threshold in tokens, above which the body is replaced by hash and path.
/// Overridden `STELLWERK_MAX_OUTPUT_TOKENS`.
pub const MAX_OUTPUT_TOKENS: u64 = 2048;

/// Environment variable with threshold.
const ENV_THRESHOLD: &str = "STELLWERK_MAX_OUTPUT_TOKENS";

/// What is returned to the context instead of the output body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shaped {
    /// What goes into the context: when truncated — the beginning of the output with the truncation marker.
    pub text: String,
    /// The body did not fit into the threshold and went into the artifact.
    pub truncated: bool,
    /// SHA-256 **full** output, hex in lowercase. According to the truncated text
    /// cannot be read: the link to the artifact would no longer match it.
    /// Filled always: hash is defined and for full output, an empty
    /// string would mean 'not counted' — states, hash does not have.
    pub sha256: String,
    /// Path to artifact with full body. `None` when `truncated = false`:
    /// Path to non-existent file — silent failure that will be revealed in a month.
    pub artifact_path: Option<PathBuf>,
}

/// What may prevent truncation.
///
/// `Config` separated from `Io` intentionally: unreadable threshold — config error, but
/// not disk failure, and silent rollback on 2048 quietly disabled the protection.
#[derive(Debug, Error)]
pub enum ShapeError {
    /// Artifact catalog is unavailable.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// Threshold from environment or token calibration is unreadable.
    #[error("config: {0}")]
    Config(String),
}

/// Truncate output or, if it fits in the threshold, return as is.
///
/// `tokens_per_byte` comes as an argument: calibration measured and lies in
/// `modules.toml`, section `[registry.calibration]`, key `tokens_per_byte`, next to —
/// `measured_at` with the measurement date. Hardcoded here would mean that the byte cost is
/// excluded, and the copy silently ages upon the next re-measurement.
pub fn shape(output: &str, tokens_per_byte: f64, dir: &Path) -> Result<Shaped, ShapeError> {
    // Calibration is not 'zero byte price', but the absence of calibration: with it
    // The budget would have been more than the output, and there would be nothing to cut.
    if !tokens_per_byte.is_finite() || tokens_per_byte <= 0.0 {
        return Err(ShapeError::Config(format!(
            "tokens_per_byte must be finite and positive, got {tokens_per_byte}"
        )));
    }
    let threshold = threshold()?;
    let sha256 = sha256_hex(output.as_bytes());
    let tokens = (output.len() as f64 * tokens_per_byte).round() as u64;

    if tokens <= threshold {
        // The body is within the threshold: no directory or file is created. `None`
        // Instead of a path — a path to a non-existent file cannot be distinguished from 'no file'.
        return Ok(Shaped {
            text: output.to_owned(),
            truncated: false,
            sha256,
            artifact_path: None,
        });
    }

    let artifact_path = write_artifact(dir, &sha256, output)?;
    let budget = (threshold as f64 / tokens_per_byte) as usize;
    let head = char_boundary_prefix(output, budget);
    let text = format!(
        "{head}\n\n[stellwerk: truncated, {tokens} tokens > {threshold}; full body: \
         sha256 {sha256} @ {path}]",
        path = artifact_path.display(),
    );
    Ok(Shaped {
        text,
        truncated: true,
        sha256,
        artifact_path: Some(artifact_path),
    })
}

/// Threshold from environment. Absence of variable — documented default;
/// Unreadable value — error, not rollback.
fn threshold() -> Result<u64, ShapeError> {
    match std::env::var(ENV_THRESHOLD) {
        Ok(raw) => raw
            .trim()
            .parse::<u64>()
            .map_err(|err| ShapeError::Config(format!("{ENV_THRESHOLD}={raw:?}: {err}"))),
        Err(std::env::VarError::NotPresent) => Ok(MAX_OUTPUT_TOKENS),
        Err(err) => Err(ShapeError::Config(format!("{ENV_THRESHOLD}: {err}"))),
    }
}

/// Prefix length no more than `budget` byte, truncated by character boundary: cut
/// In the middle of multi-byte UTF-8 cannot, bit corrupted output will be in context.
fn char_boundary_prefix(text: &str, budget: usize) -> &str {
    let mut cut = budget.min(text.len());
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    &text[..cut]
}

/// Full body by hash name: the same output will overwrite itself, not spawn
/// Duplicate catalog. Write to a temporary file and rename it - reader
/// Never see half-written artifact.
fn write_artifact(dir: &Path, sha256: &str, body: &str) -> Result<PathBuf, ShapeError> {
    let name = format!("{sha256}.txt");
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!(".{name}.tmp"));
    fs::write(&temp, body)?;
    let path = dir.join(name);
    fs::rename(&temp, &path)?;
    Ok(path)
}

/// Hex in lowercase — exactly what the artifact is named to ensure the match is made by eyes.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
