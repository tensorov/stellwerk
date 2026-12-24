//! E2 measurement pipeline: statistics, benchmark adapters, token budget
//! ledger, pilot harness, and paper report rendering.

pub mod adapters;
pub mod budget;
pub mod harness;
pub mod scheduler;
pub mod stats;
#[cfg(test)]
mod stats_tests;
