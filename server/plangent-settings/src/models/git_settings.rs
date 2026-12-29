//! Git settings types and their built-in defaults.

use serde::{Deserialize, Serialize};

macro_rules! git_setting_fields {
    ($callback:ident) => {
        $callback! {
            workspace_copy_files,
            workspace_link_dirs,
            workspace_setup_command,
            workspace_ports,
            auto_review,
            commit_pattern,
            forbidden_patterns,
            include_description,
            finish_scenario,
            branch_prefixes,
            base_branch,
            mr_description_prompt,
            mr_remove_branch,
            mr_squash,
            mr_reviewers,
            mr_assignees,
            git_agent_id,
            git_agent_model,
            git_agent_effort,
            review_agent_id,
            review_agent_model,
            review_agent_effort,
            review_skill_id,
            fixer_agent_id,
            fixer_agent_model,
            fixer_agent_effort,
            fixer_agent_policy,
            conflict_agent_id,
            conflict_agent_model,
            conflict_agent_effort,
            conflict_mode,
            conflict_auto_start,
            orchestrator_enabled,
            orchestrator_agent_id,
            orchestrator_agent_model,
            orchestrator_agent_effort,
            queue_agent_id,
            queue_agent_model,
            queue_agent_effort,
            code_review_auto_fix,
            code_review_auto_fix_iterations,
            code_review_auto_fix_target,
            plan_auto_review,
            plan_review_auto_fix,
            architecture_auto_review,
            architecture_review_auto_fix,
            qa_auto_review,
            qa_review_auto_fix,
        }
    };
}

macro_rules! field_names {
    ($($field:ident),* $(,)?) => {
        &[$(stringify!($field)),*]
    };
}

/// Every Git setting field in contract order.
pub const GIT_SETTING_FIELDS: &[&str] = git_setting_fields!(field_names);

/// Effective Git settings with every field filled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSettings {
    /// Files copied into each task workspace.
    pub workspace_copy_files: Vec<String>,
    /// Folders linked into each task workspace.
    pub workspace_link_dirs: Vec<String>,
    /// Command run after the workspace is prepared.
    pub workspace_setup_command: String,
    /// `NAME=PORT` entries of the main folder.
    pub workspace_ports: Vec<String>,
    /// Whether review starts automatically.
    pub auto_review: bool,
    /// Required commit message pattern.
    pub commit_pattern: String,
    /// Patterns rejected in commit messages.
    pub forbidden_patterns: Vec<String>,
    /// Whether the task description goes into the MR.
    pub include_description: bool,
    /// What finishing the work does.
    pub finish_scenario: String,
    /// Allowed branch prefixes.
    pub branch_prefixes: Vec<String>,
    /// Base branch of the project.
    pub base_branch: String,
    /// Prompt for the MR description.
    pub mr_description_prompt: String,
    /// Whether the source branch is removed after the MR.
    pub mr_remove_branch: bool,
    /// Whether merge request commits are squashed.
    pub mr_squash: bool,
    /// Reviewers added to merge requests.
    pub mr_reviewers: Vec<String>,
    /// Assignees added to merge requests.
    pub mr_assignees: Vec<String>,
    /// Agent that prepares commits and merge requests.
    pub git_agent_id: String,
    /// Model of the git agent.
    pub git_agent_model: String,
    /// Reasoning effort of the git agent.
    pub git_agent_effort: String,
    /// Agent that reviews code with the developer.
    pub review_agent_id: String,
    /// Model of the review agent.
    pub review_agent_model: String,
    /// Reasoning effort of the review agent.
    pub review_agent_effort: String,
    /// Review skill selected for the project.
    pub review_skill_id: String,
    /// Agent that executes review remarks.
    pub fixer_agent_id: String,
    /// Model of the fixer agent.
    pub fixer_agent_model: String,
    /// Reasoning effort of the fixer agent.
    pub fixer_agent_effort: String,
    /// Fixer agent policy (`ask`, `allow-edits`, `allow-all`); the default is `allow-all`.
    pub fixer_agent_policy: String,
    /// Agent that resolves merge/rebase conflicts.
    pub conflict_agent_id: String,
    /// Model of the conflict agent.
    pub conflict_agent_model: String,
    /// Reasoning effort of the conflict agent.
    pub conflict_agent_effort: String,
    /// How conflict resolutions are applied (`auto` or `check`).
    pub conflict_mode: String,
    /// Whether the conflict agent starts automatically after a manual merge/rebase stops.
    pub conflict_auto_start: bool,
    /// Whether the queue orchestrator is enabled.
    pub orchestrator_enabled: bool,
    /// Agent that supervises stuck queue steps.
    pub orchestrator_agent_id: String,
    /// Model of the orchestrator agent.
    pub orchestrator_agent_model: String,
    /// Reasoning effort of the orchestrator agent.
    pub orchestrator_agent_effort: String,
    /// Agent that executes queue steps.
    pub queue_agent_id: String,
    /// Model of the queue execution agent.
    pub queue_agent_model: String,
    /// Reasoning effort of the queue execution agent.
    pub queue_agent_effort: String,
    /// Whether code review remarks are fixed automatically by default.
    pub code_review_auto_fix: bool,
    /// Number of «review → fix» cycles by default (1..=10).
    pub code_review_auto_fix_iterations: u8,
    /// Default recipient of code review fixes (`work` or `fixer`).
    pub code_review_auto_fix_target: String,
    /// Whether a plan is reviewed automatically after composing.
    pub plan_auto_review: bool,
    /// Whether plan review remarks are fixed automatically.
    pub plan_review_auto_fix: bool,
    /// Whether architecture is reviewed automatically after composing.
    pub architecture_auto_review: bool,
    /// Whether architecture review remarks are fixed automatically.
    pub architecture_review_auto_fix: bool,
    /// Whether QA is reviewed automatically after composing.
    pub qa_auto_review: bool,
    /// Whether QA review remarks are fixed automatically.
    pub qa_review_auto_fix: bool,
}

impl Default for GitSettings {
    fn default() -> Self {
        Self {
            workspace_copy_files: Vec::new(),
            workspace_link_dirs: Vec::new(),
            workspace_setup_command: String::new(),
            workspace_ports: Vec::new(),
            auto_review: false,
            commit_pattern: String::new(),
            forbidden_patterns: vec![
                r"^Co-Authored-By:.*(Claude|anthropic)".to_string(),
                r"noreply@anthropic\.com".to_string(),
                r"Generated with \[?Claude Code".to_string(),
                "🤖 Generated with".to_string(),
            ],
            include_description: false,
            finish_scenario: "nothing".to_string(),
            branch_prefixes: vec![
                "feature".to_string(),
                "fix".to_string(),
                "hotfix".to_string(),
            ],
            base_branch: String::new(),
            mr_description_prompt: String::new(),
            mr_remove_branch: false,
            mr_squash: false,
            mr_reviewers: Vec::new(),
            mr_assignees: Vec::new(),
            git_agent_id: String::new(),
            git_agent_model: String::new(),
            git_agent_effort: String::new(),
            review_agent_id: String::new(),
            review_agent_model: String::new(),
            review_agent_effort: String::new(),
            review_skill_id: String::new(),
            fixer_agent_id: String::new(),
            fixer_agent_model: String::new(),
            fixer_agent_effort: String::new(),
            fixer_agent_policy: "allow-all".to_string(),
            conflict_agent_id: String::new(),
            conflict_agent_model: String::new(),
            conflict_agent_effort: String::new(),
            conflict_mode: "auto".to_string(),
            conflict_auto_start: false,
            orchestrator_enabled: false,
            orchestrator_agent_id: String::new(),
            orchestrator_agent_model: String::new(),
            orchestrator_agent_effort: String::new(),
            queue_agent_id: String::new(),
            queue_agent_model: String::new(),
            queue_agent_effort: String::new(),
            code_review_auto_fix: false,
            code_review_auto_fix_iterations: 1,
            code_review_auto_fix_target: "work".to_string(),
            plan_auto_review: false,
            plan_review_auto_fix: false,
            architecture_auto_review: false,
            architecture_review_auto_fix: false,
            qa_auto_review: false,
            qa_review_auto_fix: false,
        }
    }
}

impl GitSettings {
    /// Applies every key present in `partial` over the current values.
    pub(crate) fn apply(&mut self, partial: &PartialGitSettings) {
        macro_rules! apply_fields {
            ($($field:ident),* $(,)?) => {
                $(
                    if let Some(value) = &partial.$field {
                        self.$field = value.clone();
                    }
                )*
            };
        }
        git_setting_fields!(apply_fields);
    }
}

/// Only the keys present in the stored JSON object.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialGitSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_copy_files: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_link_dirs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_setup_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_ports: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forbidden_patterns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_description: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_scenario: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_prefixes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr_description_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr_remove_branch: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr_squash: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr_reviewers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mr_assignees: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_agent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_agent_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_agent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_agent_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_skill_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixer_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixer_agent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixer_agent_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixer_agent_policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_agent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_agent_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_auto_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_agent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_agent_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_agent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_agent_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_review_auto_fix: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_review_auto_fix_iterations: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_review_auto_fix_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_auto_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_review_auto_fix: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture_auto_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture_review_auto_fix: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa_auto_review: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qa_review_auto_fix: Option<bool>,
}

impl PartialGitSettings {
    /// Whether the key is present in this partial object.
    pub fn is_set(&self, field: &str) -> bool {
        macro_rules! is_set_fields {
            ($($field:ident),* $(,)?) => {
                match field {
                    $(stringify!($field) => self.$field.is_some(),)*
                    _ => false,
                }
            };
        }
        git_setting_fields!(is_set_fields)
    }
}

/// Source level of one effective Git setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingSource {
    /// The project itself.
    Project,
    /// The project's group.
    Group,
    /// App-wide settings from «Настройки».
    Global,
    /// Built-in defaults.
    Default,
}

/// Effective Git settings with the source of each field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedGitSettings {
    /// Fully filled effective values.
    pub values: GitSettings,
    /// Source of every field, keyed by the contract field name.
    pub sources: std::collections::BTreeMap<String, SettingSource>,
}

/// Parsed `NAME=PORT` entry of `workspace_ports`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePort {
    /// Environment variable name.
    pub name: String,
    /// Port in the main folder.
    pub port: u16,
}
