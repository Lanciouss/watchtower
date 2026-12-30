//! Watchtower: a local-first, single-binary Rust terminal watchtower for Linux hosts.

pub mod actions;
pub mod activity;
pub mod art;
pub mod baseline;
pub mod collector;
pub mod compose;
pub mod config;
#[cfg(test)]
mod fixture;
pub mod http;
pub mod logic;
pub mod logs;
pub mod model;
pub mod render;
pub mod report;
pub mod server;
pub mod tui;
pub mod util;

/// Crate version, printed by `watchtower --version` and the local API.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
