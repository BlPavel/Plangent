//! Agent catalog CRUD, validation and single-domain mutations.

use plangent_platform::db::sqlite::SqliteTransaction;

use crate::models::{
    duplicate_agent_name_error, AgentInput, AgentPatch, AgentRecord, AgentUpdateOutcome,
    DeletedAgentRecord, SettingsResult,
};
use crate::repositories::AgentsRepository;

/// Lists non-deleted agents, optionally only active ones.
pub fn list_agents(
    repo: &dyn AgentsRepository,
    active_only: bool,
) -> SettingsResult<Vec<AgentRecord>> {
    repo.list(active_only)
}

/// Lists non-deleted agents inside an active transaction.
pub fn list_agents_in_tx(
    repo: &dyn AgentsRepository,
    tx: &SqliteTransaction<'_>,
    active_only: bool,
) -> SettingsResult<Vec<AgentRecord>> {
    repo.list_in_tx(tx, active_only)
}

/// Lists every agent row, including soft-deleted records.
pub fn list_all_agents(repo: &dyn AgentsRepository) -> SettingsResult<Vec<AgentRecord>> {
    repo.list_all_including_deleted()
}

/// Lists every agent row including soft-deleted records inside an active
/// transaction.
pub fn list_all_agents_in_tx(
    repo: &dyn AgentsRepository,
    tx: &SqliteTransaction<'_>,
) -> SettingsResult<Vec<AgentRecord>> {
    repo.list_all_including_deleted_in_tx(tx)
}

/// Reads one non-deleted agent.
pub fn get_agent(repo: &dyn AgentsRepository, id: &str) -> SettingsResult<Option<AgentRecord>> {
    repo.get(id)
}

/// Reads one non-deleted agent inside an active transaction.
pub fn get_agent_in_tx(
    repo: &dyn AgentsRepository,
    tx: &SqliteTransaction<'_>,
    id: &str,
) -> SettingsResult<Option<AgentRecord>> {
    repo.get_in_tx(tx, id)
}

fn ensure_unique_name(
    repo: &dyn AgentsRepository,
    name: &str,
    except_id: Option<&str>,
) -> SettingsResult<()> {
    let agents = repo.list(false)?;
    if agents
        .iter()
        .any(|agent| agent.name == name && Some(agent.id.as_str()) != except_id)
    {
        return Err(duplicate_agent_name_error());
    }
    Ok(())
}

/// Validates and inserts a new agent.
pub fn create_agent(repo: &dyn AgentsRepository, input: AgentInput) -> SettingsResult<AgentRecord> {
    input.validate()?;
    ensure_unique_name(repo, &input.name, None)?;
    repo.create(&input)
}

fn outcome(current: AgentRecord, updated: AgentRecord) -> AgentUpdateOutcome {
    let connection_changed = current.acp_command != updated.acp_command
        || current.acp_args != updated.acp_args
        || current.env != updated.env
        || current.use_proxy != updated.use_proxy;
    let install_changed =
        current.command != updated.command || current.update_command != updated.update_command;
    AgentUpdateOutcome {
        agent: updated,
        connection_changed,
        install_changed,
    }
}

/// Validates and updates an agent, returning the updated record and the
/// connection/install change flags for Level 3 workflows.
pub fn update_agent(
    repo: &dyn AgentsRepository,
    id: &str,
    patch: AgentPatch,
) -> SettingsResult<Option<AgentUpdateOutcome>> {
    let Some(current) = repo.get(id)? else {
        return Ok(None);
    };
    patch.validate()?;
    if let Some(name) = &patch.name {
        if name != &current.name {
            ensure_unique_name(repo, name, Some(id))?;
        }
    }
    let Some(updated) = repo.update(id, &patch)? else {
        return Ok(None);
    };
    Ok(Some(outcome(current, updated)))
}

/// Validates and updates an agent inside an active transaction.
pub fn update_agent_in_tx(
    repo: &dyn AgentsRepository,
    tx: &SqliteTransaction<'_>,
    id: &str,
    patch: AgentPatch,
) -> SettingsResult<Option<AgentUpdateOutcome>> {
    let Some(current) = repo.get_in_tx(tx, id)? else {
        return Ok(None);
    };
    patch.validate()?;
    if let Some(name) = &patch.name {
        if name != &current.name {
            let agents = repo.list_in_tx(tx, false)?;
            if agents
                .iter()
                .any(|agent| agent.name == *name && agent.id != id)
            {
                return Err(duplicate_agent_name_error());
            }
        }
    }
    let Some(updated) = repo.update_in_tx(tx, id, &patch)? else {
        return Ok(None);
    };
    Ok(Some(outcome(current, updated)))
}

fn deleted_display_name(name: &str, id: &str) -> String {
    let suffix = format!(" [deleted:{id}]");
    name.strip_suffix(&suffix).unwrap_or(name).to_string()
}

/// Soft-deletes an agent (or returns an already soft-deleted pending record so
/// a repeated delete can resume cleanup).
pub fn soft_delete_agent(
    repo: &dyn AgentsRepository,
    id: &str,
) -> SettingsResult<Option<DeletedAgentRecord>> {
    if let Some(record) = repo.soft_delete(id)? {
        let display_name = deleted_display_name(&record.name, id);
        return Ok(Some(DeletedAgentRecord {
            agent: record,
            display_name,
        }));
    }
    if repo.pending_deletion(id)?.is_some() {
        if let Some(record) = repo
            .list_all_including_deleted()?
            .into_iter()
            .find(|record| record.id == id)
        {
            let display_name = deleted_display_name(&record.name, id);
            return Ok(Some(DeletedAgentRecord {
                agent: record,
                display_name,
            }));
        }
    }
    Ok(None)
}

/// Marks deletion cleanup as finished (`deletion_cleaned = 1`).
pub fn finish_agent_deletion(repo: &dyn AgentsRepository, id: &str) -> SettingsResult<()> {
    repo.finish_deletion(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{LayoutProfile, LayoutSlot, SettingsError};
    use crate::test_support::memory_agents_repository;
    use std::collections::BTreeMap;

    fn input(name: &str) -> AgentInput {
        AgentInput {
            name: name.to_string(),
            acp_command: "npx".to_string(),
            acp_args: vec!["--yes".to_string(), "adapter".to_string()],
            env: BTreeMap::from([("KEY".to_string(), "value".to_string())]),
            use_proxy: false,
            command: "agent".to_string(),
            update_command: "npm install -g agent".to_string(),
            layout_profile: None,
            model: "model".to_string(),
            reasoning_effort: "high".to_string(),
            active: None,
        }
    }

    #[test]
    fn creates_lists_gets_and_updates_agents() {
        let repo = memory_agents_repository();
        let created = create_agent(repo.as_ref(), input("Claude")).expect("create");
        assert!(!created.id.is_empty());
        assert_eq!(created.name, "Claude");
        assert_eq!(
            get_agent(repo.as_ref(), &created.id).expect("get"),
            Some(created.clone())
        );
        assert_eq!(
            list_agents(repo.as_ref(), true).expect("active"),
            vec![created.clone()]
        );
        assert_eq!(
            list_all_agents(repo.as_ref()).expect("all"),
            vec![created.clone()]
        );
        assert_eq!(get_agent(repo.as_ref(), "missing").expect("missing"), None);

        let updated = update_agent(
            repo.as_ref(),
            &created.id,
            AgentPatch {
                model: Some("other".to_string()),
                active: Some(false),
                ..AgentPatch::default()
            },
        )
        .expect("update")
        .unwrap();
        assert_eq!(updated.agent.model, "other");
        assert!(!updated.agent.active);
        assert!(!updated.connection_changed);
        assert!(!updated.install_changed);
        assert!(list_agents(repo.as_ref(), true).unwrap().is_empty());
    }

    #[test]
    fn create_validates_name_command_and_layout() {
        let repo = memory_agents_repository();
        let mut empty_name = input(" ");
        assert!(matches!(
            create_agent(repo.as_ref(), empty_name.clone()).unwrap_err(),
            SettingsError::Validation { .. }
        ));
        empty_name.name = "Valid".to_string();
        empty_name.acp_command = String::new();
        let error = create_agent(repo.as_ref(), empty_name).unwrap_err();
        assert_eq!(error.to_string(), "Укажите команду ACP-адаптера");

        let mut invalid_layout = input("Layout");
        invalid_layout.layout_profile = Some(LayoutProfile {
            skills: Some(LayoutSlot {
                dir: "../outside".to_string(),
                global: "~/.skills".to_string(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            commands: None,
            main: None,
        });
        assert!(matches!(
            create_agent(repo.as_ref(), invalid_layout).unwrap_err(),
            SettingsError::Validation { .. }
        ));
    }

    #[test]
    fn duplicate_names_are_rejected_and_released_after_soft_delete() {
        let repo = memory_agents_repository();
        let first = create_agent(repo.as_ref(), input("Same")).expect("first");
        let error = create_agent(repo.as_ref(), input("Same")).unwrap_err();
        assert_eq!(error.to_string(), "Агент с таким названием уже есть");

        let deleted = soft_delete_agent(repo.as_ref(), &first.id)
            .expect("soft delete")
            .expect("deleted");
        assert_eq!(deleted.display_name, "Same");
        assert_eq!(deleted.agent.name, format!("Same [deleted:{}]", first.id));
        assert!(!deleted.agent.active);
        assert_eq!(get_agent(repo.as_ref(), &first.id).unwrap(), None);
        let replacement = create_agent(repo.as_ref(), input("Same")).expect("replacement");
        assert_ne!(replacement.id, first.id);
    }

    #[test]
    fn pending_deleted_agent_is_returned_again_until_finished() {
        let repo = memory_agents_repository();
        let agent = create_agent(repo.as_ref(), input("Pending")).expect("create");
        soft_delete_agent(repo.as_ref(), &agent.id)
            .expect("delete")
            .expect("record");
        let repeated = soft_delete_agent(repo.as_ref(), &agent.id)
            .expect("repeat")
            .expect("pending record");
        assert_eq!(repeated.display_name, "Pending");
        finish_agent_deletion(repo.as_ref(), &agent.id).expect("finish");
        assert!(soft_delete_agent(repo.as_ref(), &agent.id)
            .expect("finished")
            .is_none());
    }

    #[test]
    fn update_reports_install_and_connection_flags() {
        let repo = memory_agents_repository();
        let agent = create_agent(repo.as_ref(), input("Flags")).expect("create");
        let updated = update_agent(
            repo.as_ref(),
            &agent.id,
            AgentPatch {
                command: Some("new-cli".to_string()),
                ..AgentPatch::default()
            },
        )
        .expect("update")
        .unwrap();
        assert!(!updated.connection_changed);
        assert!(updated.install_changed);
        assert_eq!(
            update_agent(repo.as_ref(), "missing", AgentPatch::default()).unwrap(),
            None
        );
    }
}
