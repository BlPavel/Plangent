//! Cross-domain workflows of the Plangent server.
//!
//! Level 3 crate that orchestrates Level 1 domains without a single God
//! facade. `InstructionWorkflows` owns SQLite transactions for instruction
//! mutations, projects them onto the filesystem through
//! `plangent-agent-instructions`, rolls back files together with the database
//! transaction and updates `.git/info/exclude` on a best-effort basis after
//! commit.

#![forbid(unsafe_code)]

pub mod agents;
pub mod assistant;
pub mod connections;
pub mod error;
pub mod instructions;
pub mod projects;

pub use agents::AgentWorkflows;
pub use assistant::{ApplySettingsProposalOutcome, AssistantWorkflows, SettingsChangedArea};
pub use connections::ConnectionWorkflows;
pub use error::{WorkflowError, WorkflowResult};
pub use instructions::{
    ApplyLibraryProposalOutcome, ExcludeSyncWarning, InstructionWorkflows, LibraryMutationResult,
    LibraryProposalAction, LibraryProposalApplyContext, LibraryProposalBridge,
    WorkspaceRootsLookup,
};
pub use plangent_agent_instructions::AgentLayoutDescriptor;
pub use projects::ProjectWorkflows;
