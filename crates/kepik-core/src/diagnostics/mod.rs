//! Local-only diagnostics surfaces.
//!
//! Everything under this module is pure text generation: it never opens a
//! socket, never reads a credential, and never submits anything on its own.
//! [`report`] turns a failed or stuck session into a redacted, GitHub-issue-
//! ready report plus a prefilled URL the user must open themselves.

pub mod report;
