//! Data types, errors and serialization contracts of the agents domain.

mod dto;
mod error;
mod session;

pub use self::dto::{
    AcpOptionsRecord, AgentCliStatus, AgentInstallSpec, AgentLimits, AgentProxyCheck,
    AgentRuntimeConfig, AgentUpdateResult, FollowUpDirective, FollowUpQuery, LiveSessionInfo,
    OneShotRequest, ProxyCheckTarget, SessionIdlePolicy, TurnLaunchContext, UpstreamProxyConfig,
};
pub use self::error::{AgentsError, AgentsResult};
pub use self::session::{
    AgentSessionRecord, CreateSessionInput, FsAuthDecision, FsAuthRequest, FsOperation,
    PermissionAuthRequest, PermissionAuthResponse, QueuedPromptRecord, SessionEventRecord,
    SessionPatch, StreamingSnapshot, TurnOutcome, TurnSignal,
};
