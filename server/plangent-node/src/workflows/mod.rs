//! JavaScript exports of the cross-domain workflows section.
//!
//! `NativeWorkflows` delegates instruction mutations and filesystem
//! synchronization to the `plangent-workflows` crate through the shared
//! runtime. Transaction ownership, rollback of files together with SQLite and
//! best-effort `.git/info/exclude` updates live in Rust; this module only
//! converts JSON arguments and results.

use std::path::{Path, PathBuf};

use napi::bindgen_prelude::{AsyncBlock, AsyncBlockBuilder};
use napi::Env;
use plangent_agent_instructions::AgentLayoutDescriptor;
use plangent_projects::models::{CreateFromFolderOptions, Project, SourceType};
use plangent_projects::repositories::DocsSourceHooks;
use plangent_settings::models::{
    AgentInput, AgentPatch, LibraryAvailability, LibraryItemWithContent, SaveLibraryItemInput,
};
use plangent_workflows::{
    ApplyLibraryProposalOutcome, ExcludeSyncWarning, LibraryMutationResult, WorkflowResult,
};
use serde::Serialize;
use serde_json::Value;

use crate::bridge::{NativeCallResult, ProgressFunction};
use crate::integrations::vault::{NativeExternalVaultCallbacks, SyncJsVault};
use crate::projects::docs_hooks::{
    output_callback, prevalidate_docs_config, CloneOperations, JsDocsHooksBridge, NativeDocsHooks,
    PrevalidatedDocsHooks, ThreadsafeDocsHooks,
};
use crate::runtime::current_runtime;
use crate::settings::SavedAgentProxyDto;

/// The workflows section of the addon.
#[napi(js_name = "NativeWorkflows")]
#[derive(Default)]
pub struct WorkflowsModule {
    operations: CloneOperations,
}

fn workflows_failure() -> NativeCallResult {
    NativeCallResult::failure("internal", "The workflows database is not open", 500)
}

fn invalid_input(message: impl Into<String>) -> NativeCallResult {
    NativeCallResult::failure("validation", message, 400)
}

#[allow(clippy::result_large_err)]
fn decode<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, NativeCallResult> {
    serde_json::from_str(json).map_err(|error| invalid_input(error.to_string()))
}

fn encode<T: Serialize>(value: T) -> NativeCallResult {
    NativeCallResult::workflows(Ok(value))
}

#[allow(clippy::result_large_err)]
fn decode_update_value(json: &str) -> Result<Value, NativeCallResult> {
    serde_json::from_str(json)
        .map_err(|error| NativeCallResult::failure("validation", error.to_string(), 400))
}

#[allow(clippy::result_large_err)]
fn decode_options(json: &str) -> Result<CreateFromFolderOptions, NativeCallResult> {
    if json.trim().is_empty() {
        return Ok(CreateFromFolderOptions::default());
    }
    serde_json::from_str(json)
        .map_err(|error| NativeCallResult::failure("validation", error.to_string(), 400))
}

#[allow(clippy::result_large_err)]
fn prepare_update_hooks(
    id: &str,
    input: &mut Value,
    docs_hooks: NativeDocsHooks,
    env: Env,
) -> Result<PrevalidatedDocsHooks, NativeCallResult> {
    let bridge = JsDocsHooksBridge::new(docs_hooks, env)
        .map_err(|message| NativeCallResult::failure("validation", message, 400))?;
    let sync_running = bridge
        .is_sync_running(id)
        .map_err(NativeCallResult::projects_error)?;
    let current = current_runtime()
        .ok_or_else(workflows_failure)?
        .projects()
        .get_project(id)
        .map_err(NativeCallResult::projects_error)?;
    if let Some(current) = current {
        let source_is_docs = match input.get("source_type") {
            Some(Value::String(value)) => value == "docs",
            Some(Value::Null) | None => current.source_type == SourceType::Docs,
            Some(_) => false,
        };
        if source_is_docs {
            let raw = match input.get("docs_config") {
                Some(Value::Null) | None => current.docs_config.clone(),
                Some(value) => value.clone(),
            };
            let validated = bridge
                .validate_config(&raw)
                .map_err(NativeCallResult::projects_error)?;
            if let Some(object) = input.as_object_mut() {
                object.insert("docs_config".to_string(), validated.clone());
            }
            return Ok(PrevalidatedDocsHooks::new(Some(validated)).with_sync_running(sync_running));
        }
    }
    Ok(PrevalidatedDocsHooks::new(None).with_sync_running(sync_running))
}

#[allow(clippy::result_large_err)]
fn decode_agent_input(json: &str) -> Result<AgentInput, NativeCallResult> {
    serde_json::from_str(json)
        .map_err(|error| NativeCallResult::failure("validation", error.to_string(), 400))
}

#[allow(clippy::result_large_err)]
fn decode_agent_patch(json: &str) -> Result<AgentPatch, NativeCallResult> {
    serde_json::from_str(json)
        .map_err(|error| NativeCallResult::failure("validation", error.to_string(), 400))
}

#[derive(Serialize)]
struct WarningJson {
    repo_root: PathBuf,
    message: String,
}

impl From<ExcludeSyncWarning> for WarningJson {
    fn from(warning: ExcludeSyncWarning) -> Self {
        Self {
            repo_root: warning.repo_root,
            message: warning.message,
        }
    }
}

#[derive(Serialize)]
struct MutationJson<T> {
    item: T,
    exclude_warnings: Vec<WarningJson>,
}

fn mutation_json<T>(
    result: WorkflowResult<LibraryMutationResult<T>>,
) -> WorkflowResult<MutationJson<T>> {
    result.map(|mutation| MutationJson {
        item: mutation.item,
        exclude_warnings: mutation
            .exclude_warnings
            .into_iter()
            .map(WarningJson::from)
            .collect(),
    })
}

fn warnings_json(
    result: WorkflowResult<Vec<ExcludeSyncWarning>>,
) -> WorkflowResult<Vec<WarningJson>> {
    result.map(|warnings| warnings.into_iter().map(WarningJson::from).collect())
}

#[derive(Serialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
#[allow(clippy::large_enum_variant)]
enum ApplyOutcomeJson {
    Applied {
        item: LibraryItemWithContent,
        exclude_warnings: Vec<WarningJson>,
    },
    Stale {
        proposal_id: String,
        reason: String,
    },
}

fn encode_apply_outcome(outcome: WorkflowResult<ApplyLibraryProposalOutcome>) -> NativeCallResult {
    match outcome {
        Ok(ApplyLibraryProposalOutcome::Applied(LibraryMutationResult {
            item,
            exclude_warnings,
        })) => encode(ApplyOutcomeJson::Applied {
            item,
            exclude_warnings: exclude_warnings
                .into_iter()
                .map(WarningJson::from)
                .collect(),
        }),
        Ok(ApplyLibraryProposalOutcome::Stale {
            proposal_id,
            reason,
        }) => encode(ApplyOutcomeJson::Stale {
            proposal_id,
            reason,
        }),
        Err(error) => NativeCallResult::workflows::<Value>(Err(error)),
    }
}

#[napi]
impl WorkflowsModule {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Deletes a connection after checking project references atomically.
    #[napi]
    pub fn delete_connection(&self, id: String) -> NativeCallResult {
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let result = runtime
            .connections()
            .delete_connection(&id)
            .map(|()| Value::Null);
        NativeCallResult::workflows(result)
    }

    /// Creates a project after validating Git settings through settings.
    #[napi]
    pub fn create_project(
        &self,
        env: Env,
        input_json: String,
        docs_hooks: NativeDocsHooks,
    ) -> NativeCallResult {
        let input: Value = match decode(&input_json) {
            Ok(value) => value,
            Err(error) => return error,
        };
        let hooks = match JsDocsHooksBridge::new(docs_hooks, env) {
            Ok(hooks) => hooks,
            Err(message) => return NativeCallResult::failure("validation", message, 400),
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        NativeCallResult::workflows(runtime.project_workflows().create_project(&input, &hooks))
    }

    /// Updates a project; validates Git settings and resyncs group instructions.
    #[napi]
    pub fn update_project(
        &self,
        env: Env,
        id: String,
        input_json: String,
        docs_hooks: NativeDocsHooks,
    ) -> napi::Result<AsyncBlock<NativeCallResult>> {
        let mut input = match decode_update_value(&input_json) {
            Ok(value) => value,
            Err(error) => return AsyncBlockBuilder::new(async move { Ok(error) }).build(&env),
        };
        let hooks = match prepare_update_hooks(&id, &mut input, docs_hooks, env) {
            Ok(hooks) => hooks,
            Err(error) => return AsyncBlockBuilder::new(async move { Ok(error) }).build(&env),
        };
        let Some(runtime) = current_runtime() else {
            return AsyncBlockBuilder::new(async move { Ok(workflows_failure()) }).build(&env);
        };
        let workflows = runtime.project_workflows();
        let future = async move {
            let result = workflows.update_project(&id, &input, &hooks).await;
            Ok(NativeCallResult::workflows(result))
        };
        AsyncBlockBuilder::new(future).build(&env)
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

    /// Connects or clones a project folder after validating Git and docs data.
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
            return AsyncBlockBuilder::new(async move {
                Ok(NativeCallResult::failure(
                    "bridge",
                    "Unknown project operation",
                    500,
                ))
            })
            .build(&env);
        };
        let mut input: Value = match decode(&input_json) {
            Ok(value) => value,
            Err(error) => return AsyncBlockBuilder::new(async move { Ok(error) }).build(&env),
        };
        let options = match decode_options(&options_json) {
            Ok(options) => options,
            Err(error) => return AsyncBlockBuilder::new(async move { Ok(error) }).build(&env),
        };
        let validated = match prevalidate_docs_config(&docs_hooks, &input) {
            Ok(validated) => validated,
            Err(error) => {
                return AsyncBlockBuilder::new(async move {
                    Ok(NativeCallResult::projects_error(error))
                })
                .build(&env)
            }
        };
        if let Some(validated) = &validated {
            if let Some(object) = input.as_object_mut() {
                object.insert("docs_config".to_string(), validated.clone());
            }
        }
        let Some(runtime) = current_runtime() else {
            return AsyncBlockBuilder::new(async move { Ok(workflows_failure()) }).build(&env);
        };
        let workflows = runtime.project_workflows();
        let hooks = PrevalidatedDocsHooks::new(validated);
        let on_output = output.map(output_callback);
        let future = async move {
            let result = workflows
                .create_project_from_folder(&input, options, &hooks, Some(cancel), on_output)
                .await;
            Ok(NativeCallResult::workflows(result))
        };
        AsyncBlockBuilder::new(future).build(&env)
    }

    /// Creates an agent and resynchronizes instruction files.
    #[napi]
    pub async fn create_agent(&self, input_json: String) -> NativeCallResult {
        let input = match decode_agent_input(&input_json) {
            Ok(input) => input,
            Err(error) => return error,
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        NativeCallResult::workflows(runtime.agent_workflows().create_agent(input).await)
    }

    /// Updates an agent with runtime coordination and layout cleanup.
    #[napi]
    pub async fn update_agent(&self, id: String, patch_json: String) -> NativeCallResult {
        let patch = match decode_agent_patch(&patch_json) {
            Ok(patch) => patch,
            Err(error) => return error,
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        NativeCallResult::workflows(runtime.agent_workflows().update_agent(&id, patch).await)
    }

    /// Deletes an agent with runtime guard, file cleanup and exclude updates.
    #[napi]
    pub async fn delete_agent(&self, id: String) -> NativeCallResult {
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        NativeCallResult::workflows(runtime.agent_workflows().delete_agent(&id).await)
    }

    /// Saves proxy settings and synchronously reconfigures the agent gateway.
    #[napi]
    pub fn save_agent_proxy(
        &self,
        env: Env,
        input_json: String,
        sync_callbacks: Option<NativeExternalVaultCallbacks>,
    ) -> NativeCallResult {
        let input = match decode::<Value>(&input_json) {
            Ok(value) => value,
            Err(error) => return error,
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let external_vault = match sync_callbacks {
            Some(callbacks) => match SyncJsVault::new(callbacks, env) {
                Ok(vault) => Some(vault),
                Err(message) => return NativeCallResult::failure("validation", message, 400),
            },
            None if runtime.external_vault() => {
                return NativeCallResult::failure(
                    "vault_unavailable",
                    "External secret vault callbacks are required",
                    503,
                )
            }
            None => None,
        };
        let result = runtime
            .agent_workflows()
            .save_agent_proxy(
                &input,
                external_vault
                    .as_ref()
                    .map(|vault| vault as &dyn plangent_platform::secrets::SecretVault),
            )
            .map(SavedAgentProxyDto::from);
        NativeCallResult::workflows(result)
    }

    /// Saves, updates or detaches one library item and projects its files.
    #[napi]
    pub async fn save_library_item(&self, input_json: String) -> NativeCallResult {
        let input: SaveLibraryItemInput = match decode(&input_json) {
            Ok(input) => input,
            Err(error) => return error,
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(mutation_json(instructions.save_library_item(input).await))
    }

    /// Applies a pending library proposal; stale snapshots return a separate
    /// committed outcome without changing the item or files.
    #[napi]
    pub async fn apply_library_proposal(
        &self,
        proposal_id: String,
        override_json: Option<String>,
    ) -> NativeCallResult {
        let override_availability = match override_json.as_deref() {
            None => None,
            Some(text) if text.trim().is_empty() || text.trim() == "null" => None,
            Some(text) => match serde_json::from_str::<LibraryAvailability>(text) {
                Ok(value) => Some(value),
                Err(error) => return invalid_input(error.to_string()),
            },
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        encode_apply_outcome(
            instructions
                .apply_library_proposal(&proposal_id, override_availability)
                .await,
        )
    }

    /// Removes an item or excludes it from one project.
    #[napi]
    pub async fn remove_library_item(
        &self,
        id: String,
        project_id: Option<String>,
    ) -> NativeCallResult {
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(mutation_json(
            instructions
                .remove_library_item(&id, project_id.as_deref())
                .await,
        ))
    }

    /// Stores or removes an agent override and resynchronizes its files.
    #[napi]
    pub async fn set_library_override(
        &self,
        item_id: String,
        agent_type: String,
        content: Option<String>,
    ) -> NativeCallResult {
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(mutation_json(
            instructions
                .set_library_override(&item_id, &agent_type, content.as_deref())
                .await,
        ))
    }

    /// Runs a full instruction synchronization and returns best-effort exclude
    /// warnings.
    #[napi]
    pub async fn sync_all_instructions(&self) -> NativeCallResult {
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(warnings_json(instructions.sync_all_instructions().await))
    }

    /// Resynchronizes `.git/info/exclude` for all projects or the selected ids.
    #[napi]
    pub async fn sync_excludes(&self, project_ids_json: Option<String>) -> NativeCallResult {
        let project_ids = match project_ids_json.as_deref() {
            None => None,
            Some(text) if text.trim().is_empty() || text.trim() == "null" => None,
            Some(text) => match decode::<Option<Vec<String>>>(text) {
                Ok(ids) => ids,
                Err(error) => return error,
            },
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(warnings_json(
            instructions.sync_excludes(project_ids.as_deref()).await,
        ))
    }

    /// Materializes project instructions into a new worktree root.
    #[napi]
    pub fn sync_workspace_instructions(
        &self,
        project_id: String,
        root: String,
    ) -> NativeCallResult {
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(
            instructions
                .sync_workspace_instructions(&project_id, Path::new(&root))
                .map(|()| Value::Null),
        )
    }

    /// Applies a pending Assistant settings proposal inside one transaction.
    #[napi]
    pub fn apply_settings_proposal(
        &self,
        env: Env,
        proposal_id: String,
        docs_hooks: NativeDocsHooks,
    ) -> napi::Result<AsyncBlock<NativeCallResult>> {
        let hooks = match ThreadsafeDocsHooks::new(docs_hooks, env) {
            Ok(hooks) => hooks,
            Err(message) => {
                return AsyncBlockBuilder::new(async move {
                    Ok(NativeCallResult::failure("validation", message, 400))
                })
                .build(&env)
            }
        };
        let Some(runtime) = current_runtime() else {
            return AsyncBlockBuilder::new(async move { Ok(workflows_failure()) }).build(&env);
        };
        let workflows = runtime.assistant_workflows();
        let future = async move {
            let result = workflows
                .apply_settings_proposal(&proposal_id, &hooks)
                .await;
            Ok(NativeCallResult::workflows(result))
        };
        AsyncBlockBuilder::new(future).build(&env)
    }

    /// Removes every `plangent-*` file of one agent layout.
    #[napi]
    pub fn cleanup_agent_layout(&self, layout_json: String) -> NativeCallResult {
        let layout: AgentLayoutDescriptor = match decode(&layout_json) {
            Ok(layout) => layout,
            Err(error) => return error,
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(
            instructions
                .cleanup_agent_layout(&layout)
                .map(|()| Value::Null),
        )
    }

    /// Resynchronizes group-inherited instruction files after regrouping.
    #[napi]
    pub async fn resync_after_regroup(
        &self,
        before_json: String,
        after_json: String,
    ) -> NativeCallResult {
        let before: Project = match decode(&before_json) {
            Ok(project) => project,
            Err(error) => return error,
        };
        let after: Project = match decode(&after_json) {
            Ok(project) => project,
            Err(error) => return error,
        };
        let Some(runtime) = current_runtime() else {
            return workflows_failure();
        };
        let instructions = runtime.instructions();
        NativeCallResult::workflows(
            instructions
                .resync_after_regroup(&before, &after)
                .await
                .map(|()| Value::Null),
        )
    }
}
