//! Standalone terminal client for `orchestrator-daemon` (Phase 2).
//!
//! The TUI is a thin view over the daemon's WebSocket protocol: it holds no
//! orchestration state of its own.

pub mod app;
pub mod client;
pub mod config;
pub mod ui;
