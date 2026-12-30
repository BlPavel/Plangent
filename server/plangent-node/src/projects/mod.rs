//! JavaScript exports of the projects module.
//!
//! `NativeProjects` is a stateless handle to the projects facade of the shared
//! [`crate::runtime::NativeRuntime`]. CRUD calls are synchronous and accept the
//! `docsHooks` object whose synchronous functions run on the calling Node.js
//! thread. Asynchronous Git operations (`inspectProjectGit`,
//! `syncGroupReadme` and `createProjectFromFolder`) return promises.
//!
//! `createProjectFromFolder` validates the docs configuration synchronously on
//! the Node.js thread before spawning the Tokio task; the task receives only
//! the pre-validated configuration and never calls into JavaScript.

pub mod docs_hooks;

use napi::Env;
use plangent_projects::models::{
    GroupRepoLinkInput, GroupRepoLinkPatch, Project, ProjectError, ProjectKind, ProjectsResult,
};
use plangent_projects::Projects;
use serde::Serialize;
use serde_json::Value;

use crate::bridge::NativeCallResult;
use crate::runtime::current_runtime;

use self::docs_hooks::{JsDocsHooksBridge, NativeDocsHooks};

/// The projects section of the addon.
#[napi(js_name = "NativeProjects")]
#[derive(Default)]
pub struct ProjectsModule;

fn projects_failure() -> NativeCallResult {
    NativeCallResult::failure("internal", "The projects database is not open", 500)
}

fn call<T: Serialize>(work: impl FnOnce(&Projects) -> ProjectsResult<T>) -> NativeCallResult {
    match current_runtime() {
        Some(runtime) => NativeCallResult::projects(work(runtime.projects().as_ref())),
        None => projects_failure(),
    }
}

fn decode_project(json: &str) -> ProjectsResult<Project> {
    serde_json::from_str(json).map_err(|error| ProjectError::validation(error.to_string()))
}

fn decode_repo_link_input(json: &str) -> ProjectsResult<GroupRepoLinkInput> {
    serde_json::from_str(json).map_err(|error| ProjectError::validation(error.to_string()))
}

fn decode_repo_link_patch(json: &str) -> ProjectsResult<GroupRepoLinkPatch> {
    serde_json::from_str(json).map_err(|error| ProjectError::validation(error.to_string()))
}

fn docs_bridge(hooks: NativeDocsHooks, env: Env) -> Result<JsDocsHooksBridge, String> {
    JsDocsHooksBridge::new(hooks, env)
}

#[napi]
impl ProjectsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self
    }

    // Reads -----------------------------------------------------------------

    #[napi]
    pub fn list_projects(&self, kind: Option<String>) -> NativeCallResult {
        let kind = match kind.as_deref() {
            None | Some("") => None,
            Some(value) => match value.parse::<ProjectKind>() {
                Ok(kind) => Some(kind),
                Err(message) => {
                    return NativeCallResult::projects_error(ProjectError::validation(message))
                }
            },
        };
        call(move |projects| projects.list_projects(kind))
    }

    #[napi]
    pub fn get_project(&self, id: String) -> NativeCallResult {
        call(move |projects| projects.get_project(&id))
    }

    #[napi]
    pub fn get_project_by_key(&self, key: String) -> NativeCallResult {
        call(move |projects| projects.get_project_by_key(&key))
    }

    #[napi]
    pub fn group_members(&self, group_id: String) -> NativeCallResult {
        call(move |projects| projects.group_members(&group_id))
    }

    #[napi]
    pub fn list_projects_with_active_tasks(&self) -> NativeCallResult {
        call(|projects| projects.list_projects_with_active_tasks())
    }

    // Synchronous writes ----------------------------------------------------

    #[napi]
    pub fn delete_project(
        &self,
        env: Env,
        id: String,
        docs_hooks: NativeDocsHooks,
    ) -> NativeCallResult {
        let hooks = match docs_bridge(docs_hooks, env) {
            Ok(hooks) => hooks,
            Err(message) => {
                return NativeCallResult::projects_error(ProjectError::validation(message))
            }
        };
        call(move |projects| projects.delete_project(&id, &hooks))
    }

    // Groups and agent access roots ----------------------------------------

    #[napi]
    pub fn group_folder(&self, id: String) -> NativeCallResult {
        call(move |projects| Ok(projects.group_folder(&id).to_string_lossy().into_owned()))
    }

    #[napi]
    pub async fn sync_group_readme(&self, group_id: String) -> NativeCallResult {
        let projects = match current_runtime() {
            Some(runtime) => runtime.projects(),
            None => return projects_failure(),
        };
        NativeCallResult::projects(
            projects
                .sync_group_readme(&group_id)
                .await
                .map(|()| Value::Null),
        )
    }

    #[napi]
    pub fn writable_roots(&self, project_json: String) -> NativeCallResult {
        let project = match decode_project(&project_json) {
            Ok(project) => project,
            Err(error) => return NativeCallResult::projects_error(error),
        };
        call(move |projects| projects.writable_roots(&project))
    }

    #[napi]
    pub fn read_only_roots(&self) -> NativeCallResult {
        call(|projects| projects.read_only_roots())
    }

    #[napi]
    pub fn mentioned_references(&self, project_json: String, text: String) -> NativeCallResult {
        let project = match decode_project(&project_json) {
            Ok(project) => project,
            Err(error) => return NativeCallResult::projects_error(error),
        };
        call(move |projects| projects.mentioned_references(&project, &text))
    }

    // Group repository links -----------------------------------------------

    #[napi]
    pub fn list_group_repo_links(&self, group_id: String) -> NativeCallResult {
        call(move |projects| projects.list_group_repo_links(&group_id))
    }

    #[napi]
    pub fn get_group_repo_link(&self, link_id: String) -> NativeCallResult {
        call(move |projects| projects.get_group_repo_link(&link_id))
    }

    #[napi]
    pub fn create_group_repo_link(&self, group_id: String, input_json: String) -> NativeCallResult {
        let input = match decode_repo_link_input(&input_json) {
            Ok(input) => input,
            Err(error) => return NativeCallResult::projects_error(error),
        };
        call(move |projects| projects.create_group_repo_link(&group_id, &input))
    }

    #[napi]
    pub fn update_group_repo_link(
        &self,
        group_id: String,
        link_id: String,
        patch_json: String,
    ) -> NativeCallResult {
        let patch = match decode_repo_link_patch(&patch_json) {
            Ok(patch) => patch,
            Err(error) => return NativeCallResult::projects_error(error),
        };
        call(move |projects| projects.update_group_repo_link(&group_id, &link_id, &patch))
    }

    #[napi]
    pub fn delete_group_repo_link(&self, group_id: String, link_id: String) -> NativeCallResult {
        call(move |projects| projects.delete_group_repo_link(&group_id, &link_id))
    }

    // Git inspection and folder setup --------------------------------------

    #[napi]
    pub async fn inspect_project_git(&self, root: String) -> NativeCallResult {
        let projects = match current_runtime() {
            Some(runtime) => runtime.projects(),
            None => return projects_failure(),
        };
        NativeCallResult::projects(projects.inspect_project_git(&root).await)
    }
}
