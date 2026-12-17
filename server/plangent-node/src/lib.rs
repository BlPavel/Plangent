//! Node-API entry point of the Plangent Rust modules.
//!
//! The addon exports one `Git`, one `Terminals`, one `Integrations`, one
//! `Files`, one `NativeCommands`, one `NativeRuntime`, one `NativeSettings` and
//! one `NativeProjects` class. Every server consumer of the process uses the
//! same instances, so Git locks, terminal state, command slots and logs, the
//! shared SQLite connection, the secret vault and file watchers are shared.
//! The `commands`, `git`, `terminals`, `integrations`, `files`, `settings` and
//! `projects` sections own the JavaScript conversion of their module's types;
//! the `runtime` section owns the shared database/vault lifecycle and the
//! cross-domain composition; the `bridge` module owns typed errors, call
//! results, progress and cancellation.

#[macro_use]
extern crate napi_derive;

mod bridge;
mod commands;
mod files;
mod git;
mod integrations;
mod projects;
mod runtime;
mod settings;
mod terminals;

pub use commands::CommandsModule;
pub use files::{FilesModule, NativeWatchEvent};
pub use git::GitModule;
pub use integrations::IntegrationsModule;
pub use projects::ProjectsModule;
pub use runtime::NativeRuntime;
pub use settings::SettingsModule;
pub use terminals::{NativeTerminalEvent, TerminalsModule};
