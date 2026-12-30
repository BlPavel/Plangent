//! Feedback («Замечания») settings: scopes, inheritance state and patches.
//!
//! Keys live in `app_settings` under `feedback_settings` (global) and
//! `feedback_settings:<scopeId>` (group or project). Effective values inherit
//! `project → group → global → built-in default`; every key can be overridden
//! independently, including an explicit `null` agent selection which differs
//! from removing the override.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use super::error::{SettingsError, SettingsResult};

/// Settings keys of the feedback section in contract order.
pub const FEEDBACK_SETTING_FIELDS: [&str; 5] = [
    "capture_enabled",
    "extractor_agent",
    "analyzer_agent",
    "min_sample_tasks",
    "raw_buffer_days",
];

/// Level at which feedback settings are overridden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackSettingsScope {
    /// App-wide defaults.
    Global,
    /// Settings of one group.
    Group,
    /// Settings of one project.
    Project,
}

impl FeedbackSettingsScope {
    /// Stable storage value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Group => "group",
            Self::Project => "project",
        }
    }

    /// Parses a scope value; `None` for an unknown scope.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "global" => Some(Self::Global),
            "group" => Some(Self::Group),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

/// Key of one feedback setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackSettingKey {
    /// Whether developer remarks are captured.
    CaptureEnabled,
    /// Agent extracting cards from raw remarks.
    ExtractorAgent,
    /// Agent analyzing cycles.
    AnalyzerAgent,
    /// Minimum tasks in a sample before comparison.
    MinSampleTasks,
    /// Retention of processed raw remarks.
    RawBufferDays,
}

impl FeedbackSettingKey {
    /// Stable key name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CaptureEnabled => "capture_enabled",
            Self::ExtractorAgent => "extractor_agent",
            Self::AnalyzerAgent => "analyzer_agent",
            Self::MinSampleTasks => "min_sample_tasks",
            Self::RawBufferDays => "raw_buffer_days",
        }
    }

    /// Parses a stored or request key name.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "capture_enabled" => Some(Self::CaptureEnabled),
            "extractor_agent" => Some(Self::ExtractorAgent),
            "analyzer_agent" => Some(Self::AnalyzerAgent),
            "min_sample_tasks" => Some(Self::MinSampleTasks),
            "raw_buffer_days" => Some(Self::RawBufferDays),
            _ => None,
        }
    }
}

/// Source of one resolved feedback setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackSettingSource {
    /// Defined at the requested scope.
    Own,
    /// Inherited from the project's group.
    Group,
    /// Inherited from the app-wide level.
    Global,
    /// Built-in default.
    Default,
}

/// Explicit agent selection of an extractor or analyzer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackAgentSelection {
    /// Agent catalog identifier.
    pub agent_id: String,
    /// Optional model override; omitted when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning effort override; omitted when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Effective feedback settings with every field filled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackSettings {
    /// Whether developer remarks are captured.
    pub capture_enabled: bool,
    /// Extractor agent selection or `None`.
    pub extractor_agent: Option<FeedbackAgentSelection>,
    /// Analyzer agent selection or `None`.
    pub analyzer_agent: Option<FeedbackAgentSelection>,
    /// Minimum tasks in a sample.
    pub min_sample_tasks: i64,
    /// Days to keep processed raw remarks.
    pub raw_buffer_days: i64,
}

impl Default for FeedbackSettings {
    fn default() -> Self {
        Self {
            capture_enabled: true,
            extractor_agent: None,
            analyzer_agent: None,
            min_sample_tasks: 5,
            raw_buffer_days: 7,
        }
    }
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

/// Partial feedback settings of one level.
///
/// Every ordinary field is `None` when absent. Agent selections use a double
/// option so an explicit `null` override stays distinct from an absent key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackSettingsPatch {
    /// Capture switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_enabled: Option<bool>,
    /// Extractor agent; `Some(None)` is an explicit `null` override.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub extractor_agent: Option<Option<FeedbackAgentSelection>>,
    /// Analyzer agent; `Some(None)` is an explicit `null` override.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub analyzer_agent: Option<Option<FeedbackAgentSelection>>,
    /// Minimum tasks in a sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_sample_tasks: Option<i64>,
    /// Days to keep processed raw remarks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_buffer_days: Option<i64>,
}

impl FeedbackSettingsPatch {
    /// Whether the patch has no present keys at all.
    pub fn is_empty(&self) -> bool {
        self.capture_enabled.is_none()
            && self.extractor_agent.is_none()
            && self.analyzer_agent.is_none()
            && self.min_sample_tasks.is_none()
            && self.raw_buffer_days.is_none()
    }

    /// Removes one key from the patch (reset to the inherited value).
    pub fn clear(&mut self, key: FeedbackSettingKey) {
        match key {
            FeedbackSettingKey::CaptureEnabled => self.capture_enabled = None,
            FeedbackSettingKey::ExtractorAgent => self.extractor_agent = None,
            FeedbackSettingKey::AnalyzerAgent => self.analyzer_agent = None,
            FeedbackSettingKey::MinSampleTasks => self.min_sample_tasks = None,
            FeedbackSettingKey::RawBufferDays => self.raw_buffer_days = None,
        }
    }

    /// Overwrites every present key of `other` on this patch.
    pub fn apply(&mut self, other: &FeedbackSettingsPatch) {
        if let Some(value) = other.capture_enabled {
            self.capture_enabled = Some(value);
        }
        if let Some(agent) = &other.extractor_agent {
            self.extractor_agent = Some(agent.clone());
        }
        if let Some(agent) = &other.analyzer_agent {
            self.analyzer_agent = Some(agent.clone());
        }
        if let Some(value) = other.min_sample_tasks {
            self.min_sample_tasks = Some(value);
        }
        if let Some(value) = other.raw_buffer_days {
            self.raw_buffer_days = Some(value);
        }
    }

    /// Validates ranges and agent existence and normalizes empty model/effort.
    pub fn validate(
        &self,
        lookup_agent: &dyn Fn(&str) -> SettingsResult<bool>,
    ) -> SettingsResult<Self> {
        let mut normalized = Self::default();
        if let Some(value) = self.capture_enabled {
            normalized.capture_enabled = Some(value);
        }
        if let Some(agent) = &self.extractor_agent {
            normalized.extractor_agent = Some(validate_agent_selection(
                "extractor_agent",
                agent.as_ref(),
                lookup_agent,
            )?);
        }
        if let Some(agent) = &self.analyzer_agent {
            normalized.analyzer_agent = Some(validate_agent_selection(
                "analyzer_agent",
                agent.as_ref(),
                lookup_agent,
            )?);
        }
        if let Some(value) = self.min_sample_tasks {
            if value < 1 {
                return Err(SettingsError::Validation {
                    message: "min_sample_tasks must be an integer >= 1".to_string(),
                });
            }
            normalized.min_sample_tasks = Some(value);
        }
        if let Some(value) = self.raw_buffer_days {
            if value < 0 {
                return Err(SettingsError::Validation {
                    message: "raw_buffer_days must be an integer >= 0".to_string(),
                });
            }
            normalized.raw_buffer_days = Some(value);
        }
        Ok(normalized)
    }
}

fn validate_agent_selection(
    key: &str,
    selection: Option<&FeedbackAgentSelection>,
    lookup_agent: &dyn Fn(&str) -> SettingsResult<bool>,
) -> SettingsResult<Option<FeedbackAgentSelection>> {
    let Some(selection) = selection else {
        return Ok(None);
    };
    if selection.agent_id.trim().is_empty() {
        return Err(SettingsError::Validation {
            message: format!("{key}.agent_id must be a non-empty string"),
        });
    }
    if !lookup_agent(&selection.agent_id)? {
        return Err(SettingsError::Validation {
            message: format!("Agent not found: {}", selection.agent_id),
        });
    }
    Ok(Some(FeedbackAgentSelection {
        agent_id: selection.agent_id.clone(),
        model: selection.model.clone().filter(|value| !value.is_empty()),
        effort: selection.effort.clone().filter(|value| !value.is_empty()),
    }))
}

/// Effective values, per-key sources and own overrides of one scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackSettingsState {
    /// Overrides defined directly at the requested scope.
    pub own: FeedbackSettingsPatch,
    /// Effective values after inheritance.
    pub values: FeedbackSettings,
    /// Source of each key (`own | group | global | default`).
    pub sources: BTreeMap<String, FeedbackSettingSource>,
}

/// Request body of a feedback settings save.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveFeedbackSettingsInput {
    /// Validated patch to apply on the own level.
    pub settings: Option<FeedbackSettingsPatch>,
    /// Keys to remove from the own level (revert to inheritance).
    pub reset: Vec<FeedbackSettingKey>,
}
