//! Standalone local orchestration daemon exposing WebSocket and MCP HTTP gateways.

pub mod auth;
pub mod mcp;
pub mod run;
pub mod server;
pub mod ws;

pub use run::{DaemonArgs, run};
