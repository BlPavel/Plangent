//! Node-API entry point of the Plangent Rust modules.
//!
//! The addon exports one `Git` class. Every server consumer of the process uses
//! the same instance, so checkout and network locks are shared. The `git`
//! section owns the JavaScript conversion of the Git module's types; the
//! `bridge` module owns progress, cancellation and call identifiers.

#[macro_use]
extern crate napi_derive;

mod bridge;
mod git;

pub use git::GitModule;
