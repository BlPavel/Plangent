//! Cross-domain agent catalog mutations, runtime coordination and file sync.

use std::sync::Arc;

use plangent_agents::models::UpstreamProxyConfig;
use plangent_agents::Agents;
use plangent_platform::secrets::SecretVault;
use plangent_projects::Projects;
use plangent_settings::models::{AgentInput, AgentPatch, AgentRecord, SavedAgentProxy};
use plangent_settings::{unchecked, Settings};
use serde_json::Value;

use crate::error::{WorkflowError, WorkflowResult};
use crate::instructions::{layout_descriptor, ExcludeSyncWarning, InstructionWorkflows};

fn restore_patch(record: &AgentRecord) -> AgentPatch {
    AgentPatch {
        name: Some(record.name.clone()),
        acp_command: Some(record.acp_command.clone()),
        acp_args: Some(record.acp_args.clone()),
        env: Some(record.env.clone()),
        use_proxy: Some(record.use_proxy),
        command: Some(record.command.clone()),
        update_command: Some(record.update_command.clone()),
        layout_profile: Some(record.layout_profile.clone()),
        model: Some(record.model.clone()),
        reasoning_effort: Some(record.reasoning_effort.clone()),
        active: Some(record.active),
    }
}

fn log_warnings(warnings: &[ExcludeSyncWarning]) {
    for warning in warnings {
        eprintln!(
            "[library] failed to update .git/info/exclude in {}: {}",
            warning.repo_root.display(),
            warning.message
        );
    }
}

/// Agent catalog mutations coordinated with runtime and instructions.
pub struct AgentWorkflows {
    settings: Arc<Settings>,
    agents: Arc<Agents>,
    projects: Arc<Projects>,
    instructions: Arc<InstructionWorkflows>,
}

impl AgentWorkflows {
    /// Builds the workflow over the shared L1 facades and L3 instructions.
    pub fn new(
        settings: Arc<Settings>,
        agents: Arc<Agents>,
        projects: Arc<Projects>,
        instructions: Arc<InstructionWorkflows>,
    ) -> Self {
        Self {
            settings,
            agents,
            projects,
            instructions,
        }
    }

    /// Creates an agent and resynchronizes instruction files. The agent row is
    /// already committed, so a projection failure is logged and the created
    /// agent is still returned.
    pub async fn create_agent(&self, input: AgentInput) -> WorkflowResult<AgentRecord> {
        let (record, plan) = {
            let _guard = self.instructions.lock_write();
            let record = self.settings.create_agent(input)?;
            let plan = match self.instructions.sync_all_projection_locked() {
                Ok(plan) => Some(plan),
                Err(error) => {
                    eprintln!(
                        "[library] failed to sync instructions after creating agent {}: {error}",
                        record.id
                    );
                    None
                }
            };
            (record, plan)
        };
        if let Some(plan) = plan {
            let warnings = self.instructions.sync_all_excludes_for_plan(plan).await;
            log_warnings(&warnings);
        }
        Ok(record)
    }

    /// Coordinates an agent update with the runtime and instruction files.
    /// A failed layout transfer restores the previous catalog record so a
    /// retry repeats cleanup and synchronization.
    pub async fn update_agent(
        &self,
        id: &str,
        patch: AgentPatch,
    ) -> WorkflowResult<Option<AgentRecord>> {
        let Some(initial) = self.settings.get_agent(id)? else {
            return Ok(None);
        };
        let use_proxy_changed = patch
            .use_proxy
            .is_some_and(|use_proxy| use_proxy != initial.use_proxy);
        let _mutation_guard = if use_proxy_changed {
            Some(self.agents.prepare_agent_mutation(id).await?)
        } else {
            None
        };
        let (updated, plan) = {
            let _guard = self.instructions.lock_write();
            let Some(before) = self.settings.get_agent(id)? else {
                return Ok(None);
            };
            let before_layout = layout_descriptor(&before);
            let Some(outcome) = unchecked::update_agent(&self.settings, id, &patch)? else {
                return Ok(None);
            };
            let updated = outcome.agent;
            let layout_changed = before.layout_profile != updated.layout_profile;
            let active_changed = before.active != updated.active;
            let deactivated = before.active && !updated.active;
            let name_changed = before.name != updated.name;
            let migration: WorkflowResult<Option<crate::instructions::SyncAllPlan>> = (|| {
                if layout_changed || deactivated {
                    self.instructions
                        .cleanup_agent_layout_locked(&before_layout)?;
                }
                if layout_changed || active_changed || name_changed {
                    Ok(Some(self.instructions.sync_all_projection_locked()?))
                } else {
                    Ok(None)
                }
            })(
            );
            match migration {
                Ok(plan) => {
                    self.agents.on_agent_updated(
                        id,
                        outcome.connection_changed,
                        outcome.install_changed,
                    )?;
                    (updated, plan)
                }
                Err(error) => {
                    if let Err(rollback_error) =
                        unchecked::update_agent(&self.settings, id, &restore_patch(&before))
                    {
                        return Err(WorkflowError::Internal {
                            message: format!(
                                "{error}; failed to restore agent after instruction sync failure: {rollback_error}"
                            ),
                        });
                    }
                    if let Err(restore_error) = self.instructions.sync_all_projection_locked() {
                        eprintln!(
                            "[library] failed to restore agent layout after update failure for {id}: {restore_error}"
                        );
                    }
                    return Err(error);
                }
            }
        };
        if let Some(plan) = plan {
            let warnings = self.instructions.sync_all_excludes_for_plan(plan).await;
            log_warnings(&warnings);
        }
        Ok(Some(updated))
    }

    /// Soft-deletes an agent, clears project defaults, cleans its layout and
    /// marks deletion finished only after files and excludes are updated.
    pub async fn delete_agent(&self, id: &str) -> WorkflowResult<bool> {
        let exists =
            self.settings.get_agent(id)?.is_some() || self.settings.pending_deletion(id)?.is_some();
        if !exists {
            return Ok(false);
        }
        let _mutation_guard = self.agents.prepare_agent_mutation(id).await?;
        let plan = {
            let _guard = self.instructions.lock_write();
            let Some(deleted) = unchecked::soft_delete_agent(&self.settings, id)? else {
                return Ok(false);
            };
            self.projects.clear_default_agent(id)?;
            self.agents.on_agent_deleted(id, &deleted.display_name)?;
            let layout = layout_descriptor(&deleted.agent);
            self.instructions.cleanup_agent_layout_locked(&layout)?;
            self.instructions.sync_all_projection_locked()?
        };
        let warnings = self.instructions.sync_all_excludes_for_plan(plan).await;
        if !warnings.is_empty() {
            let messages = warnings
                .iter()
                .map(|warning| format!("{}: {}", warning.repo_root.display(), warning.message))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(WorkflowError::Internal {
                message: format!("Failed to update .git/info/exclude: {messages}"),
            });
        }
        unchecked::finish_agent_deletion(&self.settings, id)?;
        Ok(true)
    }

    /// Saves proxy settings and synchronously reconfigures the agent gateway.
    pub fn save_agent_proxy(
        &self,
        input: &Value,
        vault: Option<&dyn SecretVault>,
    ) -> WorkflowResult<SavedAgentProxy> {
        let saved = unchecked::save_agent_proxy(&self.settings, input, vault)?;
        let upstream = saved
            .connection
            .as_ref()
            .map(|connection| UpstreamProxyConfig {
                url: connection.url.clone(),
                username: connection.username.clone(),
                password: connection.password.clone(),
                ca_cert_pem: connection.ca.clone(),
            });
        self.agents.on_proxy_config_changed(upstream)?;
        Ok(saved)
    }
}
