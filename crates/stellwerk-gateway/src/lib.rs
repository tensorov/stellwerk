#![forbid(unsafe_code)]
//! stellwerk-gateway: virtual MCP-server — decides what can, asks,
//! when needed, and writes a receipt.
//!
//! Depends on `stellwerk-core` and `stellwerk-store` by path. No new crates available;
//! `cargo add` prohibited.
//!
//! Decisions are made ONLY through contract predicates:
//! `RiskClass::required_level`, `PolicyLevel::permits`,
//! `DataClass::permits_model` (all implemented in M1).

pub mod gate;
pub mod mount;
pub mod permission;
pub mod receipt;
pub mod scrutiny;
pub mod session;
pub mod shaping;
