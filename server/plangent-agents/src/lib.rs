//! Agent runtime engine for the Plangent server.
//!
//! Level 1 crate that depends locally on `plangent-platform`,
//! `plangent-settings`, `plangent-terminals` and `plangent-utils`. It owns the
//! loopback proxy gateway, the ACP client and adapter pool, session storage and
//! lifecycle, CLI/pinned adapter management and subscription limits. Modules
//! are connected incrementally: the session repository and proxy gateway, then
//! ACP/CLI/limits and finally the `Agents` facade.

#![forbid(unsafe_code)]

// The crate declares its dependencies ahead of the modules.
use plangent_platform as _;
use plangent_settings as _;
use plangent_terminals as _;
use plangent_utils as _;

pub mod acp;
pub mod api;
pub mod cli;
pub mod limits;
pub mod models;
pub mod proxy;
pub mod repositories;
pub mod sessions;
mod settings;
pub mod test_support;

#[cfg(test)]
mod test_fixture;

pub use api::{AgentMutationGuard, Agents, AgentsConfig, AgentsDependencies};

pub use models::{
    AcpOptionsRecord, AgentCliStatus, AgentInstallSpec, AgentLimits, AgentProxyCheck,
    AgentRuntimeConfig, AgentSessionRecord, AgentUpdateResult, AgentsError, AgentsResult,
    CreateSessionInput, FollowUpDirective, FollowUpQuery, FsAuthDecision, FsAuthRequest,
    FsOperation, LiveSessionInfo, OneShotRequest, PermissionAuthRequest, PermissionAuthResponse,
    ProxyCheckTarget, QueuedPromptRecord, SessionEventRecord, SessionIdlePolicy, SessionPatch,
    StreamingSnapshot, TurnLaunchContext, TurnOutcome, TurnSignal, UpstreamProxyConfig,
};
pub use proxy::{
    agent_cli_path, agent_env, check_agent_proxy, cli_bin_dirs, codex_proxy_config,
    connect_through_proxy, enforce_agent_proxy, resolved_agent_env, LocalCredentials, ProxyGateway,
    ResolvedAgentEnvRequest, DEFAULT_PROXY_CHECK_TARGETS, PROXY_UNAVAILABLE_MESSAGE,
};
pub use repositories::{AgentSessionsRepository, ReviewSessionCleaner, SessionHostCallbacks};
