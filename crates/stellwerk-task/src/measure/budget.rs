//! Token/time budget ledger.
//!
//! Every model call appends `{tokens_in, tokens_out, prefill_ms, decode_ms}`
//! to a JSON-lines ledger. The ledger contains counts and timings only, never
//! prompts, completions, nonces, or credentials. Forecasts are computed in
//! tokens divided by `S` tokens/s, not in wall-clock guesses.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::stats::{projected_hours, MAX_HOURS_PER_ARM, TOKENS_PER_SECOND};

pub const BUDGET_LEDGER_ENV: &str = "STELLWERK_BUDGET_LEDGER";
pub const DEFAULT_LEDGER_RELATIVE: &str = ".stellwerk/budget-ledger.jsonl";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetEntry {
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub prefill_ms: f64,
    pub decode_ms: f64,
}

impl BudgetEntry {
    pub fn total_tokens(&self) -> u64 {
        self.tokens_in.saturating_add(self.tokens_out)
    }
}

#[derive(Debug, Error)]
pub enum BudgetError {
    #[error("budget ledger io error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("budget ledger line {line} is not valid JSON: {message}")]
    MalformedLine { line: usize, message: String },
    #[error("budget forecast for one arm is {hours:.2}h, above the {limit:.2}h stop valve")]
    StopValve { hours: f64, limit: f64 },
    #[error("run token budget of {limit} tokens exceeded: {tokens} tokens")]
    TokenBudget { tokens: u64, limit: u64 },
    #[error("tokens per second must be positive, got {0}")]
    InvalidRate(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct BudgetLedger {
    path: Option<PathBuf>,
    entries: Vec<BudgetEntry>,
}

impl BudgetLedger {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            entries: Vec::new(),
        }
    }

    pub fn open(path: impl Into<PathBuf>) -> Result<Self, BudgetError> {
        let path = path.into();
        let mut entries = Vec::new();
        match fs::read_to_string(&path) {
            Ok(raw) => {
                for (index, line) in raw.lines().enumerate() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let entry: BudgetEntry =
                        serde_json::from_str(line).map_err(|err| BudgetError::MalformedLine {
                            line: index + 1,
                            message: err.to_string(),
                        })?;
                    entries.push(entry);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(BudgetError::Io {
                    path: path.clone(),
                    source,
                });
            }
        }
        Ok(Self {
            path: Some(path),
            entries,
        })
    }

    pub fn open_default() -> Result<Self, BudgetError> {
        let path = std::env::var_os(BUDGET_LEDGER_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_LEDGER_RELATIVE));
        Self::open(path)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn entries(&self) -> &[BudgetEntry] {
        &self.entries
    }

    pub fn record(&mut self, entry: BudgetEntry) -> Result<(), BudgetError> {
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|source| BudgetError::Io {
                        path: parent.to_path_buf(),
                        source,
                    })?;
                }
            }
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|source| BudgetError::Io {
                    path: path.clone(),
                    source,
                })?;
            let line = serde_json::to_string(&entry).map_err(|err| BudgetError::Io {
                path: path.clone(),
                source: std::io::Error::other(err),
            })?;
            writeln!(file, "{line}").map_err(|source| BudgetError::Io {
                path: path.clone(),
                source,
            })?;
        }
        self.entries.push(entry);
        Ok(())
    }

    pub fn summary(&self) -> BudgetSummary {
        let mut summary = BudgetSummary::default();
        for entry in &self.entries {
            summary.calls = summary.calls.saturating_add(1);
            summary.tokens_in = summary.tokens_in.saturating_add(entry.tokens_in);
            summary.tokens_out = summary.tokens_out.saturating_add(entry.tokens_out);
            summary.prefill_ms += entry.prefill_ms;
            summary.decode_ms += entry.decode_ms;
        }
        summary.total_tokens = summary.tokens_in.saturating_add(summary.tokens_out);
        summary.projected_hours = summary.total_tokens as f64 / TOKENS_PER_SECOND / 3600.0;
        summary
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BudgetSummary {
    pub calls: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub total_tokens: u64,
    pub prefill_ms: f64,
    pub decode_ms: f64,
    pub projected_hours: f64,
}

impl BudgetSummary {
    pub fn render(&self) -> String {
        format!(
            "calls={} tokens_in={} tokens_out={} prefill_ms={:.1} decode_ms={:.1} total_tokens={} forecast_hours={:.3} S={}",
            self.calls,
            self.tokens_in,
            self.tokens_out,
            self.prefill_ms,
            self.decode_ms,
            self.total_tokens,
            self.projected_hours,
            TOKENS_PER_SECOND
        )
    }

    /// Stop valve before a run starts. `tokens_per_arm` is the projected token
    /// total for one arm, not wall-clock time.
    pub fn check_stop_valve(
        &self,
        tokens_per_arm: u64,
        tokens_per_second: f64,
    ) -> Result<f64, BudgetError> {
        let hours = projected_hours(tokens_per_arm, tokens_per_second)
            .map_err(|_| BudgetError::InvalidRate(tokens_per_second))?;
        if hours > MAX_HOURS_PER_ARM {
            return Err(BudgetError::StopValve {
                hours,
                limit: MAX_HOURS_PER_ARM,
            });
        }
        Ok(hours)
    }
}

/// Convenience helper for model backends: append one call's accounting record.
pub fn record_model_call(
    ledger: &mut BudgetLedger,
    tokens_in: u64,
    tokens_out: u64,
    prefill_ms: f64,
    decode_ms: f64,
) -> Result<(), BudgetError> {
    ledger.record(BudgetEntry {
        tokens_in,
        tokens_out,
        prefill_ms,
        decode_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_serializes_exact_four_field_contract() {
        let entry = BudgetEntry {
            tokens_in: 120,
            tokens_out: 30,
            prefill_ms: 12.5,
            decode_ms: 4.0,
        };
        let json = serde_json::to_string(&entry).expect("serialize");
        assert_eq!(
            json,
            r#"{"tokens_in":120,"tokens_out":30,"prefill_ms":12.5,"decode_ms":4.0}"#
        );
    }

    #[test]
    fn summary_sums_tokens_and_timings() {
        let mut ledger = BudgetLedger::in_memory();
        record_model_call(&mut ledger, 100, 20, 10.0, 5.0).expect("record");
        record_model_call(&mut ledger, 40, 10, 2.0, 1.0).expect("record");
        let summary = ledger.summary();
        assert_eq!(summary.calls, 2);
        assert_eq!(summary.tokens_in, 140);
        assert_eq!(summary.tokens_out, 30);
        assert_eq!(summary.prefill_ms, 12.0);
        assert_eq!(summary.decode_ms, 6.0);
    }

    #[test]
    fn stop_valve_refuses_more_than_twelve_hours_in_tokens() {
        let summary = BudgetSummary::default();
        // 12h * 3600 * 60 tok/s = 2_592_000 tokens.
        assert!(summary.check_stop_valve(2_592_000, 60.0).is_ok());
        assert!(matches!(
            summary.check_stop_valve(2_592_001, 60.0),
            Err(BudgetError::StopValve { .. })
        ));
    }

    #[test]
    fn round_trip_jsonl_ledger() {
        let path = std::env::temp_dir().join(format!(
            "stellwerk-budget-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_nanos())
        ));
        let mut ledger = BudgetLedger::open(&path).expect("open");
        record_model_call(&mut ledger, 5, 6, 1.0, 1.0).expect("record");
        let loaded = BudgetLedger::open(&path).expect("reload");
        assert_eq!(loaded.entries().len(), 1);
        let _ = fs::remove_file(&path);
    }
}
