//! Agent catalog CRUD, validation and runtime coordination.

use crate::models::{
    duplicate_agent_name_error, AgentInput, AgentPatch, AgentRecord, SettingsResult,
};
use crate::repositories::{AgentRuntimeGuard, AgentsRepository, ProjectAgentCleaner};

/// Lists non-deleted agents, optionally only active ones.
pub fn list_agents(
    repo: &dyn AgentsRepository,
    active_only: bool,
) -> SettingsResult<Vec<AgentRecord>> {
    repo.list(active_only)
}

/// Lists every agent row, including soft-deleted records.
pub fn list_all_agents(repo: &dyn AgentsRepository) -> SettingsResult<Vec<AgentRecord>> {
    repo.list_all_including_deleted()
}

/// Reads one non-deleted agent.
pub fn get_agent(repo: &dyn AgentsRepository, id: &str) -> SettingsResult<Option<AgentRecord>> {
    repo.get(id)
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

/// Validates and updates an agent.
///
/// Changing `use_proxy` acquires [`AgentRuntimeGuard::prepare_agent_mutation`]
/// and is rejected with `Conflict` while the agent is busy. Changing any other
/// field never blocks an active turn, but notifies
/// [`AgentRuntimeGuard::on_agent_updated`] with the connection/install change
/// flags.
pub async fn update_agent(
    repo: &dyn AgentsRepository,
    guard: &dyn AgentRuntimeGuard,
    id: &str,
    patch: AgentPatch,
) -> SettingsResult<Option<AgentRecord>> {
    let Some(current) = repo.get(id)? else {
        return Ok(None);
    };
    patch.validate()?;
    if let Some(name) = &patch.name {
        if name != &current.name {
            ensure_unique_name(repo, name, Some(id))?;
        }
    }

    let use_proxy_changed = patch
        .use_proxy
        .is_some_and(|use_proxy| use_proxy != current.use_proxy);
    let _mutation_guard = if use_proxy_changed {
        Some(guard.prepare_agent_mutation(id).await?)
    } else {
        None
    };

    let Some(updated) = repo.update(id, &patch)? else {
        return Ok(None);
    };
    let connection_changed = current.acp_command != updated.acp_command
        || current.acp_args != updated.acp_args
        || current.env != updated.env
        || current.use_proxy != updated.use_proxy;
    let install_changed =
        current.command != updated.command || current.update_command != updated.update_command;
    guard.on_agent_updated(id, connection_changed, install_changed)?;
    Ok(Some(updated))
}

/// Coordinates soft-deletion with the runtime guard, project defaults and
/// session history cleanup.
pub async fn delete_agent(
    repo: &dyn AgentsRepository,
    guard: &dyn AgentRuntimeGuard,
    cleaner: &dyn ProjectAgentCleaner,
    id: &str,
) -> SettingsResult<bool> {
    if repo.get(id)?.is_none() && repo.pending_deletion(id)?.is_none() {
        return Ok(false);
    }
    let _mutation_guard = guard.prepare_agent_mutation(id).await?;
    let deleted = match repo.soft_delete(id)? {
        Some(deleted) => Some(deleted.name),
        None => repo.pending_deletion(id)?,
    };
    let Some(deleted) = deleted else {
        return Ok(false);
    };
    let suffix = format!(" [deleted:{id}]");
    let display_name = deleted.strip_suffix(&suffix).unwrap_or(&deleted);
    cleaner.clear_default_agent(id)?;
    guard.on_agent_deleted(id, display_name)?;
    repo.finish_deletion(id)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{LayoutProfile, LayoutSlot, SettingsError};
    use crate::test_support::{
        memory_agents_repository, MockAgentRuntimeGuard, MockProjectAgentCleaner,
    };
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

    fn context() -> (
        std::sync::Arc<crate::test_support::MemoryAgentsRepository>,
        std::sync::Arc<MockAgentRuntimeGuard>,
        std::sync::Arc<MockProjectAgentCleaner>,
    ) {
        (
            memory_agents_repository(),
            std::sync::Arc::new(MockAgentRuntimeGuard::new()),
            std::sync::Arc::new(MockProjectAgentCleaner::new()),
        )
    }

    #[test]
    fn creates_lists_gets_and_updates_agents() {
        let (repo, _, _) = context();
        let created = create_agent(repo.as_ref(), input("Claude")).expect("create");
        assert!(!created.id.is_empty());
        assert_eq!(created.name, "Claude");
        assert_eq!(created.acp_command, "npx");
        assert_eq!(created.acp_args, vec!["--yes", "adapter"]);
        assert_eq!(created.env.get("KEY").map(String::as_str), Some("value"));
        assert!(!created.use_proxy);
        assert!(created.active);
        assert!(!created.created_at.is_empty());

        assert_eq!(
            get_agent(repo.as_ref(), &created.id).expect("get"),
            Some(created.clone())
        );
        assert_eq!(
            list_agents(repo.as_ref(), false).expect("list"),
            vec![created.clone()]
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

        let patch = AgentPatch {
            model: Some("other".to_string()),
            active: Some(false),
            ..AgentPatch::default()
        };
        let updated = repo.update(&created.id, &patch).expect("update").unwrap();
        assert_eq!(updated.model, "other");
        assert!(!updated.active);
        assert_eq!(list_agents(repo.as_ref(), false).unwrap().len(), 1);
        assert!(list_agents(repo.as_ref(), true).unwrap().is_empty());
    }

    #[test]
    fn create_validates_name_command_and_layout() {
        let (repo, _, _) = context();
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
        assert!(list_agents(repo.as_ref(), false).unwrap().is_empty());
    }

    #[test]
    fn duplicate_names_are_rejected_and_released_after_soft_delete() {
        let (repo, _, _) = context();
        let first = create_agent(repo.as_ref(), input("Same")).expect("first");
        let error = create_agent(repo.as_ref(), input("Same")).unwrap_err();
        assert!(matches!(error, SettingsError::Validation { .. }));
        assert_eq!(error.to_string(), "Агент с таким названием уже есть");

        let second = create_agent(repo.as_ref(), input("Second")).expect("second");
        let rename = AgentPatch {
            name: Some("Same".to_string()),
            ..AgentPatch::default()
        };
        let error = repo.update(&second.id, &rename).unwrap_err();
        assert!(matches!(error, SettingsError::Validation { .. }));

        let deleted = repo.soft_delete(&first.id).expect("soft delete").unwrap();
        assert_eq!(deleted.name, format!("Same [deleted:{}]", first.id));
        assert!(!deleted.active);
        assert_eq!(get_agent(repo.as_ref(), &first.id).unwrap(), None);
        assert!(!list_agents(repo.as_ref(), false)
            .unwrap()
            .iter()
            .any(|agent| agent.id == first.id));
        let all = list_all_agents(repo.as_ref()).unwrap();
        assert!(all.iter().any(|agent| {
            agent.id == first.id && agent.name == format!("Same [deleted:{}]", first.id)
        }));

        let replacement = create_agent(repo.as_ref(), input("Same")).expect("replacement");
        assert_ne!(replacement.id, first.id);
        assert_eq!(replacement.name, "Same");
        assert_eq!(
            repo.update(&first.id, &AgentPatch::default()).unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn delete_agent_coordinates_guard_cleaner_and_history() {
        let (repo, guard, cleaner) = context();
        let agent = create_agent(repo.as_ref(), input("Delete me")).expect("create");

        assert!(
            delete_agent(repo.as_ref(), guard.as_ref(), cleaner.as_ref(), &agent.id)
                .await
                .expect("delete")
        );
        assert_eq!(guard.prepare_calls(), vec![agent.id.clone()]);
        assert_eq!(
            guard.deleted_calls(),
            vec![(agent.id.clone(), "Delete me".to_string())]
        );
        assert_eq!(cleaner.cleared_agents(), vec![agent.id.clone()]);
        assert_eq!(get_agent(repo.as_ref(), &agent.id).unwrap(), None);
        let all = list_all_agents(repo.as_ref()).unwrap();
        let deleted = all.iter().find(|item| item.id == agent.id).unwrap();
        assert!(!deleted.active);
        assert_eq!(deleted.name, format!("Delete me [deleted:{}]", agent.id));

        assert!(
            !delete_agent(repo.as_ref(), guard.as_ref(), cleaner.as_ref(), &agent.id)
                .await
                .expect("second delete")
        );
        assert_eq!(guard.prepare_calls().len(), 1);
        assert_eq!(guard.deleted_calls().len(), 1);
        assert_eq!(cleaner.cleared_agents().len(), 1);
        assert!(
            !delete_agent(repo.as_ref(), guard.as_ref(), cleaner.as_ref(), "missing")
                .await
                .expect("missing")
        );
        assert_eq!(guard.prepare_calls().len(), 1);
    }

    #[tokio::test]
    async fn delete_agent_refuses_busy_agent_with_conflict() {
        let (repo, guard, cleaner) = context();
        let agent = create_agent(repo.as_ref(), input("Busy")).expect("create");
        guard.mark_busy(&agent.id);
        let error = delete_agent(repo.as_ref(), guard.as_ref(), cleaner.as_ref(), &agent.id)
            .await
            .unwrap_err();
        assert!(matches!(error, SettingsError::Conflict { .. }));
        assert_eq!(error.code(), "conflict");
        assert_eq!(error.status(), 409);
        assert!(get_agent(repo.as_ref(), &agent.id).unwrap().is_some());
        assert!(guard.deleted_calls().is_empty());
        assert!(cleaner.cleared_agents().is_empty());
    }

    #[tokio::test]
    async fn update_use_proxy_guards_busy_agents_and_notifies_changes() {
        let (repo, guard, _) = context();
        let agent = create_agent(repo.as_ref(), input("Proxy")).expect("create");
        guard.mark_busy(&agent.id);

        let enable_proxy = AgentPatch {
            use_proxy: Some(true),
            ..AgentPatch::default()
        };
        let error = update_agent(
            repo.as_ref(),
            guard.as_ref(),
            &agent.id,
            enable_proxy.clone(),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, SettingsError::Conflict { .. }));
        assert_eq!(error.status(), 409);
        assert!(
            !get_agent(repo.as_ref(), &agent.id)
                .unwrap()
                .unwrap()
                .use_proxy
        );
        assert_eq!(guard.prepare_calls(), vec![agent.id.clone()]);
        assert!(guard.updated_calls().is_empty());

        guard.clear_busy(&agent.id);
        let updated = update_agent(
            repo.as_ref(),
            guard.as_ref(),
            &agent.id,
            enable_proxy.clone(),
        )
        .await
        .expect("update")
        .unwrap();
        assert!(updated.use_proxy);
        assert_eq!(guard.prepare_calls().len(), 2);
        assert_eq!(guard.updated_calls(), vec![(agent.id.clone(), true, false)]);

        // Setting the same value does not acquire the mutation guard.
        update_agent(repo.as_ref(), guard.as_ref(), &agent.id, enable_proxy)
            .await
            .expect("same proxy value");
        assert_eq!(guard.prepare_calls().len(), 2);
        assert_eq!(guard.updated_calls().len(), 2);
        assert_eq!(guard.updated_calls()[1], (agent.id.clone(), false, false));

        let missing = update_agent(
            repo.as_ref(),
            guard.as_ref(),
            "missing",
            AgentPatch::default(),
        )
        .await
        .expect("missing");
        assert_eq!(missing, None);
        assert_eq!(guard.updated_calls().len(), 2);
    }

    #[tokio::test]
    async fn update_other_fields_never_blocks_active_turns() {
        let (repo, guard, _) = context();
        let agent = create_agent(repo.as_ref(), input("Active")).expect("create");
        guard.mark_busy(&agent.id);

        let rename = AgentPatch {
            name: Some("Renamed".to_string()),
            model: Some("next-model".to_string()),
            reasoning_effort: Some("low".to_string()),
            ..AgentPatch::default()
        };
        let updated = update_agent(repo.as_ref(), guard.as_ref(), &agent.id, rename)
            .await
            .expect("rename")
            .unwrap();
        assert_eq!(updated.name, "Renamed");
        assert_eq!(updated.model, "next-model");
        assert_eq!(updated.reasoning_effort, "low");
        assert!(guard.prepare_calls().is_empty());
        assert_eq!(
            guard.updated_calls(),
            vec![(agent.id.clone(), false, false)]
        );

        let connection = AgentPatch {
            acp_command: Some("codex-acp".to_string()),
            acp_args: Some(vec!["--acp".to_string()]),
            env: Some(BTreeMap::from([("TOKEN".to_string(), "new".to_string())])),
            ..AgentPatch::default()
        };
        update_agent(repo.as_ref(), guard.as_ref(), &agent.id, connection)
            .await
            .expect("connection")
            .unwrap();
        assert!(guard.prepare_calls().is_empty());
        assert_eq!(
            guard.updated_calls().last().unwrap(),
            &(agent.id.clone(), true, false)
        );

        let install = AgentPatch {
            command: Some("new-cli".to_string()),
            update_command: Some("npm install -g new-cli".to_string()),
            ..AgentPatch::default()
        };
        update_agent(repo.as_ref(), guard.as_ref(), &agent.id, install)
            .await
            .expect("install")
            .unwrap();
        assert!(guard.prepare_calls().is_empty());
        assert_eq!(
            guard.updated_calls().last().unwrap(),
            &(agent.id.clone(), false, true)
        );

        let both = AgentPatch {
            acp_command: Some("final-acp".to_string()),
            command: Some("final-cli".to_string()),
            ..AgentPatch::default()
        };
        update_agent(repo.as_ref(), guard.as_ref(), &agent.id, both)
            .await
            .expect("both")
            .unwrap();
        assert!(guard.prepare_calls().is_empty());
        assert_eq!(
            guard.updated_calls().last().unwrap(),
            &(agent.id.clone(), true, true)
        );
    }

    #[tokio::test]
    async fn update_layout_profile_set_and_clear() {
        let (repo, guard, _) = context();
        let agent = create_agent(repo.as_ref(), input("Layout")).expect("create");
        let profile = LayoutProfile {
            skills: None,
            commands: None,
            main: Some(crate::models::MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.codex/AGENTS.md".to_string(),
            }),
        };
        let updated = update_agent(
            repo.as_ref(),
            guard.as_ref(),
            &agent.id,
            AgentPatch {
                layout_profile: Some(Some(profile.clone())),
                ..AgentPatch::default()
            },
        )
        .await
        .expect("set layout")
        .unwrap();
        assert_eq!(updated.layout_profile, Some(profile));
        let cleared = update_agent(
            repo.as_ref(),
            guard.as_ref(),
            &agent.id,
            AgentPatch {
                layout_profile: Some(None),
                ..AgentPatch::default()
            },
        )
        .await
        .expect("clear layout")
        .unwrap();
        assert_eq!(cleared.layout_profile, None);
    }
}
