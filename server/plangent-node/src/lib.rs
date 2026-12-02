//! Node-API entry point of the Plangent Rust modules.
//!
//! The addon exports one `Git` class and one `Terminals` class. Every server
//! consumer of the process uses the same instances, so Git locks and terminal
//! state are shared. The `git` and `terminals` sections own the JavaScript
//! conversion of their module's types; the `bridge` module owns typed errors,
//! call results, progress and cancellation.

#[macro_use]
extern crate napi_derive;

mod bridge;
mod git;
mod terminals;

pub use git::GitModule;
pub use terminals::{NativeTerminalEvent, TerminalsModule};
