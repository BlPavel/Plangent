//! ACP transport domain: NDJSON JSON-RPC 2.0 client, multi-session adapter
//! pool, isolated options probe and one-shot launches.

pub mod client;
pub mod launch;
pub mod one_shot;
pub mod pool;
pub mod probe;
pub mod process;
pub mod protocol;

pub use client::{connect_streams, AdapterConnection, CallbackFuture, ConnectionCallbacks};
pub use launch::{launch_command_for, launch_signature, launch_signature_for, LaunchEnv};
pub use one_shot::OneShotService;
pub use pool::{
    launch_key, supports_shared_process, AdapterCallbacks, AdapterLease, AdapterPool, Launch,
};
pub use probe::ProbeService;
pub use process::{
    build_command, executable_name, find_executable, is_command_available, run_captured,
    spawn_piped, spawn_stderr_collector, terminate_process, CapturedOutput,
};
pub use protocol::{methods, parse_message, IncomingMessage, NdjsonDecoder, PROTOCOL_VERSION};
