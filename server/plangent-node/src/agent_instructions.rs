//! JavaScript exports of the agent instructions module.
//!
//! `NativeAgentInstructions` owns one process-wide `plangent-agent-instructions`
//! facade. Calls decode JSON arguments, delegate to the crate facade and return
//! the public contract in a [`NativeCallResult`]. File writes and rollbacks are
//! synchronous; `syncAll` and `syncExcludes` await the Git exclude updates.
//! The `.git/info/exclude` bridge is backed by `plangent-git` through
//! [`GitExcludeUpdaterBridge`], while plain folders outside Git are skipped.

use std::path::PathBuf;
use std::sync::Arc;

use plangent_agent_instructions::{
    AgentInstructions, AgentInstructionsError, AgentInstructionsResult, AgentLayoutDescriptor,
    FileBackupEntry, InstructionExportItem, ProjectExcludeTarget,
};
use plangent_git::Git;
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::bridge::{NativeCallResult, NativeError};
use crate::runtime::GitExcludeUpdaterBridge;

/// The agent instructions section of the addon.
#[napi(js_name = "NativeAgentInstructions")]
pub struct AgentInstructionsModule {
    instructions: Arc<AgentInstructions>,
}

impl Default for AgentInstructionsModule {
    fn default() -> Self {
        Self {
            instructions: Arc::new(AgentInstructions::new(Arc::new(
                GitExcludeUpdaterBridge::new(Git::default()),
            ))),
        }
    }
}

fn decode<T: DeserializeOwned>(json: &str) -> AgentInstructionsResult<T> {
    serde_json::from_str(json).map_err(|error| AgentInstructionsError::Validation {
        message: error.to_string(),
    })
}

fn failure(error: AgentInstructionsError) -> NativeCallResult {
    let message = error.to_string();
    let (code, status) = match &error {
        AgentInstructionsError::Validation { .. } => ("validation", 400),
        AgentInstructionsError::Conflict { .. } => ("conflict", 409),
        AgentInstructionsError::Io { .. } => ("io", 500),
        AgentInstructionsError::Git { .. } => ("git", 500),
    };
    NativeCallResult {
        ok: false,
        error: Some(NativeError {
            code: code.to_owned(),
            message,
            output: None,
            status,
            details: None,
        }),
        json: None,
        bytes: None,
    }
}

fn encode<T: Serialize>(result: AgentInstructionsResult<T>) -> NativeCallResult {
    match result {
        Ok(value) => match serde_json::to_string(&value) {
            Ok(json) => NativeCallResult {
                ok: true,
                error: None,
                json: Some(json),
                bytes: None,
            },
            Err(error) => failure(AgentInstructionsError::Io {
                message: format!("Could not serialize the agent instructions result: {error}"),
            }),
        },
        Err(error) => failure(error),
    }
}

#[napi]
impl AgentInstructionsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes the enabled items and removes the disabled ones, returning the
    /// original file snapshot for an external rollback.
    #[napi]
    pub fn sync_items_files(
        &self,
        items_json: String,
        active_agents_json: String,
    ) -> NativeCallResult {
        let result = (|| {
            let items: Vec<InstructionExportItem> = decode(&items_json)?;
            let agents: Vec<AgentLayoutDescriptor> = decode(&active_agents_json)?;
            self.instructions.sync_items_files(&items, &agents)
        })();
        encode(result)
    }

    /// Removes the item's files and returns the original snapshot for rollback.
    #[napi]
    pub fn unsync_item_files(
        &self,
        item_json: String,
        active_agents_json: String,
        only_roots_json: String,
    ) -> NativeCallResult {
        let result = (|| {
            let item: InstructionExportItem = decode(&item_json)?;
            let agents: Vec<AgentLayoutDescriptor> = decode(&active_agents_json)?;
            let only_roots: Option<Vec<PathBuf>> = decode(&only_roots_json)?;
            self.instructions
                .unsync_item_files(&item, &agents, only_roots.as_deref())
        })();
        encode(result)
    }

    /// Restores files from a rollback journal in reverse order.
    #[napi]
    pub fn rollback_files(&self, entries_json: String) -> NativeCallResult {
        let result = (|| {
            let entries: Vec<FileBackupEntry> = decode(&entries_json)?;
            self.instructions.rollback_files(&entries)
        })();
        encode(result)
    }

    /// Writes all enabled items, cleans orphaned `plangent-*` entries and
    /// updates the managed Git exclude blocks.
    #[napi]
    pub async fn sync_all(
        &self,
        items_json: String,
        all_agents_json: String,
        projects_json: String,
    ) -> NativeCallResult {
        let instructions = Arc::clone(&self.instructions);
        let (items, agents, projects) = match (|| {
            Ok::<_, AgentInstructionsError>((
                decode::<Vec<InstructionExportItem>>(&items_json)?,
                decode::<Vec<AgentLayoutDescriptor>>(&all_agents_json)?,
                decode::<Vec<ProjectExcludeTarget>>(&projects_json)?,
            ))
        })() {
            Ok(values) => values,
            Err(error) => return failure(error),
        };
        encode(instructions.sync_all(&items, &agents, &projects).await)
    }

    /// Updates the managed Git exclude blocks of the given projects.
    #[napi]
    pub async fn sync_excludes(
        &self,
        projects_json: String,
        active_agents_json: String,
    ) -> NativeCallResult {
        let instructions = Arc::clone(&self.instructions);
        let (projects, agents) = match (|| {
            Ok::<_, AgentInstructionsError>((
                decode::<Vec<ProjectExcludeTarget>>(&projects_json)?,
                decode::<Vec<AgentLayoutDescriptor>>(&active_agents_json)?,
            ))
        })() {
            Ok(values) => values,
            Err(error) => return failure(error),
        };
        encode(instructions.sync_excludes(&projects, &agents).await)
    }

    /// Materializes project items in a new workspace root.
    #[napi]
    pub fn sync_workspace(
        &self,
        root: String,
        items_json: String,
        active_agents_json: String,
    ) -> NativeCallResult {
        let result = (|| {
            let items: Vec<InstructionExportItem> = decode(&items_json)?;
            let agents: Vec<AgentLayoutDescriptor> = decode(&active_agents_json)?;
            self.instructions
                .sync_workspace(PathBuf::from(root).as_path(), &items, &agents)
        })();
        encode(result)
    }

    /// Removes every `plangent-*` file of one layout from the project roots and
    /// the agent's global folders.
    #[napi]
    pub fn remove_agent_files(
        &self,
        agent_json: String,
        project_roots_json: String,
    ) -> NativeCallResult {
        let result = (|| {
            let agent: AgentLayoutDescriptor = decode(&agent_json)?;
            let roots: Vec<PathBuf> = decode(&project_roots_json)?;
            self.instructions.remove_agent_files(&agent, &roots)
        })();
        encode(result)
    }

    /// Installs the temporary workspace overlay and returns whether the
    /// installed set changed compared to the previous installation.
    #[napi]
    pub fn prepare_workspace_overlay(
        &self,
        project_repo_path: String,
        worktree_root: String,
        items_json: String,
        active_agents_json: String,
    ) -> NativeCallResult {
        let result = (|| {
            let items: Vec<InstructionExportItem> = decode(&items_json)?;
            let agents: Vec<AgentLayoutDescriptor> = decode(&active_agents_json)?;
            self.instructions.prepare_workspace_overlay(
                PathBuf::from(project_repo_path).as_path(),
                PathBuf::from(worktree_root).as_path(),
                &items,
                &agents,
            )
        })();
        encode(result)
    }

    /// Restores the original files of the workspace overlay.
    #[napi]
    pub fn restore_workspace_overlay(&self, worktree_root: String) -> NativeCallResult {
        encode(
            self.instructions
                .restore_workspace_overlay(PathBuf::from(worktree_root).as_path()),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use plangent_agent_instructions::{ExcludeBlockUpdate, GitExcludeUpdater};
    use tempfile::tempdir;

    use super::*;
    use crate::runtime::GitExcludeUpdaterBridge;

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(future)
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_repo(path: &Path) {
        fs::create_dir_all(path).expect("repo folder");
        run_git(path, &["init", "-b", "main"]);
    }

    fn exclude_update(lines: Option<Vec<String>>) -> ExcludeBlockUpdate {
        ExcludeBlockUpdate {
            start_marker: "# >>> plangent".to_string(),
            end_marker: "# <<< plangent".to_string(),
            lines,
        }
    }

    #[test]
    fn bridge_writes_replaces_and_removes_managed_exclude_block() {
        let temp = tempdir().expect("temp dir");
        let repo = temp.path().join("repo");
        init_repo(&repo);
        let exclude = repo.join(".git").join("info").join("exclude");
        fs::create_dir_all(exclude.parent().expect("info folder")).expect("info folder");
        fs::write(&exclude, "# developer rule\n*.local\n").expect("user exclude");

        let bridge = GitExcludeUpdaterBridge::new(Git::default());
        block_on(bridge.update_excludes(
            &repo,
            exclude_update(Some(vec![
                ".plangent/".to_string(),
                ".claude/skills/plangent-*".to_string(),
            ])),
        ))
        .expect("write exclude block");

        let content = fs::read_to_string(&exclude).expect("exclude content");
        assert!(content.contains("# developer rule\n*.local"));
        assert!(content
            .contains("# >>> plangent\n.plangent/\n.claude/skills/plangent-*\n# <<< plangent"));

        block_on(
            bridge.update_excludes(&repo, exclude_update(Some(vec![".plangent/".to_string()]))),
        )
        .expect("replace exclude block");
        let content = fs::read_to_string(&exclude).expect("exclude content");
        assert!(content.contains("# >>> plangent\n.plangent/\n# <<< plangent"));
        assert!(!content.contains(".claude/skills/plangent-*"));

        block_on(bridge.update_excludes(&repo, exclude_update(None)))
            .expect("remove exclude block");
        let content = fs::read_to_string(&exclude).expect("exclude content");
        assert!(!content.contains("# >>> plangent"));
        assert!(!content.contains("# <<< plangent"));
        assert!(!content.contains(".plangent/"));
        assert!(content.contains("# developer rule"));
    }

    #[test]
    fn bridge_skips_plain_folder_and_propagates_git_and_io_errors() {
        let temp = tempdir().expect("temp dir");
        let bridge = GitExcludeUpdaterBridge::new(Git::default());
        let plain = temp.path().join("plain");
        fs::create_dir_all(&plain).expect("plain folder");
        block_on(
            bridge.update_excludes(&plain, exclude_update(Some(vec![".plangent/".to_string()]))),
        )
        .expect("non-Git folder is skipped");

        let repo = temp.path().join("repo");
        init_repo(&repo);
        let git_error = block_on(
            bridge.update_excludes(&repo, exclude_update(Some(vec!["bad\nline".to_string()]))),
        )
        .expect_err("invalid exclude line is a Git error");
        assert!(
            matches!(git_error, AgentInstructionsError::Git { .. }),
            "unexpected error: {git_error}"
        );

        let exclude = repo.join(".git").join("info").join("exclude");
        if exclude.exists() {
            fs::remove_file(&exclude).expect("remove exclude file");
        }
        fs::create_dir(&exclude).expect("block exclude path with a directory");
        let io_error = block_on(
            bridge.update_excludes(&repo, exclude_update(Some(vec![".plangent/".to_string()]))),
        )
        .expect_err("unwritable exclude file is an I/O error");
        assert!(
            matches!(io_error, AgentInstructionsError::Io { .. }),
            "unexpected error: {io_error}"
        );
    }

    #[test]
    fn native_module_round_trips_entries_and_rollback() {
        let temp = tempdir().expect("temp dir");
        let root = temp.path().join("project");
        fs::create_dir_all(&root).expect("project folder");
        let target = root.join(".agent/skills/plangent-demo/SKILL.md");
        fs::create_dir_all(target.parent().expect("skill folder")).expect("skill folder");
        fs::write(&target, "original").expect("original skill");

        let module = AgentInstructionsModule::new();
        let items = serde_json::json!([{
            "slug": "demo",
            "name": "Demo",
            "description": "Demo skill",
            "kind": "skill",
            "scope": "project",
            "enabled": true,
            "agent_filter": [],
            "default_body": "New body",
            "overrides": {},
            "target_roots": [root.to_string_lossy()]
        }]);
        let agents = serde_json::json!([{
            "agent_id": "agent-demo",
            "agent_name": "Demo agent",
            "active": true,
            "layout_profile": {
                "skills": {
                    "dir": ".agent/skills",
                    "global": "~/.agent/skills",
                    "file": "plangent-<slug>/SKILL.md"
                }
            }
        }]);
        let synced = module.sync_items_files(items.to_string(), agents.to_string());
        assert!(
            synced.ok,
            "sync failed: {:?}",
            synced.error.map(|error| error.message)
        );
        assert_eq!(
            fs::read_to_string(&target).expect("written skill"),
            "---\nname: demo\ndescription: Demo skill\n---\n\nNew body"
        );

        let entries = synced.json.expect("entries json");
        let rolled_back = module.rollback_files(entries);
        assert!(
            rolled_back.ok,
            "rollback failed: {:?}",
            rolled_back.error.map(|error| error.message)
        );
        assert_eq!(
            fs::read_to_string(&target).expect("restored skill"),
            "original"
        );
    }
}
