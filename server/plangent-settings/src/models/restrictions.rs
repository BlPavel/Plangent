//! Agent restriction rule types.

use serde::{Deserialize, Serialize};

/// Level at which a restriction rule is defined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionScope {
    /// Applies to every project.
    Global,
    /// Applies to the projects of one group.
    Group,
    /// Applies only to one project.
    Project,
}

impl RestrictionScope {
    /// Stable storage value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Group => "group",
            Self::Project => "project",
        }
    }

    /// Parses a stored value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "global" => Some(Self::Global),
            "group" => Some(Self::Group),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

/// Operation kind a restriction rule matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionRuleKind {
    /// Shell command text.
    Command,
    /// File path read by an agent.
    ReadFile,
    /// File path changed or removed by an agent.
    WriteFile,
}

impl RestrictionRuleKind {
    /// Stable storage value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::ReadFile => "read_file",
            Self::WriteFile => "write_file",
        }
    }

    /// Parses a stored value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "command" => Some(Self::Command),
            "read_file" => Some(Self::ReadFile),
            "write_file" => Some(Self::WriteFile),
            _ => None,
        }
    }
}

/// How a restriction rule pattern is matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionMatchMode {
    /// Glob mask for file paths.
    Glob,
    /// Case-insensitive substring for commands.
    Substring,
    /// Regular expression for commands.
    Regex,
}

impl RestrictionMatchMode {
    /// Stable storage value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Glob => "glob",
            Self::Substring => "substring",
            Self::Regex => "regex",
        }
    }

    /// Parses a stored value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "glob" => Some(Self::Glob),
            "substring" => Some(Self::Substring),
            "regex" => Some(Self::Regex),
            _ => None,
        }
    }
}

/// Action applied when a restriction rule matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestrictionAction {
    /// Ask the developer for confirmation.
    #[default]
    Ask,
    /// Refuse the operation.
    Deny,
}

impl RestrictionAction {
    /// Stable storage value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }

    /// Parses a stored value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// Stored restriction rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestrictionRuleRecord {
    /// Rule identifier.
    pub id: String,
    /// Level the rule belongs to.
    pub scope: RestrictionScope,
    /// `None` for `global`, group id for `group`, project id for `project`.
    pub target_id: Option<String>,
    /// Projects that excluded this inherited rule.
    pub excluded: Vec<String>,
    /// Source rule a detached project copy was created from.
    pub detached_from: Option<String>,
    /// Operation kind.
    pub kind: RestrictionRuleKind,
    /// Pattern matched by the rule.
    pub pattern: String,
    /// Pattern matching mode.
    pub match_mode: RestrictionMatchMode,
    /// Action on match.
    pub action: RestrictionAction,
    /// Whether the rule is active.
    pub enabled: bool,
    /// Short human-readable rule name.
    pub title: String,
    /// Optional longer description.
    pub description: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

/// Rule attached to a requested level with its effective origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRestrictionRule {
    /// Stored rule.
    pub rule: RestrictionRuleRecord,
    /// Level the rule actually comes from for the requested target.
    pub origin: RestrictionScope,
}

/// Input for creating or updating a restriction rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestrictionRuleInput {
    /// Rule level.
    pub scope: RestrictionScope,
    /// Group or project target id; must be `None` for `global`.
    pub target_id: Option<String>,
    /// Operation kind.
    pub kind: RestrictionRuleKind,
    /// Pattern matched by the rule.
    pub pattern: String,
    /// Pattern matching mode.
    pub match_mode: RestrictionMatchMode,
    /// Action on match.
    pub action: RestrictionAction,
    /// Whether the rule is enabled.
    pub enabled: bool,
    /// Short human-readable rule name.
    pub title: String,
    /// Optional longer description.
    pub description: String,
}

/// Partial overrides applied when detaching an inherited rule to a project.
///
/// Scope and target are fixed to `Project` and the detaching project id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RestrictionRuleOverrides {
    /// Replacement operation kind.
    pub kind: Option<RestrictionRuleKind>,
    /// Replacement pattern.
    pub pattern: Option<String>,
    /// Replacement matching mode.
    pub match_mode: Option<RestrictionMatchMode>,
    /// Replacement action.
    pub action: Option<RestrictionAction>,
    /// Replacement enabled flag.
    pub enabled: Option<bool>,
    /// Replacement title.
    pub title: Option<String>,
    /// Replacement description.
    pub description: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_use_the_wire_spelling() {
        assert_eq!(
            serde_json::to_string(&RestrictionScope::Project).unwrap(),
            "\"project\""
        );
        assert_eq!(
            serde_json::to_string(&RestrictionRuleKind::ReadFile).unwrap(),
            "\"read_file\""
        );
        assert_eq!(
            serde_json::to_string(&RestrictionMatchMode::Substring).unwrap(),
            "\"substring\""
        );
        assert_eq!(
            serde_json::to_string(&RestrictionAction::Ask).unwrap(),
            "\"ask\""
        );
        assert_eq!(
            serde_json::to_string(&RestrictionAction::Deny).unwrap(),
            "\"deny\""
        );
        for (value, kind) in [
            ("command", RestrictionRuleKind::Command),
            ("read_file", RestrictionRuleKind::ReadFile),
            ("write_file", RestrictionRuleKind::WriteFile),
        ] {
            assert_eq!(RestrictionRuleKind::parse(value), Some(kind));
            assert_eq!(kind.as_str(), value);
        }
        assert_eq!(RestrictionRuleKind::parse("other"), None);
    }

    #[test]
    fn overrides_accept_a_single_field() {
        let overrides: RestrictionRuleOverrides =
            serde_json::from_str(r#"{"action":"deny"}"#).expect("partial overrides");
        assert_eq!(overrides.action, Some(RestrictionAction::Deny));
        assert_eq!(overrides.kind, None);
        assert_eq!(overrides.pattern, None);
        assert_eq!(overrides.match_mode, None);
        assert_eq!(overrides.enabled, None);
        assert_eq!(overrides.title, None);
        assert_eq!(overrides.description, None);
        assert_eq!(
            serde_json::from_str::<RestrictionRuleOverrides>("{}").unwrap(),
            RestrictionRuleOverrides::default()
        );
    }
}
