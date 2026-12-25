//! Agent catalog types: layout profiles, records, inputs and presets.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use serde::{Deserialize, Deserializer, Serialize};

use super::error::{SettingsError, SettingsResult};

/// Message returned when an agent display name is already taken.
pub(crate) const DUPLICATE_AGENT_NAME: &str = "Агент с таким названием уже есть";

/// Error for a duplicate non-deleted agent display name.
pub(crate) fn duplicate_agent_name_error() -> SettingsError {
    SettingsError::Validation {
        message: DUPLICATE_AGENT_NAME.to_string(),
    }
}

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

/// One instruction directory layout (`skills` or `commands`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutSlot {
    pub dir: String,
    pub global: String,
    pub file: String,
    #[serde(default, rename = "asSkill")]
    pub as_skill: bool,
    #[serde(default, rename = "asMerged")]
    pub as_merged: bool,
}

/// Main instruction file layout (`CLAUDE.md`, `AGENTS.md`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MainLayout {
    pub file: String,
    pub global: String,
}

/// Where an agent reads library instructions from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutProfile {
    #[serde(default)]
    pub skills: Option<LayoutSlot>,
    #[serde(default)]
    pub commands: Option<LayoutSlot>,
    #[serde(default)]
    pub main: Option<MainLayout>,
}

fn validate_project_relative(
    label: &str,
    value: &str,
    allow_trailing_slash: bool,
) -> SettingsResult<()> {
    let invalid = || validation(format!("Invalid layout {label} path: {value}"));
    if value.is_empty() || value.contains('\0') {
        return Err(invalid());
    }
    let normalized = value.replace('\\', "/");
    let trimmed = if allow_trailing_slash {
        normalized.trim_end_matches('/')
    } else {
        normalized.as_str()
    };
    if trimmed.is_empty()
        || Path::new(value).is_absolute()
        || normalized.starts_with('/')
        || trimmed.starts_with('/')
    {
        return Err(invalid());
    }
    for segment in trimmed.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.eq_ignore_ascii_case(".git")
            || segment.contains(':')
            || segment.contains('\0')
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn validate_absolute_global(label: &str, value: &str) -> SettingsResult<()> {
    let invalid = || validation(format!("Invalid layout {label} path: {value}"));
    let path = Path::new(value);
    if !path.is_absolute() {
        return Err(invalid());
    }
    for component in path.components() {
        match component {
            Component::ParentDir | Component::CurDir => return Err(invalid()),
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name.contains('\0') || name.eq_ignore_ascii_case(".git") {
                    return Err(invalid());
                }
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Ok(())
}

fn validate_global_path(
    label: &str,
    value: &str,
    allow_trailing_slash: bool,
) -> SettingsResult<()> {
    let invalid = || validation(format!("Invalid layout {label} path: {value}"));
    if value.is_empty() || value.contains('\0') {
        return Err(invalid());
    }
    let normalized = value.replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("~/") {
        validate_project_relative(label, rest, allow_trailing_slash)
    } else if normalized == "~" {
        Err(invalid())
    } else {
        validate_absolute_global(label, value)
    }
}

impl LayoutProfile {
    /// Validates project-relative and global paths of every configured slot.
    pub fn validate(&self) -> SettingsResult<()> {
        for (slot_name, slot) in [
            ("skills", self.skills.as_ref()),
            ("commands", self.commands.as_ref()),
        ] {
            let Some(slot) = slot else { continue };
            validate_project_relative(&format!("{slot_name}.dir"), &slot.dir, true)?;
            validate_global_path(&format!("{slot_name}.global"), &slot.global, true)?;
            if slot.file.is_empty() || slot.file.contains('\0') {
                return Err(validation(format!(
                    "Invalid layout {slot_name}.file path: {}",
                    slot.file
                )));
            }
            let file = slot.file.replace("<slug>", "slug");
            validate_project_relative(&format!("{slot_name}.file"), &file, false)?;
        }
        if let Some(main) = &self.main {
            validate_project_relative("main.file", &main.file, false)?;
            validate_global_path("main.global", &main.global, false)?;
        }
        Ok(())
    }
}

/// Result of a low-level agent catalog update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentUpdateOutcome {
    /// Updated catalog record.
    pub agent: AgentRecord,
    /// Whether connection-related settings changed.
    pub connection_changed: bool,
    /// Whether CLI/install-related settings changed.
    pub install_changed: bool,
}

/// Result of a low-level agent soft deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedAgentRecord {
    /// Soft-deleted catalog record (`[deleted:<id>]` name, inactive).
    pub agent: AgentRecord,
    /// Display name without the `[deleted:<id>]` suffix.
    pub display_name: String,
}

/// Stored agent catalog record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    pub acp_command: String,
    pub acp_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub use_proxy: bool,
    pub command: String,
    pub update_command: String,
    pub layout_profile: Option<LayoutProfile>,
    pub model: String,
    pub reasoning_effort: String,
    pub active: bool,
    pub created_at: String,
}

/// Input for creating an agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentInput {
    pub name: String,
    pub acp_command: String,
    pub acp_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub use_proxy: bool,
    pub command: String,
    pub update_command: String,
    pub layout_profile: Option<LayoutProfile>,
    pub model: String,
    pub reasoning_effort: String,
    pub active: Option<bool>,
}

impl AgentInput {
    /// Validates fields required before inserting an agent.
    pub fn validate(&self) -> SettingsResult<()> {
        if self.name.trim().is_empty() {
            return Err(validation("Укажите название агента"));
        }
        if self.acp_command.trim().is_empty() {
            return Err(validation("Укажите команду ACP-адаптера"));
        }
        if let Some(profile) = &self.layout_profile {
            profile.validate()?;
        }
        Ok(())
    }
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

/// Partial update of an agent; `None` leaves a field unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPatch {
    pub name: Option<String>,
    pub acp_command: Option<String>,
    pub acp_args: Option<Vec<String>>,
    pub env: Option<BTreeMap<String, String>>,
    pub use_proxy: Option<bool>,
    pub command: Option<String>,
    pub update_command: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub layout_profile: Option<Option<LayoutProfile>>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub active: Option<bool>,
}

impl AgentPatch {
    /// Validates every field present in the patch.
    pub fn validate(&self) -> SettingsResult<()> {
        if let Some(name) = &self.name {
            if name.trim().is_empty() {
                return Err(validation("Укажите название агента"));
            }
        }
        if let Some(command) = &self.acp_command {
            if command.trim().is_empty() {
                return Err(validation("Укажите команду ACP-адаптера"));
            }
        }
        if let Some(Some(profile)) = &self.layout_profile {
            profile.validate()?;
        }
        Ok(())
    }
}

/// Declarative preset of a known agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPreset {
    pub id: String,
    pub name: String,
    pub acp_command: String,
    pub acp_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub command: String,
    pub update_command: String,
    pub layout_profile: Option<LayoutProfile>,
}

/// Preset id used by the built-in seeded agent id.
pub fn preset_id_for_seeded_agent(agent_id: &str) -> Option<&'static str> {
    match agent_id {
        "agent-claude" => Some("claude"),
        "agent-codex" => Some("codex"),
        _ => None,
    }
}

/// Built-in agent id seeded from a preset id.
pub fn seeded_agent_id_for_preset(preset_id: &str) -> Option<&'static str> {
    match preset_id {
        "claude" => Some("agent-claude"),
        "codex" => Some("agent-codex"),
        _ => None,
    }
}

impl AgentPreset {
    /// Agent id created for this preset during seeding, if it is built-in.
    pub fn seeded_agent_id(&self) -> Option<&'static str> {
        seeded_agent_id_for_preset(&self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid_profile() -> LayoutProfile {
        LayoutProfile {
            skills: Some(LayoutSlot {
                dir: ".agents/skills".to_string(),
                global: "~/.agents/skills".to_string(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            commands: Some(LayoutSlot {
                dir: ".agents/skills".to_string(),
                global: "~/.agents/skills".to_string(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: true,
                as_merged: false,
            }),
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.codex/AGENTS.md".to_string(),
            }),
        }
    }

    #[test]
    fn layout_profile_uses_camel_case_flags_and_defaults() {
        let profile: LayoutProfile = serde_json::from_value(json!({
            "skills": {
                "dir": ".agents/skills",
                "global": "~/.agents/skills",
                "file": "plangent-<slug>/SKILL.md",
                "asSkill": true,
                "asMerged": true
            },
            "commands": {
                "dir": ".agents/skills",
                "global": "~/.agents/skills",
                "file": "plangent-<slug>/SKILL.md"
            },
            "main": { "file": "AGENTS.md", "global": "~/.codex/AGENTS.md" }
        }))
        .unwrap();
        let skills = profile.skills.as_ref().unwrap();
        assert!(skills.as_skill);
        assert!(skills.as_merged);
        let commands = profile.commands.as_ref().unwrap();
        assert!(!commands.as_skill);
        assert!(!commands.as_merged);
        assert_eq!(profile.main.as_ref().unwrap().file, "AGENTS.md");

        let encoded = serde_json::to_value(&profile).unwrap();
        assert_eq!(encoded["skills"]["asSkill"], json!(true));
        assert_eq!(encoded["skills"]["asMerged"], json!(true));
        assert!(encoded["skills"].get("as_skill").is_none());

        let missing: LayoutProfile = serde_json::from_value(json!({})).unwrap();
        assert_eq!(missing, LayoutProfile::default());
    }

    #[test]
    fn layout_profile_validation_rejects_unsafe_paths() {
        assert!(valid_profile().validate().is_ok());

        for bad_dir in [
            "",
            "/tmp/skills",
            "../skills",
            ".git/skills",
            "a/../b",
            "a\0b",
            "C:/skills",
        ] {
            let mut profile = valid_profile();
            profile.skills.as_mut().unwrap().dir = bad_dir.to_string();
            assert!(
                matches!(profile.validate(), Err(SettingsError::Validation { .. })),
                "dir must be rejected: {bad_dir:?}"
            );
        }
        for bad_file in [
            "",
            "../SKILL.md",
            ".git/config",
            "/abs/SKILL.md",
            "plangent-<slug>/../SKILL.md",
        ] {
            let mut profile = valid_profile();
            profile.skills.as_mut().unwrap().file = bad_file.to_string();
            assert!(
                matches!(profile.validate(), Err(SettingsError::Validation { .. })),
                "file must be rejected: {bad_file:?}"
            );
        }
        for bad_global in ["", "relative/path", "~/../outside", "~/.git/config", "~"] {
            let mut profile = valid_profile();
            profile.skills.as_mut().unwrap().global = bad_global.to_string();
            assert!(
                matches!(profile.validate(), Err(SettingsError::Validation { .. })),
                "global must be rejected: {bad_global:?}"
            );
        }
        let mut bad_main = valid_profile();
        bad_main.main.as_mut().unwrap().file = "../AGENTS.md".to_string();
        assert!(matches!(
            bad_main.validate(),
            Err(SettingsError::Validation { .. })
        ));
    }

    #[test]
    fn agent_input_deserializes_with_defaults_and_validates_fields() {
        let input: AgentInput = serde_json::from_value(json!({
            "name": "Agent",
            "acp_command": "npx",
            "acp_args": ["--yes", "adapter"]
        }))
        .unwrap();
        assert_eq!(input.name, "Agent");
        assert_eq!(input.acp_command, "npx");
        assert_eq!(input.acp_args, vec!["--yes", "adapter"]);
        assert!(input.env.is_empty());
        assert!(!input.use_proxy);
        assert_eq!(input.active, None);
        assert!(input.layout_profile.is_none());

        let mut valid = input.clone();
        valid.layout_profile = Some(valid_profile());
        valid.validate().expect("valid input");

        let mut invalid_name = input.clone();
        invalid_name.name = "   ".to_string();
        let error = invalid_name.validate().unwrap_err();
        assert!(matches!(error, SettingsError::Validation { .. }));
        assert_eq!(error.to_string(), "Укажите название агента");

        let mut invalid_command = input.clone();
        invalid_command.acp_command = " ".to_string();
        let error = invalid_command.validate().unwrap_err();
        assert_eq!(error.to_string(), "Укажите команду ACP-адаптера");

        let mut invalid_layout = input;
        let mut profile = valid_profile();
        profile.main.as_mut().unwrap().file = "../CLAUDE.md".to_string();
        invalid_layout.layout_profile = Some(profile);
        assert!(matches!(
            invalid_layout.validate(),
            Err(SettingsError::Validation { .. })
        ));
    }

    #[test]
    fn agent_patch_distinguishes_missing_null_and_value_layout_profile() {
        let empty: AgentPatch = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty.layout_profile, None);

        let clear: AgentPatch = serde_json::from_value(json!({ "layout_profile": null })).unwrap();
        assert_eq!(clear.layout_profile, Some(None));

        let set: AgentPatch = serde_json::from_value(json!({
            "layout_profile": {
                "main": { "file": "AGENTS.md", "global": "~/.codex/AGENTS.md" }
            }
        }))
        .unwrap();
        assert_eq!(
            set.layout_profile.as_ref().unwrap().as_ref().unwrap().main,
            Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.codex/AGENTS.md".to_string(),
            })
        );

        let encoded = serde_json::to_value(&clear).unwrap();
        assert!(encoded.get("layout_profile").is_some());
        assert!(encoded["layout_profile"].is_null());

        assert!(empty.validate().is_ok());
        assert!(clear.validate().is_ok());
        assert!(set.validate().is_ok());

        let invalid_name = AgentPatch {
            name: Some(" ".to_string()),
            ..AgentPatch::default()
        };
        assert!(matches!(
            invalid_name.validate(),
            Err(SettingsError::Validation { .. })
        ));
        let invalid_command = AgentPatch {
            acp_command: Some(String::new()),
            ..AgentPatch::default()
        };
        assert!(matches!(
            invalid_command.validate(),
            Err(SettingsError::Validation { .. })
        ));
        let invalid_layout = AgentPatch {
            layout_profile: Some(Some(LayoutProfile {
                skills: Some(LayoutSlot {
                    dir: "../outside".to_string(),
                    global: "~/.skills".to_string(),
                    file: "plangent-<slug>/SKILL.md".to_string(),
                    as_skill: false,
                    as_merged: false,
                }),
                ..LayoutProfile::default()
            })),
            ..AgentPatch::default()
        };
        assert!(matches!(
            invalid_layout.validate(),
            Err(SettingsError::Validation { .. })
        ));
    }

    #[test]
    fn seeded_preset_mapping_covers_builtin_agents() {
        assert_eq!(preset_id_for_seeded_agent("agent-claude"), Some("claude"));
        assert_eq!(preset_id_for_seeded_agent("agent-codex"), Some("codex"));
        assert_eq!(preset_id_for_seeded_agent("agent-other"), None);
        assert_eq!(seeded_agent_id_for_preset("claude"), Some("agent-claude"));
        assert_eq!(seeded_agent_id_for_preset("codex"), Some("agent-codex"));
        assert_eq!(seeded_agent_id_for_preset("claude-api"), None);
    }
}
