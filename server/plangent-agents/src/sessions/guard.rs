//! Runtime coordination for agent catalog/proxy mutations.
//!
//! `acquire_agent_mutation_guard` rejects a mutation when the agent has active
//! runtime work and otherwise locks new launches/probes while the caller
//! updates settings or deletes the agent.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::models::{AgentsError, AgentsResult};

/// Runtime activity that refuses an agent mutation with HTTP 409.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MutationBlockers {
    /// An active turn is running.
    pub active_turn: bool,
    /// A session is being started/loaded.
    pub starting: bool,
    /// The ACP session is loading.
    pub loading: bool,
    /// A probe is currently running for the agent.
    pub probing: bool,
    /// A session has queued prompts.
    pub queued_prompts: bool,
    /// A permission or filesystem authorization is pending.
    pub pending_permissions: bool,
}

impl MutationBlockers {
    /// Whether any runtime work prevents the mutation.
    pub fn blocks_mutation(self) -> bool {
        self.active_turn
            || self.starting
            || self.loading
            || self.probing
            || self.queued_prompts
            || self.pending_permissions
    }
}

/// Validates the blockers and maps them to the conflict error surfaced to the
/// settings domain (HTTP 409).
pub fn validate_agent_mutation(blockers: MutationBlockers) -> AgentsResult<()> {
    if blockers.probing
        && !blockers.active_turn
        && !blockers.starting
        && !blockers.loading
        && !blockers.queued_prompts
        && !blockers.pending_permissions
    {
        return Err(AgentsError::conflict(
            "Дождитесь окончания проверки или изменения настроек агента",
        ));
    }
    if blockers.blocks_mutation() {
        return Err(AgentsError::conflict(
            "Дождитесь окончания работы агента перед изменением настроек или удалением",
        ));
    }
    Ok(())
}

#[derive(Debug, Default)]
struct GuardInner {
    changing: Mutex<HashSet<String>>,
    probing: Mutex<HashMap<String, usize>>,
}

/// Shared state tracking changing and probing agents.
#[derive(Debug, Default)]
pub struct AgentMutationGuardState {
    inner: Arc<GuardInner>,
}

/// RAII guard returned by `acquire_agent_mutation_guard`.
///
/// Dropping it unlocks launches and probes for the agent.
#[derive(Debug)]
pub struct AgentMutationGuard {
    state: Arc<AgentMutationGuardState>,
    agent_id: String,
}

impl AgentMutationGuard {
    /// Agent locked by this guard.
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// Releases the mutation lock explicitly (same as dropping the guard).
    pub fn release(self) {}
}

impl Drop for AgentMutationGuard {
    fn drop(&mut self) {
        self.state.release_changing(&self.agent_id);
    }
}

/// RAII token for one active probe; dropping it decrements the probe count.
#[derive(Debug)]
pub struct ProbeGuard {
    state: Arc<AgentMutationGuardState>,
    agent_id: String,
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        let mut probing = self
            .state
            .inner
            .probing
            .lock()
            .expect("probing agents mutex");
        if let Some(count) = probing.get_mut(&self.agent_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                probing.remove(&self.agent_id);
            }
        }
    }
}

impl AgentMutationGuardState {
    /// Creates an empty guard state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether launches/probes of the agent are currently locked.
    pub fn is_changing(&self, agent_id: &str) -> bool {
        self.inner
            .changing
            .lock()
            .expect("changing agents mutex")
            .contains(agent_id)
    }

    /// Whether a probe is currently running for the agent.
    pub fn is_probing(&self, agent_id: &str) -> bool {
        self.inner
            .probing
            .lock()
            .expect("probing agents mutex")
            .get(agent_id)
            .is_some_and(|count| *count > 0)
    }

    /// Registers a probe unless the agent is being changed.
    pub fn begin_probe(self: &Arc<Self>, agent_id: &str) -> AgentsResult<ProbeGuard> {
        if self.is_changing(agent_id) {
            return Err(AgentsError::conflict(
                "Настройки прокси агента изменяются. Повторите запрос.",
            ));
        }
        let mut probing = self.inner.probing.lock().expect("probing agents mutex");
        *probing.entry(agent_id.to_string()).or_insert(0) += 1;
        Ok(ProbeGuard {
            state: Arc::clone(self),
            agent_id: agent_id.to_string(),
        })
    }

    /// Acquires the exclusive mutation lock after validating blockers.
    pub fn acquire(
        self: &Arc<Self>,
        agent_id: &str,
        blockers: MutationBlockers,
    ) -> AgentsResult<AgentMutationGuard> {
        if self.is_changing(agent_id) {
            return Err(AgentsError::conflict(
                "Дождитесь окончания проверки или изменения настроек агента",
            ));
        }
        validate_agent_mutation(blockers)?;
        let mut changing = self.inner.changing.lock().expect("changing agents mutex");
        if changing.contains(agent_id) {
            return Err(AgentsError::conflict(
                "Дождитесь окончания проверки или изменения настроек агента",
            ));
        }
        let probing = self
            .inner
            .probing
            .lock()
            .expect("probing agents mutex")
            .get(agent_id)
            .copied()
            .unwrap_or(0)
            > 0;
        if probing {
            return Err(AgentsError::conflict(
                "Дождитесь окончания проверки или изменения настроек агента",
            ));
        }
        changing.insert(agent_id.to_string());
        Ok(AgentMutationGuard {
            state: Arc::clone(self),
            agent_id: agent_id.to_string(),
        })
    }

    fn release_changing(&self, agent_id: &str) {
        self.inner
            .changing
            .lock()
            .expect("changing agents mutex")
            .remove(agent_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_active_runtime_activity_conflicts_with_mutation() {
        for blockers in [
            MutationBlockers {
                active_turn: true,
                ..MutationBlockers::default()
            },
            MutationBlockers {
                starting: true,
                ..MutationBlockers::default()
            },
            MutationBlockers {
                loading: true,
                ..MutationBlockers::default()
            },
            MutationBlockers {
                probing: true,
                ..MutationBlockers::default()
            },
            MutationBlockers {
                queued_prompts: true,
                ..MutationBlockers::default()
            },
            MutationBlockers {
                pending_permissions: true,
                ..MutationBlockers::default()
            },
        ] {
            let error = validate_agent_mutation(blockers).expect_err("conflict");
            assert_eq!(error.code(), "conflict");
            assert_eq!(error.status(), 409);
        }
        validate_agent_mutation(MutationBlockers::default()).expect("idle allowed");
    }

    #[test]
    fn guard_locks_launches_and_probes_until_dropped() {
        let state = Arc::new(AgentMutationGuardState::new());
        let guard = state
            .acquire("agent-1", MutationBlockers::default())
            .expect("acquire guard");
        assert_eq!(guard.agent_id(), "agent-1");
        assert!(state.is_changing("agent-1"));
        assert_eq!(
            state
                .acquire("agent-1", MutationBlockers::default())
                .expect_err("second guard")
                .code(),
            "conflict"
        );
        assert_eq!(
            state
                .begin_probe("agent-1")
                .expect_err("probe while changing")
                .status(),
            409
        );
        drop(guard);
        assert!(!state.is_changing("agent-1"));
        let probe = state.begin_probe("agent-1").expect("probe");
        assert!(state.is_probing("agent-1"));
        let error = state
            .acquire("agent-1", MutationBlockers::default())
            .expect_err("mutation during probe");
        assert_eq!(error.code(), "conflict");
        assert_eq!(error.status(), 409);
        drop(probe);
        assert!(!state.is_probing("agent-1"));
        state
            .acquire("agent-1", MutationBlockers::default())
            .expect("allowed after probe");
    }

    #[test]
    fn guard_does_not_lock_other_agents() {
        let state = Arc::new(AgentMutationGuardState::new());
        let _guard = state
            .acquire("agent-1", MutationBlockers::default())
            .expect("guard");
        assert!(!state.is_changing("agent-2"));
        let _ = state.begin_probe("agent-2").expect("probe other");
        state
            .acquire("agent-2", MutationBlockers::default())
            .expect("other agent unaffected");
    }
}
