//! Agent selection types.

use serde::{Deserialize, Serialize};

/// Role whose configured agent should be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentPurpose {
    /// Commits and merge requests.
    Git,
    /// Code review with the developer.
    Review,
    /// Code fixes that execute review remarks.
    Fixer,
    /// Merge/rebase conflicts.
    Conflict,
    /// Stuck queue step supervision.
    Orchestrator,
    /// Queue step execution.
    Queue,
}

impl AgentPurpose {
    /// Settings field suffix of the role (`git`, `review`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Review => "review",
            Self::Fixer => "fixer",
            Self::Conflict => "conflict",
            Self::Orchestrator => "orchestrator",
            Self::Queue => "queue",
        }
    }
}

/// Parameters of an agent choice.
///
/// Explicit choices take precedence over saved choices, purpose settings and
/// project defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentChoiceInput {
    /// Choice made for the current operation; empty strings are ignored.
    pub explicit: Option<String>,
    /// Choice saved on the owning task or session; empty strings are ignored.
    pub saved: Option<String>,
    /// Role whose configured agent should be used.
    pub purpose: Option<AgentPurpose>,
}

/// Explicit agent, model and reasoning override of one operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExplicitAgentOverride {
    /// Agent chosen for this operation.
    pub agent_id: Option<String>,
    /// Model chosen for this operation; an empty string keeps an empty model.
    pub model: Option<String>,
    /// Reasoning effort chosen for this operation.
    pub effort: Option<String>,
}

/// Resolved agent, model and reasoning effort.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentChoice {
    /// Agent identifier; empty when nothing is configured.
    pub agent_id: String,
    /// Model configured for the role, when the role agent was chosen.
    pub model: String,
    /// Reasoning effort configured for the role, when the role agent was chosen.
    pub effort: String,
}
