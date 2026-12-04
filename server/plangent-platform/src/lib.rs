//! Platform layer of the Plangent server.
//!
//! The crate owns domain-independent primitives shared by the Rust domain
//! modules: SQLite access and secret storage. It has no local Cargo package
//! dependencies; domain crates may depend on it, never the other way around.

#![forbid(unsafe_code)]

pub mod db;
pub mod secrets;
