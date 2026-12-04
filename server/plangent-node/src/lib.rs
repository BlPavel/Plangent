//! Node-API entry point of the Plangent Rust modules.
//!
//! The addon exports one `Git`, one `Terminals` and one `Integrations` class.
//! Every server consumer of the process uses the same instances, so Git locks,
//! terminal state and the integrations database are shared. The `git`,
//! `terminals` and `integrations` sections own the JavaScript conversion of
//! their module's types; the `bridge` module owns typed errors, call results,
//! progress and cancellation.

#[macro_use]
extern crate napi_derive;

mod bridge;
mod git;
mod integrations;
mod terminals;

pub use git::GitModule;
pub use integrations::IntegrationsModule;
pub use terminals::{NativeTerminalEvent, TerminalsModule};
