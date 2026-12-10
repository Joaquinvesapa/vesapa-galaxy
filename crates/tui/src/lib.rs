//! Standalone terminal client for `orchestrator-daemon` (Phase 2).
//!
//! The TUI is a thin view over the daemon's WebSocket protocol: it holds no
//! orchestration state of its own.

pub mod app;
pub mod ask;
pub mod attach;
pub mod chat;
pub mod client;
pub mod composer;
pub mod config;
pub mod highlight;
mod launch;
pub mod link;
pub mod markdown;
pub mod terminal;
pub mod ui;
pub mod usage;

pub use launch::{TuiArgs, run};
