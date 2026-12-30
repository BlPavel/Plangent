//! Public facade of the projects domain.
//!
//! [`Projects`] assembles the project lifecycle, group README generation,
//! agent access roots and Git folder setup over a caller-provided
//! `projects` repository, the direct `plangent-git` and
//! `plangent-integrations` facades, Git settings validation and the
//! active-task counter. It contains no SQL and no business rules: every method
//! delegates to `services/`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use plangent_git::Git;
use plangent_integrations::Integrations;
use plangent_platform::db::sqlite::SqliteDatabase;

use crate::models::{
    GroupRepoLink, GroupRepoLinkInput, GroupRepoLinkPatch, Project, ProjectGitInspection,
    ProjectKind, ProjectWithActiveTasks, ProjectsResult,
};
use crate::repositories::sqlite::{init_sqlite_schema, SqliteProjectsRepository};
use crate::repositories::{ActiveTasksCounter, DocsSourceHooks, ProjectsRepository};
use crate::services::{self, Context};

/// Fully assembled projects domain.
pub struct Projects {
    repo: Arc<dyn ProjectsRepository>,
    integrations: Arc<Integrations>,
    git: Git,
    active_tasks: Arc<dyn ActiveTasksCounter>,
    data_dir: PathBuf,
    write_lock: Mutex<()>,
}

impl Projects {
    /// Builds the facade for any repository, integrations and Git facades
    /// (SQLite and the Node-owned docs engine today; mocks and PostgreSQL
    /// later).
    pub fn new(
        repo: Arc<dyn ProjectsRepository>,
        integrations: Arc<Integrations>,
        git: Git,
        active_tasks: Arc<dyn ActiveTasksCounter>,
        data_dir: PathBuf,
    ) -> Self {
        Self {
            repo,
            integrations,
            git,
            active_tasks,
            data_dir,
            write_lock: Mutex::new(()),
        }
    }

    /// Convenience factory for the standard SQLite storage.
    pub fn with_sqlite(
        db: SqliteDatabase,
        integrations: Arc<Integrations>,
        git: Git,
        active_tasks: Arc<dyn ActiveTasksCounter>,
        data_dir: PathBuf,
    ) -> Self {
        Self::new(
            Arc::new(SqliteProjectsRepository::new(db)),
            integrations,
            git,
            active_tasks,
            data_dir,
        )
    }

    /// Applies the minimal DDL of `projects` (standalone SQLite tests only;
    /// Node owns production migrations).
    pub fn init_sqlite_schema(db: &SqliteDatabase) -> ProjectsResult<()> {
        init_sqlite_schema(db)
    }

    pub(crate) fn context(&self) -> Context<'_> {
        Context {
            repo: self.repo.as_ref(),
            integrations: self.integrations.as_ref(),
            git: &self.git,
            active_tasks: self.active_tasks.as_ref(),
            data_dir: &self.data_dir,
            write_lock: &self.write_lock,
        }
    }

    // Project lifecycle (`services/projects.rs`)

    /// All projects, groups or sources, optionally filtered by kind.
    pub fn list_projects(&self, kind: Option<ProjectKind>) -> ProjectsResult<Vec<Project>> {
        services::projects::list_projects(&self.context(), kind)
    }

    /// One project by identifier.
    pub fn get_project(&self, id: &str) -> ProjectsResult<Option<Project>> {
        services::projects::get_project(&self.context(), id)
    }

    /// One project or source by `@key`; groups are never returned.
    pub fn get_project_by_key(&self, key: &str) -> ProjectsResult<Option<Project>> {
        services::projects::get_project_by_key(&self.context(), key)
    }

    /// Projects of a group ordered by name.
    pub fn group_members(&self, group_id: &str) -> ProjectsResult<Vec<Project>> {
        services::projects::group_members(&self.context(), group_id)
    }

    /// Projects with the number of their open tasks.
    pub fn list_projects_with_active_tasks(&self) -> ProjectsResult<Vec<ProjectWithActiveTasks>> {
        services::projects::list_projects_with_active_tasks(
            &self.context(),
            self.active_tasks.as_ref(),
        )
    }

    /// Whether an integration connection is still referenced.
    pub fn is_connection_in_use(&self, connection_id: &str) -> ProjectsResult<bool> {
        services::projects::is_connection_in_use(&self.context(), connection_id)
    }

    /// Whether an integration connection is referenced, checked inside `tx`.
    pub fn is_connection_in_use_in_tx(
        &self,
        tx: &mut plangent_platform::db::sqlite::SqliteTransaction<'_>,
        connection_id: &str,
    ) -> ProjectsResult<bool> {
        self.repo.is_connection_in_use_in_tx(tx, connection_id)
    }

    /// Clears `default_agent_id` on every row that still points at the agent.
    pub fn clear_default_agent(&self, agent_id: &str) -> ProjectsResult<()> {
        services::projects::clear_default_agent(&self.context(), agent_id)
    }

    /// Deletes a project; `false` when the identifier is unknown.
    pub fn delete_project(
        &self,
        id: &str,
        docs_hooks: &dyn DocsSourceHooks,
    ) -> ProjectsResult<bool> {
        services::projects::delete_project(&self.context(), id, docs_hooks)
    }

    // Groups (`services/groups.rs`) and access roots (`services/access_roots.rs`)

    /// Folder of a group: `DATA_DIR/groups/<id>`.
    pub fn group_folder(&self, id: &str) -> PathBuf {
        services::groups::group_folder(&self.data_dir, id)
    }

    /// Reads member origins through Git and rewrites the group README.
    pub async fn sync_group_readme(&self, group_id: &str) -> ProjectsResult<()> {
        services::groups::sync_group_readme(&self.context(), group_id).await
    }

    /// Groups whose generated `README.md` is affected by a project update.
    pub fn affected_groups_for_update(before: &Project, after: &Project) -> BTreeSet<String> {
        services::projects::affected_groups_for_update(before, after)
    }

    // Group repository links (`services/repo_links.rs`)

    /// Links of a group ordered by position, creation time and row order.
    pub fn list_group_repo_links(&self, group_id: &str) -> ProjectsResult<Vec<GroupRepoLink>> {
        services::repo_links::list_group_repo_links(&self.context(), group_id)
    }

    /// One link by identifier; `None` when it does not exist.
    pub fn get_group_repo_link(&self, link_id: &str) -> ProjectsResult<Option<GroupRepoLink>> {
        services::repo_links::get_group_repo_link(&self.context(), link_id)
    }

    /// Creates a link between two projects of the group.
    pub fn create_group_repo_link(
        &self,
        group_id: &str,
        input: &GroupRepoLinkInput,
    ) -> ProjectsResult<GroupRepoLink> {
        services::repo_links::create_group_repo_link(&self.context(), group_id, input)
    }

    /// Applies a partial update to a link of the group.
    pub fn update_group_repo_link(
        &self,
        group_id: &str,
        link_id: &str,
        patch: &GroupRepoLinkPatch,
    ) -> ProjectsResult<GroupRepoLink> {
        services::repo_links::update_group_repo_link(&self.context(), group_id, link_id, patch)
    }

    /// Deletes a link of the group.
    pub fn delete_group_repo_link(&self, group_id: &str, link_id: &str) -> ProjectsResult<()> {
        services::repo_links::delete_group_repo_link(&self.context(), group_id, link_id)
    }

    /// Folders an agent of this project/group may change.
    pub fn writable_roots(&self, project: &Project) -> ProjectsResult<Vec<String>> {
        services::access_roots::writable_roots(&self.context(), project)
    }

    /// Source folders agents may only read.
    pub fn read_only_roots(&self) -> ProjectsResult<Vec<String>> {
        services::access_roots::read_only_roots(&self.context())
    }

    /// Prompt block with external references explicitly mentioned as `@key`.
    pub fn mentioned_references(&self, project: &Project, text: &str) -> ProjectsResult<String> {
        services::access_roots::mentioned_references(&self.context(), project, text)
    }

    // Git inspection and folder setup (`services/git_setup.rs`)

    /// Inspects a folder for Git metadata and a matching connection.
    pub async fn inspect_project_git(&self, root: &str) -> ProjectsResult<ProjectGitInspection> {
        services::git_setup::inspect_project_git(&self.context(), root).await
    }

    /// Text of a managed docs source folder: `DATA_DIR/sources/<id>`.
    pub fn source_folder(&self, id: &str) -> ProjectsResult<PathBuf> {
        services::projects::source_folder(&self.data_dir, id)
    }

    /// Absolute folder used for duplicate-folder checks in tests.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ProjectKind, SourceType};
    use crate::test_support::TestEnv;
    use serde_json::json;

    #[test]
    fn facade_delegates_crud_and_key_lookup() {
        let env = TestEnv::new();
        let project = env
            .create_project(
                &json!({ "name": "Orders", "repo_path": env.folder("orders") }),
                &env.docs,
            )
            .expect("create");
        assert_eq!(env.projects.list_projects(None).unwrap().len(), 1);
        assert_eq!(
            env.projects
                .list_projects(Some(ProjectKind::Project))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            env.projects.get_project(&project.id).unwrap().unwrap().name,
            "Orders"
        );
        assert_eq!(
            env.projects
                .get_project_by_key("orders")
                .unwrap()
                .unwrap()
                .id,
            project.id
        );
        let updated = env
            .update_project(&project.id, &json!({ "name": "Renamed" }), &env.docs)
            .unwrap()
            .unwrap();
        assert_eq!(updated.name, "Renamed");
        assert!(env.projects.delete_project(&project.id, &env.docs).unwrap());
        assert!(env.projects.get_project(&project.id).unwrap().is_none());
    }

    #[test]
    fn facade_exposes_group_folder_and_source_folder() {
        let env = TestEnv::new();
        assert_eq!(
            env.projects.group_folder("abc"),
            Path::new(&env.data_dir).join("groups").join("abc")
        );
        assert_eq!(
            env.projects.source_folder("abc").unwrap(),
            Path::new(&env.data_dir).join("sources").join("abc")
        );
        assert!(env.projects.source_folder("../escape").is_err());
        assert!(env.projects.source_folder("").is_err());
        assert_eq!(env.projects.data_dir(), Path::new(&env.data_dir));
    }

    #[test]
    fn with_sqlite_constructor_uses_the_standard_repository() {
        let db = SqliteDatabase::open_in_memory().expect("open db");
        Projects::init_sqlite_schema(&db).expect("schema");
        let env = TestEnv::new();
        let facade = Projects::with_sqlite(
            db,
            env.integrations.clone(),
            env.git.clone(),
            env.active_tasks.clone(),
            PathBuf::from(&env.data_dir),
        );
        let project = crate::unchecked::create_project(
            &facade,
            &json!({ "name": "Sqlite", "repo_path": env.folder("sqlite") }),
            &json!({ "validated": true }),
            &env.docs,
        )
        .expect("create");
        assert_eq!(project.source_type, SourceType::Folder);
        assert_eq!(facade.list_projects(None).unwrap().len(), 1);
    }

    #[test]
    fn facade_group_members_and_active_task_listing() {
        let env = TestEnv::new();
        let group = env
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        let member = env
            .create_project(
                &json!({
                    "name": "Member",
                    "group_id": group.id,
                    "repo_path": env.folder("member"),
                }),
                &env.docs,
            )
            .unwrap();
        assert_eq!(
            env.projects
                .group_members(&group.id)
                .unwrap()
                .into_iter()
                .map(|project| project.id)
                .collect::<Vec<_>>(),
            vec![member.id.clone()]
        );
        env.active_tasks.insert(&member.id, 4);
        let listed = env.projects.list_projects_with_active_tasks().unwrap();
        let found = listed
            .iter()
            .find(|item| item.project.id == member.id)
            .expect("listed member");
        assert_eq!(found.active_tasks, 4);
    }

    #[test]
    fn concurrent_creates_and_updates_cannot_duplicate_keys_or_folders() {
        let env = TestEnv::new();
        let db = SqliteDatabase::open_in_memory().expect("open db");
        Projects::init_sqlite_schema(&db).expect("schema");
        let projects = Arc::new(Projects::with_sqlite(
            db,
            env.integrations.clone(),
            env.git.clone(),
            env.active_tasks.clone(),
            PathBuf::from(&env.data_dir),
        ));
        let folder = env.folder("shared");
        let barrier = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|index| {
                    let projects = projects.clone();
                    let barrier = &barrier;
                    let folder = folder.clone();
                    let docs = &env.docs;
                    scope.spawn(move || {
                        barrier.wait();
                        crate::unchecked::create_project(
                            &projects,
                            &json!({
                                "name": format!("Project {index}"),
                                "key": "same",
                                "repo_path": folder,
                            }),
                            &json!({ "validated": true }),
                            docs,
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("create thread"))
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(projects.list_projects(None).unwrap().len(), 1);

        let first = crate::unchecked::create_project(
            &projects,
            &json!({
                "name": "First",
                "key": "first",
                "repo_path": env.folder("first"),
            }),
            &json!({ "validated": true }),
            &env.docs,
        )
        .unwrap();
        let second = crate::unchecked::create_project(
            &projects,
            &json!({
                "name": "Second",
                "key": "second",
                "repo_path": env.folder("second"),
            }),
            &json!({ "validated": true }),
            &env.docs,
        )
        .unwrap();
        let barrier = std::sync::Barrier::new(2);
        let updates = std::thread::scope(|scope| {
            let handles: Vec<_> = [first.id.clone(), second.id.clone()]
                .into_iter()
                .map(|id| {
                    let projects = projects.clone();
                    let barrier = &barrier;
                    let docs = &env.docs;
                    scope.spawn(move || {
                        barrier.wait();
                        crate::unchecked::update_project(
                            &projects,
                            &id,
                            &json!({ "key": "taken" }),
                            None,
                            docs,
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("update thread"))
                .collect::<Vec<_>>()
        });
        assert_eq!(
            updates
                .iter()
                .filter(|result| matches!(result, Ok(Some(_))))
                .count(),
            1
        );
        assert_eq!(
            projects
                .list_projects(None)
                .unwrap()
                .into_iter()
                .filter(|project| project.key.as_deref() == Some("taken"))
                .count(),
            1
        );
    }
}
