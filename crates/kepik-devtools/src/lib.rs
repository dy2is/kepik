//! Development and evidence tooling for the Kepik repository.
//!
//! Separate from the product CLI: nothing here is a shipped product surface,
//! nothing here can approve, waive, sign or promote a gate, and nothing here
//! reads live user state. Every tool takes explicit operator inputs and refuses
//! fail-closed.

pub mod support;

pub mod chat_check;
pub mod fixture_scan;
pub mod fixture_scan_contract;
pub mod model_evidence;
pub mod pty_bench;
pub mod r1_lab;
