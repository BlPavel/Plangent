//! Group repository links (`group_repo_links` table).
//!
//! A link connects two projects of one group: the upstream repository is the
//! source of copied files and hooks, while the target repository receives
//! them during multitask work.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

/// One file-copy rule of a group repository link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRepoLinkCopyRule {
    /// Source path or glob inside the upstream worktree.
    pub from: String,
    /// Destination path or folder inside the target worktree.
    pub to: String,
    /// `true` marks a temporary file that is cleaned up before Finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<bool>,
}

/// One `group_repo_links` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRepoLink {
    /// Primary key.
    pub id: String,
    /// Group owning the link.
    pub group_id: String,
    /// Upstream project of the group.
    pub upstream_project_id: String,
    /// Target project of the group.
    pub target_project_id: String,
    /// Ordering inside the group.
    pub position: i64,
    /// File copy rules.
    pub copy_files: Vec<GroupRepoLinkCopyRule>,
    /// Hook executed in the upstream project after its stage completes.
    pub after_complete: String,
    /// Hook executed in the target project before it starts.
    pub before_start: String,
    /// Hook executed in the target project before its commit.
    pub before_finish: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

/// Validated input of `create_group_repo_link`.
///
/// Missing optional fields use their Node defaults: `position` is assigned by
/// the repository, `copy_files` is empty and hooks are empty strings. Explicit
/// `null` for `copy_files` or a hook also falls back to that default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GroupRepoLinkInput {
    /// Upstream project identifier.
    pub upstream_project_id: String,
    /// Target project identifier.
    pub target_project_id: String,
    /// Optional explicit position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<i64>,
    /// File copy rules.
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub copy_files: Vec<GroupRepoLinkCopyRule>,
    /// Upstream completion hook.
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub after_complete: String,
    /// Target start hook.
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub before_start: String,
    /// Target finish hook.
    #[serde(
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub before_finish: String,
}

/// Partial update of a group repository link.
///
/// Absent fields keep their stored values. Explicit `null` clears
/// `copy_files` to an empty array and hooks to empty strings; `null` for an
/// endpoint or `position` is a validation error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GroupRepoLinkPatch {
    /// New upstream project identifier.
    #[serde(default, deserialize_with = "deserialize_present")]
    pub upstream_project_id: Option<String>,
    /// New target project identifier.
    #[serde(default, deserialize_with = "deserialize_present")]
    pub target_project_id: Option<String>,
    /// New position.
    #[serde(default, deserialize_with = "deserialize_present")]
    pub position: Option<i64>,
    /// New file copy rules; `null` clears them.
    #[serde(default, deserialize_with = "deserialize_option_null_default")]
    pub copy_files: Option<Vec<GroupRepoLinkCopyRule>>,
    /// New upstream completion hook; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_option_null_default")]
    pub after_complete: Option<String>,
    /// New target start hook; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_option_null_default")]
    pub before_start: Option<String>,
    /// New target finish hook; `null` clears it.
    #[serde(default, deserialize_with = "deserialize_option_null_default")]
    pub before_finish: Option<String>,
}

fn deserialize_present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer)
        .map(Some)
        .map_err(D::Error::custom)
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer)
        .map(Option::unwrap_or_default)
        .map_err(D::Error::custom)
}

fn deserialize_option_null_default<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer)
        .map(|value| Some(value.unwrap_or_default()))
        .map_err(D::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn input_defaults_missing_and_null_optional_fields() {
        let input: GroupRepoLinkInput = serde_json::from_value(json!({
            "upstream_project_id": "a",
            "target_project_id": "b",
            "copy_files": null,
            "after_complete": null,
            "before_start": null,
            "before_finish": null,
            "position": null,
        }))
        .unwrap();
        assert_eq!(input.position, None);
        assert!(input.copy_files.is_empty());
        assert_eq!(input.after_complete, "");
        assert_eq!(input.before_start, "");
        assert_eq!(input.before_finish, "");

        let minimal: GroupRepoLinkInput = serde_json::from_value(json!({
            "upstream_project_id": "a",
            "target_project_id": "b",
        }))
        .unwrap();
        assert_eq!(minimal, input);
    }

    #[test]
    fn patch_distinguishes_absent_and_null_fields() {
        let patch: GroupRepoLinkPatch = serde_json::from_value(json!({
            "copy_files": null,
            "after_complete": null,
            "position": 3,
        }))
        .unwrap();
        assert_eq!(patch.copy_files, Some(Vec::new()));
        assert_eq!(patch.after_complete, Some(String::new()));
        assert_eq!(patch.before_start, None);
        assert_eq!(patch.position, Some(3));

        assert!(serde_json::from_value::<GroupRepoLinkPatch>(json!({ "position": null })).is_err());
        assert!(serde_json::from_value::<GroupRepoLinkPatch>(
            json!({ "upstream_project_id": null })
        )
        .is_err());
    }

    #[test]
    fn copy_rule_omits_absent_cleanup() {
        let rule: GroupRepoLinkCopyRule =
            serde_json::from_value(json!({ "from": "a", "to": "b", "cleanup": null })).unwrap();
        assert_eq!(rule.cleanup, None);
        assert_eq!(
            serde_json::to_value(&rule).unwrap(),
            json!({ "from": "a", "to": "b" })
        );
    }
}
