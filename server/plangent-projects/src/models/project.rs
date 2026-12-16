//! Records and value objects of the projects domain.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Kind of a row in the `projects` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectKind {
    /// A working folder with an `@key`.
    Project,
    /// A service folder that gathers projects.
    Group,
    /// A read-only reference source with an `@key`.
    Source,
}

impl ProjectKind {
    /// Value stored in the `kind` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Group => "group",
            Self::Source => "source",
        }
    }
}

impl fmt::Display for ProjectKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ProjectKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "project" => Ok(Self::Project),
            "group" => Ok(Self::Group),
            "source" => Ok(Self::Source),
            other => Err(format!("unknown project kind: {other}")),
        }
    }
}

/// How a reference source gets its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SourceType {
    /// An ordinary folder.
    #[default]
    Folder,
    /// A synchronized documentation source.
    Docs,
}

impl SourceType {
    /// Value stored in the `source_type` column.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Docs => "docs",
        }
    }
}

impl fmt::Display for SourceType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for SourceType {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "folder" => Ok(Self::Folder),
            "docs" => Ok(Self::Docs),
            other => Err(format!("unknown source type: {other}")),
        }
    }
}

/// One selected documentation node of a `docs` source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSelection {
    /// Identifier of the selected node.
    pub id: String,
    /// Whether child nodes are synchronized too.
    pub include_descendants: bool,
    /// Explicitly excluded descendant identifiers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excluded_ids: Option<Vec<String>>,
}

/// A project, group or reference source (`@contracts/Project`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// Primary key.
    pub id: String,
    /// Project, group or source.
    pub kind: ProjectKind,
    /// Display name.
    pub name: String,
    /// Unique `@key` of projects and sources; `None` for groups.
    pub key: Option<String>,
    /// Absolute folder of the project.
    pub repo_path: String,
    /// Group the project belongs to.
    pub group_id: Option<String>,
    /// Icon name used by the client.
    pub icon: String,
    /// What the agent is told about the project, group or source.
    pub description: String,
    /// Default agent of the project or group.
    pub default_agent_id: Option<String>,
    /// Arbitrary project configuration.
    pub config: Value,
    /// Whether the project is hidden from Git operations.
    pub hide_from_git: bool,
    /// Normalized remote URL without credentials.
    pub clone_url: String,
    /// Path of the project on the code host.
    pub host_project_path: String,
    /// Validated Git settings stored for the project.
    pub git_settings: Value,
    /// Folder or docs source.
    pub source_type: SourceType,
    /// Integration connection used by a docs source.
    pub connection_id: Option<String>,
    /// Provider-specific documentation configuration.
    pub docs_config: Value,
    /// Selected documentation nodes.
    pub docs_selection: Vec<DocsSelection>,
    /// Documentation synchronization status owned by `docs-sources`.
    pub sync_status: String,
    /// Time of the last documentation synchronization.
    pub last_sync_at: Option<String>,
    /// Statistics of the last documentation synchronization.
    pub sync_stats: Value,
    /// Creation timestamp of the row.
    pub created_at: String,
}

/// A project together with the number of its open tasks.
///
/// The wire shape stays flat (`Project` fields plus `active_tasks`), matching
/// `listProjectsWithActiveTasks` of the Node server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectWithActiveTasks {
    /// Project fields.
    #[serde(flatten)]
    pub project: Project,
    /// Open tasks (`status <> 'done'`) of the project.
    pub active_tasks: u64,
}

/// What `inspect_project_git` tells the creation form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGitInspection {
    /// Whether the folder is inside a Git repository.
    pub repository: bool,
    /// Normalized `origin` without credentials.
    pub clone_url: String,
    /// Project path on the code host.
    pub host_project_path: String,
    /// The only connection whose host matches the remote, if unambiguous.
    pub connection_id: Option<String>,
}

/// Options of `create_project_from_folder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CreateFromFolderOptions {
    /// Clone the remote into the destination instead of connecting a folder.
    #[serde(default)]
    pub clone: bool,
    /// Accept an existing clone of the same repository.
    #[serde(default, alias = "reuseExisting")]
    pub reuse_existing: bool,
    /// Optional clone timeout in milliseconds.
    #[serde(default, alias = "timeoutMs")]
    pub timeout_ms: Option<u64>,
}

/// Minimal connection record needed to match a remote host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionSummary {
    /// Connection identifier.
    pub id: String,
    /// Service origin, for example `https://git.example.com`.
    pub base_url: String,
}

/// Supported remote address parsed by the Git module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedRemote {
    /// Address safe to show and persist: credentials removed.
    pub public_url: String,
    /// Lowercased host.
    pub host: String,
    /// Project path on the host without the final `.git`.
    pub project_path: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kinds_and_source_types_use_the_stored_names() {
        assert_eq!(ProjectKind::Project.to_string(), "project");
        assert_eq!(ProjectKind::Group.to_string(), "group");
        assert_eq!(ProjectKind::Source.to_string(), "source");
        assert_eq!(
            "source".parse::<ProjectKind>().unwrap(),
            ProjectKind::Source
        );
        assert!("unknown".parse::<ProjectKind>().is_err());

        assert_eq!(SourceType::Folder.to_string(), "folder");
        assert_eq!(SourceType::Docs.to_string(), "docs");
        assert_eq!("docs".parse::<SourceType>().unwrap(), SourceType::Docs);
        assert!("unknown".parse::<SourceType>().is_err());
    }

    #[test]
    fn project_serializes_to_the_node_contract_shape() {
        let project = Project {
            id: "project".into(),
            kind: ProjectKind::Source,
            name: "Docs".into(),
            key: Some("docs".into()),
            repo_path: "C:/data/sources/project".into(),
            group_id: None,
            icon: String::new(),
            description: String::new(),
            default_agent_id: None,
            config: json!({}),
            hide_from_git: true,
            clone_url: String::new(),
            host_project_path: String::new(),
            git_settings: json!({}),
            source_type: SourceType::Docs,
            connection_id: Some("connection".into()),
            docs_config: json!({ "root": "1" }),
            docs_selection: vec![DocsSelection {
                id: "1".into(),
                include_descendants: true,
                excluded_ids: None,
            }],
            sync_status: "idle".into(),
            last_sync_at: None,
            sync_stats: json!({}),
            created_at: "2026-01-01 00:00:00".into(),
        };
        let value = serde_json::to_value(&project).unwrap();
        assert_eq!(value["kind"], "source");
        assert_eq!(value["source_type"], "docs");
        assert_eq!(value["last_sync_at"], Value::Null);
        assert_eq!(value["docs_selection"][0]["id"], "1");
        assert!(value["docs_selection"][0].get("excluded_ids").is_none());

        let with_tasks = ProjectWithActiveTasks {
            project,
            active_tasks: 3,
        };
        let value = serde_json::to_value(&with_tasks).unwrap();
        assert_eq!(value["active_tasks"], 3);
        assert_eq!(value["name"], "Docs");
    }

    #[test]
    fn create_options_accept_snake_and_camel_case() {
        let snake: CreateFromFolderOptions =
            serde_json::from_value(json!({ "clone": true, "reuse_existing": true })).unwrap();
        assert!(snake.clone);
        assert!(snake.reuse_existing);
        let camel: CreateFromFolderOptions =
            serde_json::from_value(json!({ "reuseExisting": true, "timeoutMs": 5 })).unwrap();
        assert!(camel.reuse_existing);
        assert_eq!(camel.timeout_ms, Some(5));
    }
}
