//! Data types, errors and cross-domain traits of the agent instruction layout module.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentInstructionsError {
    #[error("{message}")]
    Validation { message: String },
    #[error("{message}")]
    Conflict { message: String },
    #[error("{message}")]
    Io { message: String },
    #[error("{message}")]
    Git { message: String },
}

pub type AgentInstructionsResult<T> = Result<T, AgentInstructionsError>;

pub(crate) fn validation_error(message: impl Into<String>) -> AgentInstructionsError {
    AgentInstructionsError::Validation {
        message: message.into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstructionKind {
    Skill,
    Command,
    Main,
}

impl InstructionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Command => "command",
            Self::Main => "main",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstructionScope {
    Global,
    Project,
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MainLayout {
    pub file: String,
    pub global: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutProfile {
    #[serde(default)]
    pub skills: Option<LayoutSlot>,
    #[serde(default)]
    pub commands: Option<LayoutSlot>,
    #[serde(default)]
    pub main: Option<MainLayout>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLayoutDescriptor {
    pub agent_id: String,
    pub agent_name: String,
    pub active: bool,
    pub layout_profile: Option<LayoutProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionExportItem {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub kind: InstructionKind,
    pub scope: InstructionScope,
    pub enabled: bool,
    pub agent_filter: Vec<String>,
    pub default_body: String,
    /// Переопределения текста по `agent_id`.
    pub overrides: BTreeMap<String, String>,
    /// Корни проектов и worktree, куда должен попасть элемент (пусто для `Global`).
    pub target_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectExcludeTarget {
    pub repo_path: PathBuf,
    pub hide_from_git: bool,
    pub has_project_main: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludeBlockUpdate {
    pub start_marker: String,
    pub end_marker: String,
    /// `Some(lines)` — заменить управляемый блок; `None` — удалить блок.
    pub lines: Option<Vec<String>>,
}

/// Кросс-доменный трейт обновления `.git/info/exclude` (мост в `plangent-git`).
#[async_trait::async_trait]
pub trait GitExcludeUpdater: Send + Sync {
    /// Не-Git папки пропускаются без ошибки; реальные ошибки I/O/Git пробрасываются.
    async fn update_excludes(
        &self,
        repo_path: &Path,
        update: ExcludeBlockUpdate,
    ) -> AgentInstructionsResult<()>;
}

/// Запись об исходном состоянии файла до мутации для отката транзакции.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBackupEntry {
    pub path: PathBuf,
    /// `None`, если файл не существовал до операции.
    pub previous_bytes_base64: Option<String>,
}

fn validate_project_relative(
    label: &str,
    value: &str,
    allow_trailing_slash: bool,
) -> AgentInstructionsResult<()> {
    if value.is_empty() || value.contains('\0') {
        return Err(validation_error(format!(
            "Invalid layout {label} path: {value}"
        )));
    }
    let normalized = value.replace('\\', "/");
    let trimmed = if allow_trailing_slash {
        normalized.trim_end_matches('/')
    } else {
        normalized.as_str()
    };
    if trimmed.is_empty()
        || Path::new(value).is_absolute()
        || trimmed.starts_with('/')
        || normalized.starts_with('/')
    {
        return Err(validation_error(format!(
            "Invalid layout {label} path: {value}"
        )));
    }
    for segment in trimmed.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.eq_ignore_ascii_case(".git")
            || segment.contains(':')
            || segment.contains('\0')
        {
            return Err(validation_error(format!(
                "Invalid layout {label} path: {value}"
            )));
        }
    }
    Ok(())
}

fn validate_absolute_global(label: &str, value: &str) -> AgentInstructionsResult<()> {
    let path = Path::new(value);
    if !path.is_absolute() {
        return Err(validation_error(format!(
            "Invalid layout {label} path: {value}"
        )));
    }
    for component in path.components() {
        match component {
            Component::ParentDir | Component::CurDir => {
                return Err(validation_error(format!(
                    "Invalid layout {label} path: {value}"
                )));
            }
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name.contains('\0') || name.eq_ignore_ascii_case(".git") {
                    return Err(validation_error(format!(
                        "Invalid layout {label} path: {value}"
                    )));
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
) -> AgentInstructionsResult<()> {
    if value.is_empty() || value.contains('\0') {
        return Err(validation_error(format!(
            "Invalid layout {label} path: {value}"
        )));
    }
    let normalized = value.replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("~/") {
        validate_project_relative(label, rest, allow_trailing_slash)
    } else if normalized == "~" {
        Err(validation_error(format!(
            "Invalid layout {label} path: {value}"
        )))
    } else {
        validate_absolute_global(label, value)
    }
}

impl LayoutProfile {
    pub fn validate(&self) -> AgentInstructionsResult<()> {
        for (slot_name, slot) in [
            ("skills", self.skills.as_ref()),
            ("commands", self.commands.as_ref()),
        ] {
            let Some(slot) = slot else { continue };
            validate_project_relative(&format!("{slot_name}.dir"), &slot.dir, true)?;
            validate_global_path(&format!("{slot_name}.global"), &slot.global, true)?;
            if slot.file.is_empty() || slot.file.contains('\0') {
                return Err(validation_error(format!(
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

impl AgentLayoutDescriptor {
    pub fn validate(&self) -> AgentInstructionsResult<()> {
        if let Some(profile) = &self.layout_profile {
            profile.validate()?;
        }
        Ok(())
    }
}

impl InstructionExportItem {
    pub fn validate(&self) -> AgentInstructionsResult<()> {
        if self.slug.is_empty()
            || !self
                .slug
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        {
            return Err(validation_error(format!(
                "Invalid library slug: {}",
                self.slug
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn layout_profile_uses_camel_case_slot_flags_and_defaults() {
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
        assert!(missing.skills.is_none());
        assert!(missing.commands.is_none());
        assert!(missing.main.is_none());
    }

    #[test]
    fn layout_profile_validation_rejects_unsafe_paths() {
        let valid = LayoutProfile {
            skills: Some(LayoutSlot {
                dir: ".agents/skills".to_string(),
                global: "~/.agents/skills".to_string(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            commands: None,
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.codex/AGENTS.md".to_string(),
            }),
        };
        assert!(valid.validate().is_ok());

        let absolute_global = tempfile::tempdir().unwrap();
        let valid_absolute = LayoutProfile {
            skills: Some(LayoutSlot {
                dir: ".agents/skills".to_string(),
                global: absolute_global
                    .path()
                    .join("skills")
                    .to_string_lossy()
                    .into_owned(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            commands: None,
            main: None,
        };
        assert!(valid_absolute.validate().is_ok());

        for bad_dir in [
            "",
            "/tmp/skills",
            "../skills",
            ".git/skills",
            "a/../b",
            "a\0b",
        ] {
            let mut profile = valid.clone();
            profile.skills.as_mut().unwrap().dir = bad_dir.to_string();
            assert!(
                matches!(
                    profile.validate(),
                    Err(AgentInstructionsError::Validation { .. })
                ),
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
            let mut profile = valid.clone();
            profile.skills.as_mut().unwrap().file = bad_file.to_string();
            assert!(
                matches!(
                    profile.validate(),
                    Err(AgentInstructionsError::Validation { .. })
                ),
                "file must be rejected: {bad_file:?}"
            );
        }
        for bad_global in ["", "relative/path", "~/../outside", "~/.git/config", "~"] {
            let mut profile = valid.clone();
            profile.skills.as_mut().unwrap().global = bad_global.to_string();
            assert!(
                matches!(
                    profile.validate(),
                    Err(AgentInstructionsError::Validation { .. })
                ),
                "global must be rejected: {bad_global:?}"
            );
        }
        let mut bad_main = valid;
        bad_main.main.as_mut().unwrap().file = "../AGENTS.md".to_string();
        assert!(matches!(
            bad_main.validate(),
            Err(AgentInstructionsError::Validation { .. })
        ));
    }

    #[test]
    fn instruction_item_validates_slug_and_rejects_unknown_kinds() {
        let item = InstructionExportItem {
            slug: "good_slug-1".to_string(),
            name: "Name".to_string(),
            description: String::new(),
            kind: InstructionKind::Skill,
            scope: InstructionScope::Project,
            enabled: true,
            agent_filter: Vec::new(),
            default_body: String::new(),
            overrides: BTreeMap::new(),
            target_roots: Vec::new(),
        };
        assert!(item.validate().is_ok());

        for slug in ["", "bad slug", "../escape", "кириллица"] {
            let mut bad = item.clone();
            bad.slug = slug.to_string();
            assert!(
                matches!(
                    bad.validate(),
                    Err(AgentInstructionsError::Validation { .. })
                ),
                "slug must be rejected: {slug:?}"
            );
        }

        assert!(serde_json::from_value::<InstructionKind>(json!("unknown")).is_err());
        assert!(serde_json::from_value::<InstructionExportItem>(json!({
            "slug": "x",
            "name": "X",
            "description": "",
            "kind": 42,
            "scope": "project",
            "enabled": true,
            "agent_filter": [],
            "default_body": "",
            "overrides": {},
            "target_roots": []
        }))
        .is_err());
        assert_eq!(
            serde_json::to_value(InstructionKind::Command).unwrap(),
            json!("command")
        );
        assert_eq!(
            serde_json::to_value(InstructionScope::Global).unwrap(),
            json!("global")
        );
    }
}
