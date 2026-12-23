//! Loopback daemon protocol substrate.
//!
//! This crate owns the client-facing boundary. The terminal client never gets
//! a provider, engine, or journal handle; it receives snapshots and ordered
//! frames through this service. The foreground engine actor will be attached to
//! the same session registry in the next runtime slice.

mod actor;
mod catalog;
mod config;
mod connection;
mod daemon;
mod diagnostics;
pub(crate) mod objective;
mod presets;
pub mod provider_routes;
mod sign_in;
mod vault;
mod wire;

pub use config::DaemonConfig;
pub use daemon::Daemon;
