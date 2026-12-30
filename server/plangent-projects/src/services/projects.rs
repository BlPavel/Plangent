//! Lifecycle of projects, groups and reference sources.
//!
//! The service owns every domain check: unique and well-formed `@keys`,
//! unique canonical folders, group nesting, legacy source visibility, docs
//! settings, managed folder safety and Git metadata validation. Database
//! writes happen only after all checks of a call pass.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{MutexGuard, OnceLock, PoisonError};

use plangent_platform::db::sqlite::SqliteTransaction;
use plangent_utils::slugify::slugify;
use regex::Regex;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::models::{
    Project, ProjectError, ProjectKind, ProjectWithActiveTasks, ProjectsResult, SourceType,
};
use crate::repositories::{
    ActiveTasksCounter, DocsSourceHooks, NewProjectRecord, UpdateProjectRecord,
};

use super::groups;
use super::{integration_to_project, Context};

/// All projects, groups or sources, ordered by name.
pub fn list_projects(ctx: &Context<'_>, kind: Option<ProjectKind>) -> ProjectsResult<Vec<Project>> {
    ctx.repo.list(kind)
}

/// All projects, groups or sources from an active transaction, ordered by name.
pub fn list_projects_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
) -> ProjectsResult<Vec<Project>> {
    ctx.repo.list_in_tx(tx)
}

/// One project by identifier.
pub fn get_project(ctx: &Context<'_>, id: &str) -> ProjectsResult<Option<Project>> {
    ctx.repo.get(id)
}

/// One project by identifier from an active transaction.
pub fn get_project_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    id: &str,
) -> ProjectsResult<Option<Project>> {
    ctx.repo.get_in_tx(tx, id)
}

/// Groups whose generated `README.md` is affected by a project update.
pub fn affected_groups_for_update(before: &Project, after: &Project) -> BTreeSet<String> {
    let mut groups = BTreeSet::new();
    for group in [before.group_id.as_deref(), after.group_id.as_deref()] {
        if let Some(group_id) = group.filter(|value| !value.is_empty()) {
            groups.insert(group_id.to_string());
        }
    }
    if after.kind == ProjectKind::Group && !after.id.is_empty() {
        groups.insert(after.id.clone());
    }
    groups
}

/// One project or source by `@key`.
pub fn get_project_by_key(ctx: &Context<'_>, key: &str) -> ProjectsResult<Option<Project>> {
    ctx.repo.get_by_key(key)
}

/// Projects of a group ordered by name.
pub fn group_members(ctx: &Context<'_>, group_id: &str) -> ProjectsResult<Vec<Project>> {
    ctx.repo.group_members(group_id)
}

/// Whether an integration connection is still referenced.
pub fn is_connection_in_use(ctx: &Context<'_>, connection_id: &str) -> ProjectsResult<bool> {
    ctx.repo.is_connection_in_use(connection_id)
}

/// Clears `default_agent_id` on every project or group that points at the agent.
pub fn clear_default_agent(ctx: &Context<'_>, agent_id: &str) -> ProjectsResult<()> {
    ctx.repo.clear_default_agent(agent_id)
}

/// Projects with the number of their open tasks.
pub fn list_projects_with_active_tasks(
    ctx: &Context<'_>,
    active_tasks: &dyn ActiveTasksCounter,
) -> ProjectsResult<Vec<ProjectWithActiveTasks>> {
    let counts = active_tasks.count_active_by_project()?;
    Ok(ctx
        .repo
        .list(None)?
        .into_iter()
        .map(|project| ProjectWithActiveTasks {
            active_tasks: counts.get(&project.id).copied().unwrap_or(0),
            project,
        })
        .collect())
}

/// Serializes uniqueness checks with project writes.
fn lock_writes<'a>(ctx: &'a Context<'_>) -> MutexGuard<'a, ()> {
    ctx.write_lock
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Creates a project, group or source after validating every invariant.
pub fn create_project(
    ctx: &Context<'_>,
    input: &Value,
    git_settings: &Value,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<Project> {
    let _write_guard = lock_writes(ctx);
    let kind = input_kind(input)?;
    validate_source_visibility(kind, input)?;
    let settings = docs_settings(ctx, input, None, docs_hooks)?;
    let git = git_data(ctx, input, None, Some(git_settings))?;
    let id = Uuid::new_v4().to_string();
    let name = required_name(input, None)?;

    let repo_path = if kind == ProjectKind::Group {
        groups::group_folder(ctx.data_dir, &id)
    } else if settings.source_type == SourceType::Docs {
        source_folder(ctx.data_dir, &id)?
    } else {
        let path = input
            .get("repo_path")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ProjectError::validation("Укажите папку"))?;
        PathBuf::from(path)
    };
    if settings.source_type == SourceType::Docs {
        checked_file(&repo_path, "INDEX.md")?;
    }
    let repo_path = path_text(&repo_path);
    check_path(ctx, kind, &repo_path, None)?;
    let group_id = field_string(input, "group_id");
    check_group(ctx, group_id.as_deref(), kind)?;

    let key = if kind == ProjectKind::Group {
        None
    } else {
        let explicit = input
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let key = match explicit {
            Some(value) => value.to_string(),
            None => unique_key(ctx, &slugify(&name))?,
        };
        check_key(ctx, &key, None)?;
        Some(key)
    };

    let config = input
        .get("config")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let record = NewProjectRecord {
        id: id.clone(),
        kind,
        name,
        key,
        repo_path: repo_path.clone(),
        group_id: group_id.clone(),
        icon: field_string(input, "icon").unwrap_or_default(),
        description: field_string(input, "description").unwrap_or_default(),
        default_agent_id: field_string(input, "default_agent_id"),
        config,
        hide_from_git: !matches!(input.get("hide_from_git"), Some(Value::Bool(false))),
        clone_url: git.clone_url,
        host_project_path: git.host_project_path,
        git_settings: git.settings,
        source_type: settings.source_type,
        connection_id: settings.connection_id,
        docs_config: settings.config,
        docs_selection: settings.selection,
    };
    ctx.repo.with_write_transaction(&mut |tx| {
        ensure_connection_in_tx(ctx, tx, record.connection_id.as_deref())?;
        ctx.repo.insert_in_tx(tx, &record)
    })?;

    if settings.source_type == SourceType::Docs {
        fs::create_dir_all(&repo_path)?;
    }
    if kind == ProjectKind::Group {
        groups::write_group_readme(ctx, &id)?;
    }
    if let Some(group) = group_id.as_deref().filter(|value| !value.is_empty()) {
        groups::write_group_readme(ctx, group)?;
    }
    ctx.repo
        .get(&id)?
        .ok_or_else(|| ProjectError::internal("created project disappeared"))
}

/// Updates an existing project strictly inside the supplied transaction.
///
/// Filesystem side effects (`README.md`) are owned by the workflow after
/// commit; every read and write goes through `tx` without acquiring the
/// SQLite database mutex again.
pub fn update_project_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    id: &str,
    input: &Value,
    git_settings: Option<&Value>,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<Option<Project>> {
    let Some(current) = ctx.repo.get_in_tx(tx, id)? else {
        return Ok(None);
    };
    validate_source_visibility(current.kind, input)?;
    if docs_hooks.is_sync_running(id)? {
        return Err(ProjectError::validation(
            "Cancel sync before changing the source",
        ));
    }
    let settings = docs_settings_in_tx(ctx, tx, input, Some(&current), docs_hooks)?;
    let git = git_data(ctx, input, Some(&current), git_settings)?;
    let name = required_name(input, Some(&current.name))?;

    let group_id = merged_string(input, "group_id", current.group_id.clone());
    let icon = merged_string(input, "icon", Some(current.icon.clone())).unwrap_or_default();
    let description =
        merged_string(input, "description", Some(current.description.clone())).unwrap_or_default();
    let default_agent_id =
        merged_string(input, "default_agent_id", current.default_agent_id.clone());
    let config = match input.get("config") {
        Some(Value::Null) | None => current.config.clone(),
        Some(value) => value.clone(),
    };
    let hide_from_git = match input.get("hide_from_git") {
        Some(Value::Bool(value)) => *value,
        Some(Value::Null) => false,
        Some(_) => true,
        None => current.hide_from_git,
    };

    let mut repo_path = current.repo_path.clone();
    if input
        .get("repo_path")
        .is_some_and(|value| value.as_str().is_some())
    {
        repo_path = input["repo_path"].as_str().unwrap_or_default().to_string();
    }
    if settings.source_type == SourceType::Docs {
        repo_path = path_text(&source_folder(ctx.data_dir, id)?);
    }
    if current.kind == ProjectKind::Group {
        repo_path = current.repo_path.clone();
    }

    let key = if current.kind == ProjectKind::Group {
        None
    } else {
        let key = match input.get("key") {
            Some(Value::String(value)) => value.trim().to_string(),
            Some(_) => String::new(),
            None => current.key.clone().unwrap_or_default(),
        };
        check_key_in_tx(ctx, tx, &key, Some(id))?;
        if repo_path != current.repo_path {
            check_path_in_tx(ctx, tx, current.kind, &repo_path, Some(id))?;
        }
        Some(key)
    };
    if group_id.as_deref() == Some(id) {
        return Err(ProjectError::validation(
            "Группа не может входить в саму себя",
        ));
    }
    check_group_in_tx(ctx, tx, group_id.as_deref(), current.kind)?;
    let previous_group = current
        .group_id
        .as_deref()
        .filter(|value| !value.is_empty());
    let next_group = group_id.as_deref().filter(|value| !value.is_empty());
    if previous_group != next_group {
        ensure_no_active_multitasks_in_tx(ctx, tx, id, "Нельзя перенести проект в другую группу")?;
    }

    let record = UpdateProjectRecord {
        name,
        key,
        repo_path,
        group_id: group_id.clone(),
        icon,
        description,
        default_agent_id,
        config,
        hide_from_git,
        clone_url: git.clone_url,
        host_project_path: git.host_project_path,
        git_settings: git.settings,
        source_type: settings.source_type,
        connection_id: settings.connection_id,
        docs_config: settings.config,
        docs_selection: settings.selection,
    };
    ensure_connection_in_tx(ctx, tx, record.connection_id.as_deref())?;
    ctx.repo.update_in_tx(tx, id, &record)?;
    ctx.repo.get_in_tx(tx, id)
}

/// Updates an existing project; `None` when the identifier is unknown.
pub fn update_project(
    ctx: &Context<'_>,
    id: &str,
    input: &Value,
    git_settings: Option<&Value>,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<Option<Project>> {
    let _write_guard = lock_writes(ctx);
    let Some(current) = ctx.repo.get(id)? else {
        return Ok(None);
    };
    validate_source_visibility(current.kind, input)?;
    if docs_hooks.is_sync_running(id)? {
        return Err(ProjectError::validation(
            "Cancel sync before changing the source",
        ));
    }
    let settings = docs_settings(ctx, input, Some(&current), docs_hooks)?;
    let git = git_data(ctx, input, Some(&current), git_settings)?;
    let name = required_name(input, Some(&current.name))?;

    let group_id = merged_string(input, "group_id", current.group_id.clone());
    let icon = merged_string(input, "icon", Some(current.icon.clone())).unwrap_or_default();
    let description =
        merged_string(input, "description", Some(current.description.clone())).unwrap_or_default();
    let default_agent_id =
        merged_string(input, "default_agent_id", current.default_agent_id.clone());
    let config = match input.get("config") {
        Some(Value::Null) | None => current.config.clone(),
        Some(value) => value.clone(),
    };
    let hide_from_git = match input.get("hide_from_git") {
        Some(Value::Bool(value)) => *value,
        Some(Value::Null) => false,
        Some(_) => true,
        None => current.hide_from_git,
    };

    let mut repo_path = current.repo_path.clone();
    if input
        .get("repo_path")
        .is_some_and(|value| value.as_str().is_some())
    {
        repo_path = input["repo_path"].as_str().unwrap_or_default().to_string();
    }
    if settings.source_type == SourceType::Docs {
        repo_path = path_text(&source_folder(ctx.data_dir, id)?);
    }
    if current.kind == ProjectKind::Group {
        repo_path = current.repo_path.clone();
    }

    let key = if current.kind == ProjectKind::Group {
        None
    } else {
        let key = match input.get("key") {
            Some(Value::String(value)) => value.trim().to_string(),
            Some(_) => String::new(),
            None => current.key.clone().unwrap_or_default(),
        };
        check_key(ctx, &key, Some(id))?;
        if repo_path != current.repo_path {
            check_path(ctx, current.kind, &repo_path, Some(id))?;
        }
        Some(key)
    };
    if group_id.as_deref() == Some(id) {
        return Err(ProjectError::validation(
            "Группа не может входить в саму себя",
        ));
    }
    check_group(ctx, group_id.as_deref(), current.kind)?;
    let previous_group = current
        .group_id
        .as_deref()
        .filter(|value| !value.is_empty());
    let next_group = group_id.as_deref().filter(|value| !value.is_empty());
    if previous_group != next_group {
        ensure_no_active_multitasks(ctx, id, "Нельзя перенести проект в другую группу")?;
    }

    let record = UpdateProjectRecord {
        name,
        key,
        repo_path,
        group_id: group_id.clone(),
        icon,
        description,
        default_agent_id,
        config,
        hide_from_git,
        clone_url: git.clone_url,
        host_project_path: git.host_project_path,
        git_settings: git.settings,
        source_type: settings.source_type,
        connection_id: settings.connection_id,
        docs_config: settings.config,
        docs_selection: settings.selection,
    };
    ctx.repo.with_write_transaction(&mut |tx| {
        ensure_connection_in_tx(ctx, tx, record.connection_id.as_deref())?;
        ctx.repo.update_in_tx(tx, id, &record)
    })?;

    let mut groups_to_refresh = BTreeSet::new();
    groups_to_refresh.insert(current.group_id.clone());
    groups_to_refresh.insert(group_id);
    if current.kind == ProjectKind::Group {
        groups_to_refresh.insert(Some(id.to_string()));
    }
    for group in groups_to_refresh.into_iter().flatten() {
        if !group.is_empty() {
            groups::write_group_readme(ctx, &group)?;
        }
    }
    ctx.repo.get(id)
}

/// Deletes a project; `false` when the identifier is unknown.
///
/// Deleting a group keeps its projects (they leave the group). Only the
/// service folders Plangent created itself are removed.
pub fn delete_project(
    ctx: &Context<'_>,
    id: &str,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<bool> {
    let Some(current) = ctx.repo.get(id)? else {
        return Ok(false);
    };
    if docs_hooks.is_sync_running(id)? {
        return Err(ProjectError::validation(
            "Cancel sync before deleting the source",
        ));
    }
    ensure_no_active_multitasks(ctx, id, "Нельзя удалить проект")?;
    if current.source_type == SourceType::Docs {
        let root = source_folder(ctx.data_dir, id)?;
        if resolved_text(&current.repo_path)? != resolved_text(&path_text(&root))?
            || is_symlink(&root)?
        {
            return Err(ProjectError::validation("Unsafe managed source directory"));
        }
        check_ancestors_are_not_symlinks(&root)?;
        remove_path_force(&root)?;
    }
    let mut group_folder_to_remove = None;
    if current.kind == ProjectKind::Group {
        let folder = groups::group_folder(ctx.data_dir, id);
        if resolved_text(&current.repo_path)? == resolved_text(&path_text(&folder))? {
            if is_symlink(&folder)? || check_ancestors_are_not_symlinks(&folder).is_err() {
                return Err(ProjectError::validation("Unsafe managed group directory"));
            }
            group_folder_to_remove = Some(folder);
        }
    }
    let deleted = ctx.repo.delete(id)?;
    if let Some(folder) = group_folder_to_remove {
        remove_path_force(&folder)?;
    }
    if let Some(group) = current
        .group_id
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        groups::write_group_readme(ctx, group)?;
    }
    Ok(deleted)
}

/// Verifies inside `tx` that a referenced integration connection exists.
pub(crate) fn ensure_connection_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    connection_id: Option<&str>,
) -> ProjectsResult<()> {
    let Some(connection_id) = connection_id.filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    let exists = ctx
        .integrations
        .connection_exists_in_tx(tx, connection_id)
        .map_err(integration_to_project)?;
    if !exists {
        return Err(ProjectError::Integration {
            code: "not_found".to_string(),
            message: "Not found".to_string(),
            status: 404,
        });
    }
    Ok(())
}

/// Rejects changing or deleting a project that participates in an open multitask.
fn ensure_no_active_multitasks(
    ctx: &Context<'_>,
    project_id: &str,
    action: &str,
) -> ProjectsResult<()> {
    let active = ctx.active_tasks.active_multitasks_for_project(project_id)?;
    active_multitask_conflict(active, action)
}

fn ensure_no_active_multitasks_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    project_id: &str,
    action: &str,
) -> ProjectsResult<()> {
    let active = ctx
        .active_tasks
        .active_multitasks_for_project_in_tx(tx, project_id)?;
    active_multitask_conflict(active, action)
}

fn active_multitask_conflict(active: Vec<(String, String)>, action: &str) -> ProjectsResult<()> {
    if active.is_empty() {
        return Ok(());
    }
    let keys = active
        .into_iter()
        .map(|(_, key)| key)
        .collect::<Vec<_>>()
        .join(", ");
    Err(ProjectError::Conflict {
        message: format!("{action}: он участвует в открытых мультизадачах {keys}"),
    })
}

/// Text of a managed docs source folder: `DATA_DIR/sources/<id>`.
pub fn source_folder(data_dir: &Path, id: &str) -> ProjectsResult<PathBuf> {
    if id.is_empty() || !id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-') {
        return Err(ProjectError::validation("Invalid source id"));
    }
    Ok(data_dir.join("sources").join(id))
}

/// Rejects symlinks, escapes and invalid names of managed files.
///
/// Mirrors `checkedFile(repoPath, 'INDEX.md')` of the Node sync engine: the
/// root, every existing ancestor and every existing path component must be a
/// real directory, and `..` components are forbidden.
pub fn checked_file(root: &Path, relative: &str) -> ProjectsResult<PathBuf> {
    if relative.is_empty()
        || Path::new(relative).is_absolute()
        || relative.contains('\\')
        || relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ProjectError::validation("Invalid managed file path"));
    }
    let absolute_root = absolute_path(root)?;
    let file = absolute_path(&absolute_root.join(relative))?;
    if !file.starts_with(&absolute_root) {
        return Err(ProjectError::validation(
            "Managed file escaped source directory",
        ));
    }
    // Reject symlinks, including existing ancestors of the managed root.
    let mut ancestor = absolute_root.clone();
    loop {
        if is_symlink(&ancestor)? {
            return Err(ProjectError::validation(
                "Managed directory must not contain symlinks",
            ));
        }
        let Some(parent) = ancestor.parent() else {
            break;
        };
        if parent == ancestor {
            break;
        }
        ancestor = parent.to_path_buf();
    }
    let mut current = absolute_root;
    for part in relative.split('/') {
        current = current.join(part);
        if is_symlink(&current)? {
            return Err(ProjectError::validation(
                "Managed directory must not contain symlinks",
            ));
        }
    }
    Ok(file)
}

/// Vendored `sourceFolder` guard: reject symlinks in the whole ancestor chain.
pub(crate) fn check_ancestors_are_not_symlinks(root: &Path) -> ProjectsResult<()> {
    let mut ancestor = root.to_path_buf();
    loop {
        if is_symlink(&ancestor)? {
            return Err(ProjectError::validation("Unsafe managed source directory"));
        }
        let Some(parent) = ancestor.parent() else {
            break;
        };
        if parent == ancestor {
            break;
        }
        ancestor = parent.to_path_buf();
    }
    Ok(())
}

pub(crate) fn is_symlink(path: &Path) -> ProjectsResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.file_type().is_symlink()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ProjectError::from(error)),
    }
}

pub(crate) fn remove_path_force(path: &Path) -> ProjectsResult<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(ProjectError::from(error)),
    };
    if metadata.file_type().is_symlink() {
        remove_link(path, metadata.is_dir())?;
    } else if metadata.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn remove_link(path: &Path, is_directory: bool) -> ProjectsResult<()> {
    #[cfg(windows)]
    {
        if is_directory {
            fs::remove_dir(path)?;
            return Ok(());
        }
    }
    let _ = is_directory;
    fs::remove_file(path)?;
    Ok(())
}

/// Absolute lexically normalized path (without resolving symlinks), matching
/// Node's `path.resolve`: relative paths join the working directory and `.` /
/// `..` segments are folded.
pub(crate) fn absolute_path(path: &Path) -> ProjectsResult<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    Ok(lexical_normalize(&joined))
}

/// Folds `.` and `..` path components without touching the filesystem.
pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Canonical path used for duplicate-folder checks: `realpath` when the
/// folder exists, lexically absolute otherwise; case-insensitive on Windows.
pub(crate) fn canonical_for_compare(path: &str) -> ProjectsResult<String> {
    let path = Path::new(path);
    let resolved = if path.exists() {
        strip_verbatim(fs::canonicalize(path)?)
    } else {
        absolute_path(path)?
    };
    let text = resolved.to_string_lossy().into_owned();
    #[cfg(windows)]
    let text = text.to_lowercase();
    Ok(text)
}

pub(crate) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn resolved_text(path: &str) -> ProjectsResult<String> {
    Ok(
        strip_verbatim(absolute_path(Path::new(path))?.to_path_buf())
            .to_string_lossy()
            .into_owned(),
    )
}

pub(crate) fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

fn key_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9._-]*$").expect("valid key pattern"))
}

pub(crate) fn check_key(
    ctx: &Context<'_>,
    key: &str,
    except_id: Option<&str>,
) -> ProjectsResult<()> {
    if !key_pattern().is_match(key) {
        return Err(ProjectError::validation(
            "Ключ: латиница в нижнем регистре, цифры, «-», «.» и «_»",
        ));
    }
    if let Some(taken) = ctx.repo.get_by_key(key)? {
        if Some(taken.id.as_str()) != except_id {
            return Err(ProjectError::validation(format!(
                "Ключ «{key}» уже занят: {}",
                taken.name
            )));
        }
    }
    Ok(())
}

fn check_key_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    key: &str,
    except_id: Option<&str>,
) -> ProjectsResult<()> {
    if !key_pattern().is_match(key) {
        return Err(ProjectError::validation(
            "Ключ: латиница в нижнем регистре, цифры, «-», «.» и «_»",
        ));
    }
    if let Some(taken) = ctx.repo.get_by_key_in_tx(tx, key)? {
        if Some(taken.id.as_str()) != except_id {
            return Err(ProjectError::validation(format!(
                "Ключ «{key}» уже занят: {}",
                taken.name
            )));
        }
    }
    Ok(())
}

fn unique_key(ctx: &Context<'_>, base: &str) -> ProjectsResult<String> {
    let mut key = base.to_string();
    let mut suffix = 2;
    while ctx.repo.get_by_key(&key)?.is_some() {
        key = format!("{base}-{suffix}");
        suffix += 1;
    }
    Ok(key)
}

pub(crate) fn check_path(
    ctx: &Context<'_>,
    kind: ProjectKind,
    repo_path: &str,
    except_id: Option<&str>,
) -> ProjectsResult<()> {
    if kind == ProjectKind::Group {
        return Ok(());
    }
    let resolved = canonical_for_compare(repo_path)?;
    let twin = ctx.repo.list(None)?.into_iter().find(|project| {
        Some(project.id.as_str()) != except_id
            && project.kind != ProjectKind::Group
            && canonical_for_compare(&project.repo_path)
                .map(|candidate| candidate == resolved)
                .unwrap_or(false)
    });
    if let Some(twin) = twin {
        let key = twin.key.as_deref().unwrap_or_default();
        let message = if twin.kind == ProjectKind::Source {
            format!("Эта папка уже добавлена как справочник @{key}")
        } else {
            format!(
                "Эта папка уже добавлена как проект «{}» — ссылайтесь на неё как @{key}",
                twin.name
            )
        };
        return Err(ProjectError::validation(message));
    }
    Ok(())
}

fn check_path_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    kind: ProjectKind,
    repo_path: &str,
    except_id: Option<&str>,
) -> ProjectsResult<()> {
    if kind == ProjectKind::Group {
        return Ok(());
    }
    let resolved = canonical_for_compare(repo_path)?;
    let twin = ctx.repo.list_in_tx(tx)?.into_iter().find(|project| {
        Some(project.id.as_str()) != except_id
            && project.kind != ProjectKind::Group
            && canonical_for_compare(&project.repo_path)
                .map(|candidate| candidate == resolved)
                .unwrap_or(false)
    });
    if let Some(twin) = twin {
        let key = twin.key.as_deref().unwrap_or_default();
        let message = if twin.kind == ProjectKind::Source {
            format!("Эта папка уже добавлена как справочник @{key}")
        } else {
            format!(
                "Эта папка уже добавлена как проект «{}» — ссылайтесь на неё как @{key}",
                twin.name
            )
        };
        return Err(ProjectError::validation(message));
    }
    Ok(())
}

pub(crate) fn check_group(
    ctx: &Context<'_>,
    group_id: Option<&str>,
    kind: ProjectKind,
) -> ProjectsResult<()> {
    let Some(group_id) = group_id.filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    if kind != ProjectKind::Project {
        return Err(ProjectError::validation(
            "В группу можно добавить только проект",
        ));
    }
    if ctx.repo.get(group_id)?.map(|group| group.kind) != Some(ProjectKind::Group) {
        return Err(ProjectError::validation("Группа не найдена"));
    }
    Ok(())
}

fn check_group_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: Option<&str>,
    kind: ProjectKind,
) -> ProjectsResult<()> {
    let Some(group_id) = group_id.filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    if kind != ProjectKind::Project {
        return Err(ProjectError::validation(
            "В группу можно добавить только проект",
        ));
    }
    if ctx.repo.get_in_tx(tx, group_id)?.map(|group| group.kind) != Some(ProjectKind::Group) {
        return Err(ProjectError::validation("Группа не найдена"));
    }
    Ok(())
}

pub(crate) fn input_kind(input: &Value) -> ProjectsResult<ProjectKind> {
    match input.get("kind") {
        None | Some(Value::Null) => Ok(ProjectKind::Project),
        Some(Value::String(value)) => value
            .parse()
            .map_err(|_| ProjectError::validation("Invalid project kind")),
        Some(_) => Err(ProjectError::validation("Invalid project kind")),
    }
}

pub(crate) fn validate_source_visibility(kind: ProjectKind, input: &Value) -> ProjectsResult<()> {
    if kind != ProjectKind::Source {
        return Ok(());
    }
    let has_targets = input.get("targets").is_some();
    let has_legacy_visibility = input
        .get("config")
        .and_then(Value::as_object)
        .is_some_and(|config| config.contains_key("available_everywhere"));
    if has_targets || has_legacy_visibility {
        return Err(ProjectError::validation(
            "Справочники подключаются только вручную через @упоминание",
        ));
    }
    Ok(())
}

fn required_name(input: &Value, current: Option<&str>) -> ProjectsResult<String> {
    let name = match input.get("name") {
        Some(Value::String(value)) => value.trim().to_string(),
        Some(Value::Null) => String::new(),
        Some(_) => String::new(),
        None => current.unwrap_or_default().trim().to_string(),
    };
    if name.is_empty() {
        return Err(ProjectError::validation("Укажите название"));
    }
    Ok(name)
}

/// Reads a string field; `null` and non-strings read as absent.
fn field_string(input: &Value, key: &str) -> Option<String> {
    input.get(key).and_then(Value::as_str).map(str::to_string)
}

/// Merge semantics of the Node code: absent keeps `current`, `null` clears,
/// a string replaces.
fn merged_string(input: &Value, key: &str, current: Option<String>) -> Option<String> {
    match input.get(key) {
        None => current,
        Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => current,
    }
}

pub(crate) struct DocsSettings {
    pub(crate) source_type: SourceType,
    pub(crate) connection_id: Option<String>,
    pub(crate) config: Value,
    pub(crate) selection: Vec<crate::models::DocsSelection>,
}

pub(crate) fn docs_settings(
    ctx: &Context<'_>,
    input: &Value,
    current: Option<&Project>,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<DocsSettings> {
    docs_settings_with(input, current, docs_hooks, &mut |connection| {
        ctx.integrations
            .require_connection(connection)
            .map(|_| ())
            .map_err(integration_to_project)
    })
}

fn docs_settings_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    input: &Value,
    current: Option<&Project>,
    docs_hooks: &dyn DocsSourceHooks,
) -> ProjectsResult<DocsSettings> {
    docs_settings_with(input, current, docs_hooks, &mut |connection| {
        let exists = ctx
            .integrations
            .connection_exists_in_tx(tx, connection)
            .map_err(integration_to_project)?;
        if exists {
            Ok(())
        } else {
            Err(ProjectError::Integration {
                code: "not_found".to_string(),
                message: "Not found".to_string(),
                status: 404,
            })
        }
    })
}

fn docs_settings_with(
    input: &Value,
    current: Option<&Project>,
    docs_hooks: &dyn DocsSourceHooks,
    ensure_connection: &mut dyn FnMut(&str) -> ProjectsResult<()>,
) -> ProjectsResult<DocsSettings> {
    let source_type = match input.get("source_type") {
        Some(Value::String(value)) => value
            .parse()
            .map_err(|_| ProjectError::validation("Invalid source type"))?,
        Some(Value::Null) | None => current
            .map(|project| project.source_type)
            .unwrap_or_default(),
        Some(_) => return Err(ProjectError::validation("Invalid source type")),
    };
    if let Some(current) = current {
        if source_type != current.source_type {
            return Err(ProjectError::validation("Source type cannot be changed"));
        }
    }

    if source_type != SourceType::Docs {
        let connection = match input.get("connection_id") {
            None => current.and_then(|project| project.connection_id.clone()),
            Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.clone()),
            Some(_) => {
                return Err(ProjectError::validation("Invalid connection id"));
            }
        };
        if let Some(connection) = connection.as_deref().filter(|value| !value.is_empty()) {
            ensure_connection(connection)?;
        }
        return Ok(DocsSettings {
            source_type,
            connection_id: connection,
            config: json!({}),
            selection: Vec::new(),
        });
    }

    let kind = current.map(|project| project.kind).or_else(|| {
        input
            .get("kind")
            .and_then(Value::as_str)
            .and_then(|value| value.parse().ok())
    });
    if kind != Some(ProjectKind::Source) {
        return Err(ProjectError::validation(
            "Docs type is only for reference sources",
        ));
    }
    let connection = match input.get("connection_id") {
        Some(Value::String(value)) => Some(value.clone()),
        Some(Value::Null) | None => current.and_then(|project| project.connection_id.clone()),
        Some(_) => {
            return Err(ProjectError::validation("Invalid connection id"));
        }
    }
    .filter(|value| !value.is_empty())
    .ok_or_else(|| ProjectError::validation("Choose a connection"))?;
    ensure_connection(&connection)?;

    let config_input = match input.get("docs_config") {
        Some(Value::Null) | None => current
            .map(|project| project.docs_config.clone())
            .unwrap_or(Value::Null),
        Some(value) => value.clone(),
    };
    let config = docs_hooks.validate_config(&config_input)?;
    let selection = match input.get("docs_selection") {
        Some(Value::Null) | None => current
            .map(|project| serde_json::to_value(&project.docs_selection))
            .transpose()?
            .unwrap_or_else(|| json!([])),
        Some(value) => value.clone(),
    };
    let selection = parse_docs_selection(&selection)?;
    Ok(DocsSettings {
        source_type,
        connection_id: Some(connection),
        config,
        selection,
    })
}

fn parse_docs_selection(value: &Value) -> ProjectsResult<Vec<crate::models::DocsSelection>> {
    let Some(items) = value.as_array() else {
        return Err(ProjectError::validation("Invalid document selection"));
    };
    if items.len() > 10_000 {
        return Err(ProjectError::validation("Invalid document selection"));
    }
    items
        .iter()
        .map(|item| {
            let object = item
                .as_object()
                .ok_or_else(|| ProjectError::validation("Invalid document selection"))?;
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty() && value.chars().count() <= 512)
                .ok_or_else(|| ProjectError::validation("Invalid document selection"))?;
            let include_descendants = object
                .get("include_descendants")
                .and_then(Value::as_bool)
                .ok_or_else(|| ProjectError::validation("Invalid document selection"))?;
            let excluded_ids = match object.get("excluded_ids") {
                None => None,
                Some(Value::Array(values)) => {
                    let mut excluded = Vec::with_capacity(values.len());
                    for value in values {
                        let id = value
                            .as_str()
                            .filter(|value| !value.is_empty() && value.chars().count() <= 512)
                            .ok_or_else(|| {
                                ProjectError::validation("Invalid document selection")
                            })?;
                        excluded.push(id.to_string());
                    }
                    Some(excluded)
                }
                Some(_) => return Err(ProjectError::validation("Invalid document selection")),
            };
            Ok(crate::models::DocsSelection {
                id: id.to_string(),
                include_descendants,
                excluded_ids,
            })
        })
        .collect()
}

pub(crate) struct GitData {
    pub(crate) clone_url: String,
    pub(crate) host_project_path: String,
    pub(crate) settings: Value,
}

pub(crate) fn git_data(
    ctx: &Context<'_>,
    input: &Value,
    current: Option<&Project>,
    validated_git_settings: Option<&Value>,
) -> ProjectsResult<GitData> {
    let clone_url = git_field(
        input,
        "clone_url",
        current.map(|project| &project.clone_url),
    )?;
    let host_project_path = git_field(
        input,
        "host_project_path",
        current.map(|project| &project.host_project_path),
    )?;
    let settings = match validated_git_settings {
        Some(settings) => settings.clone(),
        None => current
            .map(|project| project.git_settings.clone())
            .unwrap_or_else(|| json!({})),
    };
    let clone_url = public_url(ctx, &clone_url);
    Ok(GitData {
        clone_url,
        host_project_path,
        settings,
    })
}

/// A remote address without credentials; local paths stay as they are.
pub(crate) fn public_url(ctx: &Context<'_>, raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    ctx.parse_remote_url(raw)
        .map(|remote| remote.public)
        .unwrap_or_else(|| raw.to_string())
}

fn git_field(input: &Value, key: &str, current: Option<&String>) -> ProjectsResult<String> {
    let value = match input.get(key) {
        None => current.cloned().unwrap_or_default(),
        Some(Value::String(value)) => value.clone(),
        // `null` and non-strings are not valid Git metadata in the Node code.
        Some(_) => return Err(ProjectError::validation("Invalid git data")),
    };
    if value.chars().count() > 4096 {
        return Err(ProjectError::validation("Invalid git data"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::sqlite::{init_sqlite_schema, SqliteProjectsRepository};
    use crate::repositories::ProjectsRepository;
    use crate::test_support::TestEnv;
    use plangent_platform::db::sqlite::SqliteDatabase;

    fn env() -> TestEnv {
        TestEnv::new()
    }

    fn docs_input(_env: &TestEnv, name: &str, connection: &str) -> Value {
        json!({
            "kind": "source",
            "source_type": "docs",
            "name": name,
            "connection_id": connection,
            "docs_config": { "root": "1" },
            "docs_selection": [{ "id": "1", "include_descendants": true }],
        })
    }

    #[test]
    fn creates_a_project_with_a_slugified_key() {
        let env = env();
        let folder = env.folder("orders");
        let project = env
            .create_project(&json!({ "name": "Заказы", "repo_path": folder }), &env.docs)
            .expect("create");
        assert_eq!(project.key.as_deref(), Some("zakazy"));
        assert_eq!(project.kind, ProjectKind::Project);
        assert_eq!(project.source_type, SourceType::Folder);
        assert!(project.hide_from_git);
        assert_eq!(project.config, json!({}));
    }

    #[test]
    fn unique_keys_get_numeric_suffixes() {
        let env = env();
        let first = env
            .create_project(
                &json!({ "name": "Project", "repo_path": env.folder("one") }),
                &env.docs,
            )
            .unwrap();
        let second = env
            .create_project(
                &json!({ "name": "Project", "repo_path": env.folder("two") }),
                &env.docs,
            )
            .unwrap();
        assert_eq!(first.key.as_deref(), Some("project"));
        assert_eq!(second.key.as_deref(), Some("project-2"));
        let third = env
            .create_project(
                &json!({ "name": "Other", "key": "project", "repo_path": env.folder("three") }),
                &env.docs,
            )
            .unwrap_err();
        assert!(uno_error(&third).contains("уже занят"));
    }

    fn uno_error(error: &ProjectError) -> String {
        error.to_string()
    }

    #[test]
    fn rejects_invalid_keys_and_names() {
        let env = env();
        let invalid = env
            .create_project(
                &json!({ "name": "Bad", "key": "Bad Key", "repo_path": env.folder("bad") }),
                &env.docs,
            )
            .unwrap_err();
        assert!(invalid.to_string().contains("Ключ"));
        let unnamed = env
            .create_project(&json!({ "repo_path": env.folder("unnamed") }), &env.docs)
            .unwrap_err();
        assert_eq!(unnamed.to_string(), "Укажите название");
        let no_folder = env
            .create_project(&json!({ "name": "No folder" }), &env.docs)
            .unwrap_err();
        assert_eq!(no_folder.to_string(), "Укажите папку");
    }

    #[test]
    fn rejects_duplicate_folders_of_projects_and_sources() {
        let env = env();
        let folder = env.folder("shared");
        let project = env
            .create_project(
                &json!({ "name": "Project", "repo_path": folder }),
                &env.docs,
            )
            .unwrap();
        let duplicate = env
            .create_project(&json!({ "name": "Other", "repo_path": folder }), &env.docs)
            .unwrap_err();
        assert!(duplicate.to_string().contains("@project"));
        let source = env
            .create_project(
                &json!({ "kind": "source", "name": "Source", "repo_path": env.folder("source") }),
                &env.docs,
            )
            .unwrap();
        let duplicate_source = env
            .create_project(
                &json!({ "kind": "source", "name": "Again", "repo_path": source.repo_path }),
                &env.docs,
            )
            .unwrap_err();
        assert!(duplicate_source.to_string().contains("@source"));
        let _ = project;
    }

    #[cfg(windows)]
    #[test]
    fn duplicate_folder_check_is_case_insensitive_on_windows() {
        let env = env();
        let folder = env.folder("Case");
        env.create_project(&json!({ "name": "Case", "repo_path": folder }), &env.docs)
            .unwrap();
        let upper = folder.to_uppercase();
        let error = env
            .create_project(&json!({ "name": "Other", "repo_path": upper }), &env.docs)
            .unwrap_err();
        assert!(error.to_string().contains("уже добавлена"));
    }

    #[test]
    fn groups_own_a_managed_folder_and_readme() {
        let env = env();
        let group = env
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        assert_eq!(group.key, None);
        assert_eq!(group.repo_path, env.groups_folder(&group.id));
        assert!(Path::new(&group.repo_path).join("README.md").exists());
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
        assert_eq!(member.group_id.as_deref(), Some(group.id.as_str()));
        let readme = fs::read_to_string(Path::new(&group.repo_path).join("README.md")).unwrap();
        assert!(readme.contains("@member"));
        assert!(readme.contains("Member"));
    }

    #[test]
    fn only_projects_can_join_a_group() {
        let env = env();
        let group = env
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        let source = env
            .create_project(
                &json!({
                    "kind": "source",
                    "name": "Source",
                    "repo_path": env.folder("source"),
                    "group_id": group.id,
                }),
                &env.docs,
            )
            .unwrap_err();
        assert_eq!(source.to_string(), "В группу можно добавить только проект");
        let missing = env
            .create_project(
                &json!({
                    "name": "Member",
                    "repo_path": env.folder("member"),
                    "group_id": "missing",
                }),
                &env.docs,
            )
            .unwrap_err();
        assert_eq!(missing.to_string(), "Группа не найдена");
    }

    #[test]
    fn sources_reject_legacy_visibility_fields() {
        let env = env();
        let targets = env
            .create_project(
                &json!({
                    "kind": "source",
                    "name": "Source",
                    "repo_path": env.folder("source"),
                    "targets": [],
                }),
                &env.docs,
            )
            .unwrap_err();
        assert!(targets.to_string().contains("только вручную"));
        let config = env
            .create_project(
                &json!({
                    "kind": "source",
                    "name": "Source",
                    "repo_path": env.folder("source"),
                    "config": { "available_everywhere": true },
                }),
                &env.docs,
            )
            .unwrap_err();
        assert!(config.to_string().contains("только вручную"));
    }

    #[test]
    fn docs_sources_require_a_known_connection_and_create_their_folder() {
        let env = env();
        let missing = env
            .create_project(
                &json!({
                    "kind": "source",
                    "source_type": "docs",
                    "name": "Docs",
                }),
                &env.docs,
            )
            .unwrap_err();
        assert_eq!(missing.to_string(), "Choose a connection");

        env.insert_connection("connection");
        let unknown = env
            .create_project(&docs_input(&env, "Docs", "other"), &env.docs)
            .unwrap_err();
        assert_eq!(unknown.code(), "not_found");
        assert!(env.projects.list_projects(None).unwrap().is_empty());

        let docs = env
            .create_project(&docs_input(&env, "Docs", "connection"), &env.docs)
            .unwrap();
        assert_eq!(docs.source_type, SourceType::Docs);
        assert_eq!(docs.repo_path, env.sources_folder(&docs.id));
        assert!(Path::new(&docs.repo_path).is_dir());
        assert_eq!(docs.docs_config, json!({ "root": "1" }));
        assert_eq!(docs.docs_selection.len(), 1);
        assert_eq!(env.docs.validated.lock().unwrap().len(), 1);
    }

    #[test]
    fn docs_type_is_only_for_sources() {
        let env = env();
        env.insert_connection("connection");
        let error = env
            .create_project(
                &json!({
                    "kind": "project",
                    "source_type": "docs",
                    "name": "Project",
                    "connection_id": "connection",
                }),
                &env.docs,
            )
            .unwrap_err();
        assert_eq!(error.to_string(), "Docs type is only for reference sources");
    }

    #[test]
    fn invalid_docs_selection_is_rejected_before_the_insert() {
        let env = env();
        env.insert_connection("connection");
        for selection in [
            json!("nope"),
            json!([{ "id": "", "include_descendants": true }]),
            json!([{ "id": "1", "include_descendants": "yes" }]),
            json!([{ "id": "1", "include_descendants": true, "excluded_ids": [1] }]),
        ] {
            let error = env
                .create_project(
                    &json!({
                        "kind": "source",
                        "source_type": "docs",
                        "name": "Docs",
                        "connection_id": "connection",
                        "docs_config": {},
                        "docs_selection": selection,
                    }),
                    &env.docs,
                )
                .unwrap_err();
            assert_eq!(error.to_string(), "Invalid document selection");
        }
        assert!(env.projects.list_projects(None).unwrap().is_empty());
    }

    #[test]
    fn git_data_is_normalized_and_validated() {
        let env = env();
        let project = env
            .create_project(
                &json!({
                    "name": "Project",
                    "repo_path": env.folder("project"),
                    "clone_url": "https://user:secret@example.com/group/repo.git",
                    "host_project_path": "group/repo",
                    "git_settings": { "auto_review": true },
                }),
                &env.docs,
            )
            .unwrap();
        assert_eq!(project.clone_url, "https://example.com/group/repo.git");
        assert_eq!(project.host_project_path, "group/repo");
        assert_eq!(
            project.git_settings,
            json!({ "auto_review": true, "validated": true })
        );

        let too_long = env
            .create_project(
                &json!({
                    "name": "Long",
                    "repo_path": env.folder("long"),
                    "clone_url": "x".repeat(4097),
                }),
                &env.docs,
            )
            .unwrap_err();
        assert_eq!(too_long.to_string(), "Invalid git data");

        let wrong_type = env
            .create_project(
                &json!({
                    "name": "Wrong",
                    "repo_path": env.folder("wrong"),
                    "clone_url": null,
                }),
                &env.docs,
            )
            .unwrap_err();
        assert_eq!(wrong_type.to_string(), "Invalid git data");
    }

    #[test]
    fn updates_fields_and_rejects_self_nesting() {
        let env = env();
        let group = env
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        let project = env
            .create_project(
                &json!({
                    "name": "Project",
                    "group_id": group.id,
                    "repo_path": env.folder("project"),
                    "description": "old",
                }),
                &env.docs,
            )
            .unwrap();
        let updated = env
            .update_project(
                &project.id,
                &json!({ "name": "Renamed", "description": "new", "hide_from_git": false }),
                &env.docs,
            )
            .unwrap()
            .unwrap();
        assert_eq!(updated.name, "Renamed");
        assert_eq!(updated.description, "new");
        assert!(!updated.hide_from_git);
        assert_eq!(updated.group_id.as_deref(), Some(group.id.as_str()));
        let self_nested = env
            .update_project(&group.id, &json!({ "group_id": group.id }), &env.docs)
            .unwrap_err();
        assert_eq!(
            self_nested.to_string(),
            "Группа не может входить в саму себя"
        );
        assert!(env
            .update_project("missing", &json!({}), &env.docs)
            .unwrap()
            .is_none());
    }

    #[test]
    fn changing_group_of_a_project_refreshes_both_readmes() {
        let env = env();
        let first = env
            .create_project(&json!({ "kind": "group", "name": "First" }), &env.docs)
            .unwrap();
        let second = env
            .create_project(&json!({ "kind": "group", "name": "Second" }), &env.docs)
            .unwrap();
        let project = env
            .create_project(
                &json!({
                    "name": "Project",
                    "group_id": first.id,
                    "repo_path": env.folder("project"),
                }),
                &env.docs,
            )
            .unwrap();
        env.update_project(&project.id, &json!({ "group_id": second.id }), &env.docs)
            .unwrap();
        let first_readme =
            fs::read_to_string(Path::new(&first.repo_path).join("README.md")).unwrap();
        let second_readme =
            fs::read_to_string(Path::new(&second.repo_path).join("README.md")).unwrap();
        assert!(!first_readme.contains("@project"));
        assert!(second_readme.contains("@project"));
    }

    #[test]
    fn docs_source_type_cannot_change() {
        let env = env();
        env.insert_connection("connection");
        let docs = env
            .create_project(&docs_input(&env, "Docs", "connection"), &env.docs)
            .unwrap();
        let error = env
            .update_project(&docs.id, &json!({ "source_type": "folder" }), &env.docs)
            .unwrap_err();
        assert_eq!(error.to_string(), "Source type cannot be changed");
    }

    #[test]
    fn sync_running_blocks_update_and_delete() {
        let env = env();
        let project = env
            .create_project(
                &json!({ "name": "Project", "repo_path": env.folder("project") }),
                &env.docs,
            )
            .unwrap();
        env.docs.set_sync_running(&project.id);
        let update = env
            .update_project(&project.id, &json!({ "name": "Other" }), &env.docs)
            .unwrap_err();
        assert!(update.to_string().contains("Cancel sync"));
        let delete = env
            .projects
            .delete_project(&project.id, &env.docs)
            .unwrap_err();
        assert!(delete.to_string().contains("Cancel sync"));
        env.docs.clear_sync_running(&project.id);
        assert!(env.projects.delete_project(&project.id, &env.docs).unwrap());
    }

    #[test]
    fn deleting_a_source_removes_only_the_managed_folder() {
        let env = env();
        env.insert_connection("connection");
        let docs = env
            .create_project(&docs_input(&env, "Docs", "connection"), &env.docs)
            .unwrap();
        let root = Path::new(&docs.repo_path);
        fs::write(root.join("INDEX.md"), "index").unwrap();
        assert!(env.projects.delete_project(&docs.id, &env.docs).unwrap());
        assert!(!root.exists());
        assert!(env.projects.get_project(&docs.id).unwrap().is_none());
    }

    #[test]
    fn deleting_a_group_keeps_projects_and_removes_its_folder() {
        let env = env();
        let group = env
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        let project = env
            .create_project(
                &json!({
                    "name": "Project",
                    "group_id": group.id,
                    "repo_path": env.folder("project"),
                }),
                &env.docs,
            )
            .unwrap();
        assert!(env.projects.delete_project(&group.id, &env.docs).unwrap());
        assert!(!Path::new(&group.repo_path).exists());
        let stored = env.projects.get_project(&project.id).unwrap().unwrap();
        assert_eq!(stored.group_id, None);
    }

    #[test]
    fn deleting_a_source_symlink_is_rejected_and_keeps_the_target() {
        let env = env();
        env.insert_connection("connection");
        let docs = env
            .create_project(&docs_input(&env, "Docs", "connection"), &env.docs)
            .unwrap();
        let root = PathBuf::from(&docs.repo_path);
        let backup = root.with_extension("backup");
        fs::rename(&root, &backup).unwrap();
        let outside = env.folder("outside");
        fs::write(Path::new(&outside).join("keep.txt"), "keep").unwrap();
        if !env.symlink_dir(Path::new(&outside), &root) {
            fs::rename(&backup, &root).unwrap();
            return;
        }
        let error = env
            .projects
            .delete_project(&docs.id, &env.docs)
            .unwrap_err();
        assert_eq!(error.to_string(), "Unsafe managed source directory");
        assert!(Path::new(&outside).join("keep.txt").exists());
        fs::remove_file(&root)
            .or_else(|_| fs::remove_dir(&root))
            .unwrap();
        fs::rename(&backup, &root).unwrap();
    }

    #[test]
    fn checked_file_rejects_escapes_and_symlinked_components() {
        let env = env();
        let root = PathBuf::from(env.folder("managed"));
        assert!(checked_file(&root, "../escape.md").is_err());
        assert!(checked_file(&root, "..\\escape.md").is_err());
        assert!(checked_file(&root, "a//b").is_err());
        assert!(checked_file(&root, "").is_err());
        assert_eq!(
            checked_file(&root, "INDEX.md").unwrap(),
            absolute_path(&root.join("INDEX.md")).unwrap()
        );

        let outside = env.folder("outside");
        let linked = root.join("docs");
        if env.symlink_dir(Path::new(&outside), &linked) {
            let error = checked_file(&root, "docs/INDEX.md").unwrap_err();
            assert_eq!(
                error.to_string(),
                "Managed directory must not contain symlinks"
            );
        }
    }

    #[test]
    fn docs_source_creation_rejects_a_symlinked_sources_ancestor() {
        let env = env();
        env.insert_connection("connection");
        let outside = env.folder("outside");
        let sources = Path::new(&env.data_dir).join("sources");
        fs::create_dir_all(Path::new(&env.data_dir)).unwrap();
        if !env.symlink_dir(Path::new(&outside), &sources) {
            return;
        }
        let error = env
            .create_project(&docs_input(&env, "Docs", "connection"), &env.docs)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Managed directory must not contain symlinks"
        );
        assert!(env.projects.list_projects(None).unwrap().is_empty());
    }

    #[test]
    fn list_with_active_tasks_uses_the_counter() {
        let env = env();
        let project = env
            .create_project(
                &json!({ "name": "Project", "repo_path": env.folder("project") }),
                &env.docs,
            )
            .unwrap();
        env.active_tasks.insert(&project.id, 2);
        let listed = env.projects.list_projects_with_active_tasks().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].active_tasks, 2);
        assert_eq!(listed[0].project.id, project.id);
    }

    #[test]
    fn connection_usage_delegates_to_the_repository() {
        let env = env();
        env.insert_connection("connection");
        let docs = env
            .create_project(&docs_input(&env, "Docs", "connection"), &env.docs)
            .unwrap();
        assert!(env.projects.is_connection_in_use("connection").unwrap());
        assert!(!env.projects.is_connection_in_use("other").unwrap());
        let _ = docs;
    }

    #[test]
    fn facade_schema_initialization_is_available_for_tests() {
        let db = SqliteDatabase::open_in_memory().unwrap();
        init_sqlite_schema(&db).unwrap();
        let repo = SqliteProjectsRepository::new(db);
        assert!(repo.list(None).unwrap().is_empty());
    }

    #[test]
    fn deleting_a_group_with_symlinked_folder_is_rejected_before_delete() {
        let env = env();
        let group = env
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        let root = PathBuf::from(&group.repo_path);
        let backup = root.with_extension("backup");
        fs::rename(&root, &backup).unwrap();
        let outside = env.folder("outside");
        fs::write(Path::new(&outside).join("keep.txt"), "keep").unwrap();
        if !env.symlink_dir(Path::new(&outside), &root) {
            fs::rename(&backup, &root).unwrap();
            return;
        }
        let error = env
            .projects
            .delete_project(&group.id, &env.docs)
            .unwrap_err();
        assert_eq!(error.to_string(), "Unsafe managed group directory");
        assert!(env.projects.get_project(&group.id).unwrap().is_some());
        assert!(Path::new(&outside).join("keep.txt").exists());
        fs::remove_file(&root)
            .or_else(|_| fs::remove_dir(&root))
            .unwrap();
        fs::rename(&backup, &root).unwrap();
    }

    #[test]
    fn open_multitasks_block_delete_and_regroup_until_closed() {
        let env = env();
        let group = env
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        let other = env
            .create_project(&json!({ "kind": "group", "name": "Other" }), &env.docs)
            .unwrap();
        let project = env
            .create_project(
                &json!({
                    "name": "Project",
                    "group_id": group.id,
                    "repo_path": env.folder("project"),
                }),
                &env.docs,
            )
            .unwrap();
        env.active_tasks
            .set_multitasks(&project.id, vec![("parent".into(), "M-1".into())]);

        let regroup = env
            .update_project(&project.id, &json!({ "group_id": other.id }), &env.docs)
            .unwrap_err();
        assert_eq!(regroup.code(), "conflict");
        assert_eq!(regroup.status(), 409);
        assert!(regroup.to_string().contains("M-1"));

        // Other edits and keeping the same group stay allowed.
        env.update_project(
            &project.id,
            &json!({ "group_id": group.id, "description": "ok" }),
            &env.docs,
        )
        .unwrap()
        .unwrap();

        let delete = env
            .projects
            .delete_project(&project.id, &env.docs)
            .unwrap_err();
        assert_eq!(delete.status(), 409);
        assert!(delete.to_string().contains("M-1"));

        env.active_tasks.set_multitasks(&project.id, Vec::new());
        env.update_project(&project.id, &json!({ "group_id": other.id }), &env.docs)
            .unwrap()
            .unwrap();
        assert!(env.projects.delete_project(&project.id, &env.docs).unwrap());
        assert!(env.projects.get_project(&project.id).unwrap().is_none());
    }
}
