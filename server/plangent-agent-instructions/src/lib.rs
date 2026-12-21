//! Agent instruction layout synchronization for the Plangent server.
//!
//! Level 1 crate without database access that depends locally only on
//! `plangent-utils`. It projects `skill`, `command` and `main` instructions
//! according to each agent's layout profile (`SKILL.md` frontmatter, marker
//! sections with preserved line endings, cleanup of `plangent-*` files and the
//! `.git/info/exclude` block through the `GitExcludeUpdater` trait) and
//! prepares/restores temporary workspace overlays.

#![forbid(unsafe_code)]

pub mod api;
pub mod models;
pub mod syncer;
pub mod workspace_snapshot;

pub use api::AgentInstructions;
pub use models::{
    AgentInstructionsError, AgentInstructionsResult, AgentLayoutDescriptor, ExcludeBlockUpdate,
    FileBackupEntry, GitExcludeUpdater, InstructionExportItem, InstructionKind, InstructionScope,
    LayoutProfile, LayoutSlot, MainLayout, ProjectExcludeTarget,
};
