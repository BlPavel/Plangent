//! Git inspection and folder connection/cloning for project creation.
//!
//! [`inspect_project_git`] reads whether a folder is a repository, its
//! `origin` without credentials, the project path on the code host and the
//! unique integration connection matching that host. [`create_project_from_folder`]
//! connects an existing folder or clones a remote into a reserved folder,
//! rejecting URL credentials, handling an existing clone with
//! `ExistingClone` / `reuse_existing`, and rolling back only the folder this
//! operation created when cloning or creation fails or is cancelled.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};
use url::Url;

use crate::models::{
    CreateFromFolderOptions, OutputCallback, Project, ProjectError, ProjectGitInspection,
    ProjectKind, ProjectsResult,
};
use crate::repositories::{CancellationToken, DocsSourceHooks};

use super::projects::{
    self, absolute_path, check_group, check_key, check_path, docs_settings, git_data,
    lexical_normalize, path_text, public_url, strip_verbatim,
};
use super::{groups, Context};

/// Default clone timeout matching the former Node.js Git adapter.
pub const DEFAULT_CLONE_TIMEOUT_MS: u64 = 120_000;

/// Inspects a folder for Git metadata and a matching integration connection.
pub async fn inspect_project_git(
    ctx: &Context<'_>,
    root: &str,
) -> ProjectsResult<ProjectGitInspection> {
    if root.is_empty() || !Path::new(root).is_absolute() {
        return Err(ProjectError::validation("Choose an absolute folder path"));
    }
    let path = Path::new(root);
    let repository = if path.exists() {
        ctx.git.discover(path).await?
    } else {
        false
    };
    let raw = if repository {
        ctx.git.origin(path).await?
    } else {
        None
    };
    let remote = raw
        .as_deref()
        .filter(|value| !value.is_empty())
        .and_then(|value| ctx.git.parse_url(value));
    let mut matches = Vec::new();
    if let Some(remote) = &remote {
        let remote_host = remote.host.to_ascii_lowercase();
        for connection in ctx.connections.list_connections()? {
            if let Ok(url) = Url::parse(&connection.base_url) {
                if let Some(host) = url.host_str() {
                    if host.to_ascii_lowercase() == remote_host {
                        matches.push(connection.id);
                    }
                }
            }
        }
    }
    let clone_url = raw
        .as_deref()
        .map(|value| public_url(ctx, value))
        .unwrap_or_default();
    let host_project_path = remote
        .as_ref()
        .map(|remote| remote.project_path.clone())
        .unwrap_or_default();
    let connection_id = if matches.len() == 1 {
        Some(matches.remove(0))
    } else {
        None
    };
    Ok(ProjectGitInspection {
        repository,
        clone_url,
        host_project_path,
        connection_id,
    })
}

/// Connects an existing folder or clones a remote while creating a project.
#[allow(clippy::too_many_arguments)]
pub async fn create_project_from_folder(
    ctx: &Context<'_>,
    input: &Value,
    options: CreateFromFolderOptions,
    docs_hooks: &dyn DocsSourceHooks,
    cancel: Option<CancellationToken>,
    on_output: Option<OutputCallback>,
) -> ProjectsResult<Project> {
    let kind_is_project = matches!(input.get("kind"), None | Some(Value::Null))
        || matches!(input.get("kind"), Some(Value::String(value)) if value == "project");
    if !kind_is_project {
        if options.clone {
            return Err(ProjectError::validation("Only projects can be cloned"));
        }
        let created = projects::create_project(ctx, input, docs_hooks)?;
        if created.kind == ProjectKind::Group {
            groups::sync_group_readme(ctx, &created.id).await?;
        }
        return Ok(created);
    }

    let raw_repo_path = input
        .get("repo_path")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ProjectError::validation("Choose an absolute folder path"))?;
    if !Path::new(raw_repo_path).is_absolute() {
        return Err(ProjectError::validation("Choose an absolute folder path"));
    }
    if input
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_none()
    {
        return Err(ProjectError::validation("Enter a project name"));
    }
    check_group(
        ctx,
        input.get("group_id").and_then(Value::as_str),
        ProjectKind::Project,
    )?;
    if let Some(key) = input
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        check_key(ctx, key, None)?;
    }
    docs_settings(ctx, input, None, docs_hooks)?;
    git_data(ctx, input, None)?;

    let clone_timeout =
        Duration::from_millis(options.timeout_ms.unwrap_or(DEFAULT_CLONE_TIMEOUT_MS));
    let mut destination = absolute_path(Path::new(raw_repo_path))?;
    let mut clone_source: Option<String> = None;
    let mut owned = false;
    let mut owned_identity: Option<same_file::Handle> = None;
    let mut owned_parent: Option<PathBuf> = None;

    check_path(ctx, ProjectKind::Project, &path_text(&destination), None)?;

    if options.clone {
        let raw_clone_url = input
            .get("clone_url")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if raw_clone_url.is_empty()
            || raw_clone_url.contains(['\r', '\n', '\0'])
            || raw_clone_url.starts_with('-')
        {
            return Err(ProjectError::validation("Invalid clone URL"));
        }
        let parsed = ctx.git.parse_url(raw_clone_url);
        if parsed.is_none()
            && !Path::new(raw_clone_url).is_absolute()
            && !raw_clone_url.to_ascii_lowercase().starts_with("file://")
        {
            return Err(ProjectError::validation("Use an SSH or HTTPS Git URL"));
        }
        let lower = raw_clone_url.to_ascii_lowercase();
        if parsed.is_some() && (lower.starts_with("http://") || lower.starts_with("https://")) {
            let url = Url::parse(raw_clone_url)
                .map_err(|_| ProjectError::validation("Invalid clone URL"))?;
            if !url.username().is_empty() || url.password().is_some() {
                return Err(ProjectError::validation(
                    "Store credentials in Git credential manager, not in the clone URL",
                ));
            }
        }
        let Some(parent) = destination.parent().map(Path::to_path_buf) else {
            return Err(ProjectError::validation("Choose an absolute folder path"));
        };
        let Some(file_name) = destination.file_name().map(ToOwned::to_owned) else {
            return Err(ProjectError::validation("Choose an absolute folder path"));
        };
        let parent = strip_verbatim(fs::canonicalize(&parent).map_err(ProjectError::from)?);
        destination = parent.join(file_name);
        check_path(ctx, ProjectKind::Project, &path_text(&destination), None)?;
        let exists = match fs::symlink_metadata(&destination) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(ProjectError::from(error)),
        };
        if exists {
            if !ctx.git.discover(&destination).await? {
                return Err(ProjectError::validation(
                    "Destination already exists. Choose another folder.",
                ));
            }
            let origin = ctx.git.origin(&destination).await?;
            let same = origin
                .as_deref()
                .filter(|value| !value.is_empty())
                .is_some_and(|origin| ctx.git.same_url(origin, raw_clone_url));
            if !same {
                return Err(ProjectError::validation(
                    "Destination contains a different repository",
                ));
            }
            if !options.reuse_existing {
                return Err(ProjectError::ExistingClone {
                    message: "This repository already exists. Use the existing folder?".into(),
                });
            }
        } else {
            fs::create_dir(&destination)?;
            owned = true;
            owned_identity = same_file::Handle::from_path(&destination).ok();
            owned_parent = Some(parent);
        }
        clone_source = Some(raw_clone_url.to_string());
    } else {
        let is_directory = fs::metadata(&destination)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false);
        if !is_directory {
            return Err(ProjectError::validation("Folder not found"));
        }
        let resolved = fs::canonicalize(&destination).map_err(ProjectError::from)?;
        destination = strip_verbatim(resolved);
        check_path(ctx, ProjectKind::Project, &path_text(&destination), None)?;
    }

    let result: ProjectsResult<Project> = async {
        if owned {
            let source = clone_source.as_deref().unwrap_or_default();
            ctx.git
                .clone_repo(
                    source,
                    &destination,
                    cancel.clone(),
                    clone_timeout,
                    on_output.clone(),
                )
                .await?;
        }
        if cancel.as_ref().is_some_and(|token| token.is_cancelled()) {
            return Err(ProjectError::Cancelled);
        }
        let metadata = inspect_project_git(ctx, &path_text(&destination)).await?;
        let merged = build_merged_input(input, &destination, &metadata);
        let project = projects::create_project(ctx, &merged, docs_hooks)?;
        if let Some(group_id) = project
            .group_id
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            groups::sync_group_readme(ctx, group_id).await?;
        }
        Ok(project)
    }
    .await;

    match result {
        Ok(project) => Ok(project),
        Err(error) => {
            if owned {
                rollback_owned_folder(&destination, owned_identity, owned_parent.as_deref());
            }
            Err(error)
        }
    }
}

fn build_merged_input(input: &Value, destination: &Path, metadata: &ProjectGitInspection) -> Value {
    let mut object = match input {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    object.insert("repo_path".into(), Value::String(path_text(destination)));
    let raw_clone_url = input
        .get("clone_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let clone_url = if metadata.clone_url.is_empty() {
        raw_clone_url.to_string()
    } else {
        metadata.clone_url.clone()
    };
    object.insert("clone_url".into(), Value::String(clone_url));
    let host_project_path = match input.get("host_project_path").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => value.to_string(),
        _ => metadata.host_project_path.clone(),
    };
    object.insert("host_project_path".into(), Value::String(host_project_path));
    if !object.contains_key("connection_id") {
        object.insert(
            "connection_id".into(),
            match &metadata.connection_id {
                Some(id) => Value::String(id.clone()),
                None => Value::Null,
            },
        );
    }
    Value::Object(object)
}

/// Removes a folder created by this operation only while it is still the same
/// real directory (file index and volume serial from an open directory handle
/// on Windows, device and inode on Unix) under the same parent.
fn rollback_owned_folder(
    destination: &Path,
    identity: Option<same_file::Handle>,
    parent: Option<&Path>,
) {
    let Some(identity) = identity else {
        return;
    };
    let Ok(metadata) = fs::symlink_metadata(destination) else {
        return;
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return;
    }
    let Ok(current) = same_file::Handle::from_path(destination) else {
        return;
    };
    if current != identity {
        return;
    }
    // Release both directory handles before recursive removal.
    drop(current);
    drop(identity);
    let Some(parent) = parent else {
        return;
    };
    let Ok(resolved) = fs::canonicalize(parent) else {
        return;
    };
    let resolved = path_text(&strip_verbatim(resolved));
    let expected = path_text(&lexical_normalize(parent));
    let same_parent = if cfg!(windows) {
        resolved.eq_ignore_ascii_case(&expected)
    } else {
        resolved == expected
    };
    if !same_parent {
        return;
    }
    let _ = fs::remove_dir_all(destination);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ParsedRemote;
    use crate::test_support::TestEnv;
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn inspect_rejects_relative_folders() {
        let env = TestEnv::new();
        let error = env
            .projects
            .inspect_project_git("relative/folder")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Choose an absolute folder path");
        let error = env.projects.inspect_project_git("").await.unwrap_err();
        assert_eq!(error.to_string(), "Choose an absolute folder path");
    }

    #[tokio::test]
    async fn inspect_reports_non_repositories() {
        let env = TestEnv::new();
        let folder = env.folder("plain");
        let result = env.projects.inspect_project_git(&folder).await.unwrap();
        assert!(!result.repository);
        assert_eq!(result.clone_url, "");
        assert_eq!(result.host_project_path, "");
        assert_eq!(result.connection_id, None);

        let missing = env.folder("missing").replace("missing", "not-there");
        let result = env.projects.inspect_project_git(&missing).await.unwrap();
        assert!(!result.repository);
    }

    #[tokio::test]
    async fn inspect_selects_a_connection_only_for_a_unique_host_match() {
        let env = TestEnv::new();
        let folder = env.folder("repo");
        env.git.set_repo(
            Path::new(&folder),
            true,
            Some("git@example.com:team/app.git"),
        );
        env.git.register(
            "git@example.com:team/app.git",
            ParsedRemote {
                public_url: "git@example.com:team/app.git".into(),
                host: "example.com".into(),
                project_path: "team/app".into(),
            },
        );

        let none = env.projects.inspect_project_git(&folder).await.unwrap();
        assert!(none.repository);
        assert_eq!(none.clone_url, "git@example.com:team/app.git");
        assert_eq!(none.host_project_path, "team/app");
        assert_eq!(none.connection_id, None);

        env.connections
            .insert_with_base("git", "https://example.com");
        let one = env.projects.inspect_project_git(&folder).await.unwrap();
        assert_eq!(one.connection_id.as_deref(), Some("git"));

        env.connections
            .insert_with_base("mirror", "https://EXAMPLE.com:8443/prefix");
        env.connections.insert_with_base("broken", "not a url");
        let two = env.projects.inspect_project_git(&folder).await.unwrap();
        assert_eq!(two.connection_id, None);
    }

    #[tokio::test]
    async fn inspect_strips_credentials_from_the_origin() {
        let env = TestEnv::new();
        let folder = env.folder("repo");
        env.git.set_repo(
            Path::new(&folder),
            true,
            Some("https://user:secret@example.com/team/app.git"),
        );
        let result = env.projects.inspect_project_git(&folder).await.unwrap();
        assert!(result.repository);
        assert_eq!(result.clone_url, "https://example.com/team/app.git");
        assert_eq!(result.host_project_path, "team/app");
        assert!(!result.clone_url.contains("secret"));
    }

    #[tokio::test]
    async fn connects_an_existing_folder_and_copies_git_metadata() {
        let env = TestEnv::new();
        env.connections
            .insert_with_base("conn", "https://example.com");
        let folder = env.folder("existing");
        env.git.set_repo(
            Path::new(&folder),
            true,
            Some("https://example.com/team/app.git"),
        );
        let project = env
            .projects
            .create_project_from_folder(
                &json!({ "name": "App", "repo_path": folder }),
                CreateFromFolderOptions::default(),
                &env.docs,
                None,
                None,
            )
            .await
            .expect("create from existing folder");
        assert_eq!(project.repo_path, folder);
        assert_eq!(project.clone_url, "https://example.com/team/app.git");
        assert_eq!(project.host_project_path, "team/app");
        assert_eq!(project.connection_id.as_deref(), Some("conn"));
    }

    #[tokio::test]
    async fn existing_folder_errors_are_user_facing() {
        let env = TestEnv::new();
        let relative = env
            .projects
            .create_project_from_folder(
                &json!({ "name": "App", "repo_path": "relative" }),
                CreateFromFolderOptions::default(),
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(relative.to_string(), "Choose an absolute folder path");

        let missing_name = env
            .projects
            .create_project_from_folder(
                &json!({ "repo_path": env.folder("app") }),
                CreateFromFolderOptions::default(),
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(missing_name.to_string(), "Enter a project name");

        let not_found = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": Path::new(&env.folder("app")).join("missing"),
                }),
                CreateFromFolderOptions::default(),
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(not_found.to_string(), "Folder not found");
    }

    #[tokio::test]
    async fn clone_creates_the_folder_streams_output_and_normalizes_git_metadata() {
        let env = TestEnv::new();
        env.connections
            .insert_with_base("conn", "https://example.com");
        let repo_path = Path::new(&env.folder("parent")).join("app");
        let repo_path_text = repo_path.to_string_lossy().into_owned();
        let outputs = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let captured = outputs.clone();
        let callback: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |chunk: &str| {
            captured
                .lock()
                .expect("output mutex")
                .push(chunk.to_string());
        });
        let project = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": repo_path_text,
                    "clone_url": "https://example.com/team/app.git",
                }),
                CreateFromFolderOptions {
                    clone: true,
                    reuse_existing: false,
                    timeout_ms: None,
                },
                &env.docs,
                None,
                Some(callback),
            )
            .await
            .expect("clone project");
        assert_eq!(env.git.clone_calls().len(), 1);
        let call = env.git.clone_calls().pop().unwrap();
        assert_eq!(call.source, "https://example.com/team/app.git");
        assert_eq!(call.destination, repo_path);
        assert!(!call.cancelled);
        assert_eq!(
            call.timeout,
            Duration::from_millis(DEFAULT_CLONE_TIMEOUT_MS)
        );
        assert!(outputs
            .lock()
            .unwrap()
            .iter()
            .any(|chunk| chunk.contains("Cloning into")));
        assert_eq!(project.clone_url, "https://example.com/team/app.git");
        assert_eq!(project.host_project_path, "team/app");
        assert_eq!(project.connection_id.as_deref(), Some("conn"));
        assert!(Path::new(&project.repo_path).is_dir());
    }

    #[tokio::test]
    async fn clone_validates_the_url_and_credentials() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("app").to_string_lossy().into_owned();
        let make = |clone_url: Value| json!({ "name": "App", "repo_path": destination, "clone_url": clone_url });
        for bad in [json!(""), json!("https://example.com/a\nb"), json!("-oops")] {
            let error = env
                .projects
                .create_project_from_folder(
                    &make(bad),
                    CreateFromFolderOptions {
                        clone: true,
                        ..Default::default()
                    },
                    &env.docs,
                    None,
                    None,
                )
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Invalid clone URL");
        }
        let relative = env
            .projects
            .create_project_from_folder(
                &make(json!("relative/repo")),
                CreateFromFolderOptions {
                    clone: true,
                    ..Default::default()
                },
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(relative.to_string(), "Use an SSH or HTTPS Git URL");
        let credentials = env
            .projects
            .create_project_from_folder(
                &make(json!("https://user:secret@example.com/team/app.git")),
                CreateFromFolderOptions {
                    clone: true,
                    ..Default::default()
                },
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            credentials.to_string(),
            "Store credentials in Git credential manager, not in the clone URL"
        );
    }

    #[tokio::test]
    async fn existing_clone_requires_reuse_existing_or_matching_origin() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("app");
        fs::create_dir_all(&destination).unwrap();
        let url = "https://example.com/team/app.git";
        env.git.set_repo(&destination, true, Some(url));
        let input = json!({
            "name": "App",
            "repo_path": destination.to_string_lossy(),
            "clone_url": url,
        });

        let existing = env
            .projects
            .create_project_from_folder(
                &input,
                CreateFromFolderOptions {
                    clone: true,
                    ..Default::default()
                },
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(existing.code(), "reuse_existing");
        assert!(matches!(existing, ProjectError::ExistingClone { .. }));
        assert!(env.projects.list_projects(None).unwrap().is_empty());
        assert!(env.git.clone_calls().is_empty());

        let reused = env
            .projects
            .create_project_from_folder(
                &input,
                CreateFromFolderOptions {
                    clone: true,
                    reuse_existing: true,
                    timeout_ms: None,
                },
                &env.docs,
                None,
                None,
            )
            .await
            .expect("reuse existing");
        assert_eq!(reused.kind, ProjectKind::Project);
        assert_eq!(env.git.clone_calls().len(), 0);
    }

    #[tokio::test]
    async fn existing_clone_rejects_non_repositories_and_foreign_origins() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("app");
        std::fs::create_dir_all(&destination).unwrap();
        let options = CreateFromFolderOptions {
            clone: true,
            ..Default::default()
        };
        let not_repo = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": "https://example.com/team/app.git",
                }),
                options.clone(),
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            not_repo.to_string(),
            "Destination already exists. Choose another folder."
        );

        env.git.set_repo(
            &destination,
            true,
            Some("https://example.com/team/other.git"),
        );
        let different = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": "https://example.com/team/app.git",
                }),
                options,
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(
            different.to_string(),
            "Destination contains a different repository"
        );
    }

    #[tokio::test]
    async fn explicit_clone_timeout_is_passed_to_git() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("timed");
        env.projects
            .create_project_from_folder(
                &json!({
                    "name": "Timed",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": "https://example.com/team/app.git",
                }),
                CreateFromFolderOptions {
                    clone: true,
                    reuse_existing: false,
                    timeout_ms: Some(4_321),
                },
                &env.docs,
                None,
                None,
            )
            .await
            .expect("clone with explicit timeout");
        let call = env.git.clone_calls().pop().expect("clone called");
        assert_eq!(call.timeout, Duration::from_millis(4_321));
    }

    #[tokio::test]
    async fn clone_timeout_rolls_back_the_created_folder() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("timed-out");
        env.git.set_clone_error(ProjectError::Git {
            code: "timeout".into(),
            message: "Git operation timed out".into(),
            output: Some("hanging clone".into()),
            status: 409,
        });
        let error = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "Timed out",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": "https://example.com/team/app.git",
                }),
                CreateFromFolderOptions {
                    clone: true,
                    reuse_existing: false,
                    timeout_ms: None,
                },
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "timeout");
        let call = env.git.clone_calls().pop().expect("clone called");
        assert_eq!(
            call.timeout,
            Duration::from_millis(DEFAULT_CLONE_TIMEOUT_MS)
        );
        assert!(!destination.exists());
        assert!(env.projects.list_projects(None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn clone_error_rolls_back_the_created_folder() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("app");
        env.git.set_clone_error(ProjectError::Git {
            code: "git_failed".into(),
            message: "clone failed".into(),
            output: Some("fatal: bad".into()),
            status: 409,
        });
        let error = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": "https://example.com/team/app.git",
                }),
                CreateFromFolderOptions {
                    clone: true,
                    ..Default::default()
                },
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "git_failed");
        assert_eq!(error.output(), Some("fatal: bad"));
        assert!(!destination.exists());
        assert!(env.projects.list_projects(None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn cancelled_clone_rolls_back_the_created_folder() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("app");
        let token = CancellationToken::new();
        token.cancel();
        let error = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": "https://example.com/team/app.git",
                }),
                CreateFromFolderOptions {
                    clone: true,
                    ..Default::default()
                },
                &env.docs,
                Some(token),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code(), "cancelled");
        assert!(!destination.exists());
        assert!(env.projects.list_projects(None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn cancelled_clone_reports_the_token_to_git() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("app");
        let token = CancellationToken::new();
        token.cancel();
        let _ = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": "https://example.com/team/app.git",
                }),
                CreateFromFolderOptions {
                    clone: true,
                    ..Default::default()
                },
                &env.docs,
                Some(token),
                None,
            )
            .await;
        let call = env.git.clone_calls().pop().expect("clone called");
        assert!(call.cancelled);
        assert!(!destination.exists());
    }

    #[tokio::test]
    async fn clone_does_not_delete_a_pre_existing_folder_on_failure() {
        let env = TestEnv::new();
        let base = env.folder("parent");
        let destination = Path::new(&base).join("app");
        std::fs::create_dir_all(&destination).unwrap();
        let marker = destination.join("keep.txt");
        std::fs::write(&marker, "keep").unwrap();
        let url = "https://example.com/team/app.git";
        env.git.set_repo(&destination, true, Some(url));
        env.git.set_clone_error(ProjectError::Git {
            code: "git_failed".into(),
            message: "should not happen".into(),
            output: None,
            status: 409,
        });
        // Reuse does not clone, so force failure during creation with a
        // duplicate folder of another project and verify the folder stays.
        env.projects
            .create_project(
                &json!({ "name": "Other", "repo_path": destination.to_string_lossy() }),
                &env.docs,
            )
            .unwrap();
        let error = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "App",
                    "repo_path": destination.to_string_lossy(),
                    "clone_url": url,
                }),
                CreateFromFolderOptions {
                    clone: true,
                    reuse_existing: true,
                    timeout_ms: None,
                },
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("уже добавлена"));
        assert!(marker.exists());
    }

    #[test]
    fn rollback_does_not_delete_a_replaced_folder() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        fs::create_dir_all(&parent).unwrap();
        let destination = parent.join("app");
        fs::create_dir(&destination).unwrap();
        let identity = same_file::Handle::from_path(&destination).unwrap();
        fs::rename(&destination, parent.join("replaced")).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("keep.txt"), "keep").unwrap();

        rollback_owned_folder(&destination, Some(identity), Some(&parent));

        assert!(destination.join("keep.txt").exists());
    }

    #[tokio::test]
    async fn non_project_kinds_go_through_create_project() {
        let env = TestEnv::new();
        let group = env
            .projects
            .create_project_from_folder(
                &json!({ "kind": "group", "name": "Group" }),
                CreateFromFolderOptions::default(),
                &env.docs,
                None,
                None,
            )
            .await
            .expect("group");
        assert_eq!(group.kind, ProjectKind::Group);
        assert!(Path::new(&group.repo_path).join("README.md").exists());

        let cloned = env
            .projects
            .create_project_from_folder(
                &json!({ "kind": "group", "name": "Group" }),
                CreateFromFolderOptions {
                    clone: true,
                    ..Default::default()
                },
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(cloned.to_string(), "Only projects can be cloned");
    }

    #[tokio::test]
    async fn group_membership_syncs_the_group_readme_after_creation() {
        let env = TestEnv::new();
        let group = env
            .projects
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();
        let folder = env.folder("member");
        env.git.set_repo(
            Path::new(&folder),
            true,
            Some("https://example.com/team/member.git"),
        );
        let member = env
            .projects
            .create_project_from_folder(
                &json!({
                    "name": "Member",
                    "group_id": group.id,
                    "repo_path": folder,
                }),
                CreateFromFolderOptions::default(),
                &env.docs,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(member.group_id.as_deref(), Some(group.id.as_str()));
        let readme =
            std::fs::read_to_string(Path::new(&group.repo_path).join("README.md")).unwrap();
        assert!(readme.contains("origin: `https://example.com/team/member.git`"));
    }

    #[test]
    fn merged_input_overrides_path_and_keeps_explicit_connection() {
        let input = json!({
            "name": "App",
            "clone_url": "https://example.com/team/app.git",
            "connection_id": "chosen",
        });
        let metadata = ProjectGitInspection {
            repository: true,
            clone_url: "https://example.com/team/app.git".into(),
            host_project_path: "team/app".into(),
            connection_id: Some("auto".into()),
        };
        let merged = build_merged_input(&input, Path::new("C:/projects/app"), &metadata);
        assert_eq!(merged["repo_path"], "C:/projects/app");
        assert_eq!(merged["connection_id"], "chosen");
        assert_eq!(merged["host_project_path"], "team/app");
    }

    #[test]
    fn merged_input_auto_selects_connection_when_absent() {
        let input = json!({ "name": "App" });
        let metadata = ProjectGitInspection {
            repository: true,
            clone_url: "".into(),
            host_project_path: "".into(),
            connection_id: Some("auto".into()),
        };
        let merged = build_merged_input(&input, Path::new("C:/projects/app"), &metadata);
        assert_eq!(merged["connection_id"], "auto");
        let metadata_none = ProjectGitInspection {
            repository: true,
            clone_url: "".into(),
            host_project_path: "".into(),
            connection_id: None,
        };
        let merged = build_merged_input(&input, Path::new("C:/projects/app"), &metadata_none);
        assert_eq!(merged["connection_id"], Value::Null);
    }
}
