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

use napi::bindgen_prelude::{AsyncBlock, AsyncBlockBuilder};
use napi::Env;
use plangent_projects::models::{
    CreateFromFolderOptions, Project, ProjectError, ProjectKind, ProjectsResult,
};
use plangent_projects::Projects;
use serde::Serialize;
use serde_json::Value;

use crate::bridge::{NativeCallResult, ProgressFunction};
use crate::runtime::current_runtime;

use self::docs_hooks::{
    output_callback, prevalidate_docs_config, CloneOperations, JsDocsHooksBridge, NativeDocsHooks,
    PrevalidatedDocsHooks,
};

/// The projects section of the addon.
#[napi(js_name = "NativeProjects")]
#[derive(Default)]
pub struct ProjectsModule {
    operations: CloneOperations,
}

fn projects_failure() -> NativeCallResult {
    NativeCallResult::failure("internal", "The projects database is not open", 500)
}

fn call<T: Serialize>(work: impl FnOnce(&Projects) -> ProjectsResult<T>) -> NativeCallResult {
    match current_runtime() {
        Some(runtime) => NativeCallResult::projects(work(runtime.projects().as_ref())),
        None => projects_failure(),
    }
}

fn decode_value(json: &str) -> ProjectsResult<Value> {
    serde_json::from_str(json).map_err(|error| ProjectError::validation(error.to_string()))
}

fn decode_options(json: &str) -> ProjectsResult<CreateFromFolderOptions> {
    if json.trim().is_empty() {
        return Ok(CreateFromFolderOptions::default());
    }
    serde_json::from_str(json).map_err(|error| ProjectError::validation(error.to_string()))
}

fn decode_project(json: &str) -> ProjectsResult<Project> {
    serde_json::from_str(json).map_err(|error| ProjectError::validation(error.to_string()))
}

fn spawn_result(env: &Env, result: NativeCallResult) -> napi::Result<AsyncBlock<NativeCallResult>> {
    AsyncBlockBuilder::new(async move { Ok(result) }).build(env)
}

fn docs_bridge(hooks: NativeDocsHooks, env: Env) -> Result<JsDocsHooksBridge, String> {
    JsDocsHooksBridge::new(hooks, env)
}

#[napi]
impl ProjectsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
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
    pub fn create_project(
        &self,
        env: Env,
        input_json: String,
        docs_hooks: NativeDocsHooks,
    ) -> NativeCallResult {
        let input = match decode_value(&input_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::projects_error(error),
        };
        let hooks = match docs_bridge(docs_hooks, env) {
            Ok(hooks) => hooks,
            Err(message) => {
                return NativeCallResult::projects_error(ProjectError::validation(message))
            }
        };
        call(move |projects| projects.create_project(&input, &hooks))
    }

    #[napi]
    pub fn update_project(
        &self,
        env: Env,
        id: String,
        input_json: String,
        docs_hooks: NativeDocsHooks,
    ) -> NativeCallResult {
        let input = match decode_value(&input_json) {
            Ok(value) => value,
            Err(error) => return NativeCallResult::projects_error(error),
        };
        let hooks = match docs_bridge(docs_hooks, env) {
            Ok(hooks) => hooks,
            Err(message) => {
                return NativeCallResult::projects_error(ProjectError::validation(message))
            }
        };
        call(move |projects| projects.update_project(&id, &input, &hooks))
    }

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

    // Git inspection and folder setup --------------------------------------

    #[napi]
    pub async fn inspect_project_git(&self, root: String) -> NativeCallResult {
        let projects = match current_runtime() {
            Some(runtime) => runtime.projects(),
            None => return projects_failure(),
        };
        NativeCallResult::projects(projects.inspect_project_git(&root).await)
    }

    /// Registers a folder-creation operation and its optional output callback.
    #[napi]
    pub fn begin_operation(&self, on_output: Option<ProgressFunction>) -> String {
        self.operations.begin(on_output)
    }

    /// Requests cancellation of a running folder creation.
    #[napi]
    pub fn cancel_operation(&self, operation_id: String) {
        self.operations.cancel(&operation_id);
    }

    /// Releases the operation token and output callback.
    #[napi]
    pub fn finish_operation(&self, operation_id: String) {
        self.operations.finish(&operation_id);
    }

    /// Connects or clones a project folder.
    ///
    /// This is a synchronous N-API entry point returning a JavaScript promise:
    /// the docs configuration is validated with `docsHooks.validateConfig` on
    /// the Node.js thread before the Tokio task starts. The task only receives
    /// the static [`PrevalidatedDocsHooks`] wrapper and never calls JavaScript.
    #[napi]
    pub fn create_project_from_folder(
        &self,
        env: Env,
        operation_id: String,
        input_json: String,
        options_json: String,
        docs_hooks: NativeDocsHooks,
    ) -> napi::Result<AsyncBlock<NativeCallResult>> {
        let Some((cancel, output)) = self.operations.start(&operation_id) else {
            return spawn_result(
                &env,
                NativeCallResult::failure("bridge", "Unknown project operation", 500),
            );
        };
        let mut input = match decode_value(&input_json) {
            Ok(value) => value,
            Err(error) => return spawn_result(&env, NativeCallResult::projects_error(error)),
        };
        let options = match decode_options(&options_json) {
            Ok(options) => options,
            Err(error) => return spawn_result(&env, NativeCallResult::projects_error(error)),
        };
        let validated = match prevalidate_docs_config(&docs_hooks, &input) {
            Ok(validated) => validated,
            Err(error) => return spawn_result(&env, NativeCallResult::projects_error(error)),
        };
        if let Some(validated) = &validated {
            if let Some(object) = input.as_object_mut() {
                object.insert("docs_config".to_string(), validated.clone());
            }
        }
        let Some(runtime) = current_runtime() else {
            return spawn_result(&env, projects_failure());
        };
        let projects = runtime.projects();
        let on_output = output.map(output_callback);
        let future = async move {
            let hooks = PrevalidatedDocsHooks::new(validated);
            let result = projects
                .create_project_from_folder(&input, options, &hooks, Some(cancel), on_output)
                .await;
            Ok(NativeCallResult::projects(result))
        };
        AsyncBlockBuilder::new(future).build(&env)
    }
}
