//! Instruction library types, validation rules and stored shapes.
//!
//! The validation policy (`scopes`, `singlePerLevel`, `text`) is read from the
//! shared `common/library-types.json` file compiled into this crate, so the
//! client registry and the Rust domain cannot drift apart.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;
use std::sync::OnceLock;

use plangent_projects::models::ProjectKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Kind of a library item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LibraryItemType {
    /// A reusable instruction skill.
    Skill,
    /// An explicitly invoked command.
    Command,
    /// A main instruction file.
    Main,
    /// Plan template text instruction.
    PlanTemplate,
    /// Instruction authoring guide.
    InstructionGuide,
    /// Code fixer instruction text.
    CodeFixerInstruction,
    /// Commit message rules.
    CommitRules,
    /// Merge request rules.
    MrRules,
    /// GitLab merge request discussion reply instruction.
    MrReplyInstruction,
    /// Code review skill.
    ReviewSkill,
    /// Plan review skill.
    PlanReviewSkill,
    /// Plan review instruction text.
    PlanReviewInstruction,
    /// Merge request review instruction text.
    MrReviewInstruction,
    /// Architecture template text.
    ArchitectureTemplate,
    /// Architecture review instruction text.
    ArchitectureReviewInstruction,
    /// Architecture review skill.
    ArchitectureReviewSkill,
    /// QA template text.
    QaTemplate,
    /// QA review instruction text.
    QaReviewInstruction,
    /// QA review skill.
    QaReviewSkill,
    /// Clarification interview instruction text.
    InterviewInstruction,
    /// Queue orchestrator instruction text.
    QueueOrchestratorInstruction,
}

impl LibraryItemType {
    /// Every library item type in shared-registry order.
    pub const ALL: [Self; 21] = [
        Self::Skill,
        Self::Command,
        Self::Main,
        Self::PlanTemplate,
        Self::InstructionGuide,
        Self::CodeFixerInstruction,
        Self::CommitRules,
        Self::MrRules,
        Self::MrReplyInstruction,
        Self::ReviewSkill,
        Self::PlanReviewSkill,
        Self::PlanReviewInstruction,
        Self::MrReviewInstruction,
        Self::ArchitectureTemplate,
        Self::ArchitectureReviewInstruction,
        Self::ArchitectureReviewSkill,
        Self::QaTemplate,
        Self::QaReviewInstruction,
        Self::QaReviewSkill,
        Self::InterviewInstruction,
        Self::QueueOrchestratorInstruction,
    ];

    /// Stable identifier used by the registry, storage and wire contracts.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Command => "command",
            Self::Main => "main",
            Self::PlanTemplate => "plan-template",
            Self::InstructionGuide => "instruction-guide",
            Self::CodeFixerInstruction => "code-fixer-instruction",
            Self::CommitRules => "commit-rules",
            Self::MrRules => "mr-rules",
            Self::MrReplyInstruction => "mr-reply-instruction",
            Self::ReviewSkill => "review-skill",
            Self::PlanReviewSkill => "plan-review-skill",
            Self::PlanReviewInstruction => "plan-review-instruction",
            Self::MrReviewInstruction => "mr-review-instruction",
            Self::ArchitectureTemplate => "architecture-template",
            Self::ArchitectureReviewInstruction => "architecture-review-instruction",
            Self::ArchitectureReviewSkill => "architecture-review-skill",
            Self::QaTemplate => "qa-template",
            Self::QaReviewInstruction => "qa-review-instruction",
            Self::QaReviewSkill => "qa-review-skill",
            Self::InterviewInstruction => "interview-instruction",
            Self::QueueOrchestratorInstruction => "queue-orchestrator-instruction",
        }
    }

    /// Parses a stored or registry identifier.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|item_type| item_type.as_str() == value)
    }
}

impl fmt::Display for LibraryItemType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for LibraryItemType {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown library item type: {value}"))
    }
}

/// Availability level of a library item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryScope {
    /// Available to every project.
    Global,
    /// Available to a project or group through targets.
    Project,
}

impl LibraryScope {
    /// Stable storage value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }

    /// Parses a stored value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "global" => Some(Self::Global),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

impl fmt::Display for LibraryScope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for LibraryScope {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value).ok_or_else(|| format!("unknown library scope: {value}"))
    }
}

/// How an item reaches a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryOrigin {
    /// Targeted directly at the project or group.
    Direct,
    /// Reached through the project's group.
    Group,
    /// Global item available everywhere.
    Global,
}

/// Rule of one item type from `common/library-types.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryTypeRule {
    /// Scopes in which the type may exist.
    pub scopes: Vec<LibraryScope>,
    /// Whether only one item of the type may exist per level.
    #[serde(rename = "singlePerLevel")]
    pub single_per_level: bool,
    /// Whether the type stores a text instruction.
    pub text: bool,
}

static LIBRARY_TYPE_RULES: OnceLock<BTreeMap<LibraryItemType, LibraryTypeRule>> = OnceLock::new();

/// Parsed rules of every library item type.
pub fn library_type_rules() -> &'static BTreeMap<LibraryItemType, LibraryTypeRule> {
    LIBRARY_TYPE_RULES.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../common/library-types.json"))
            .expect("common/library-types.json must be a valid library type rule map")
    })
}

/// Rule of one library item type.
pub fn library_type_rule(item_type: LibraryItemType) -> &'static LibraryTypeRule {
    library_type_rules()
        .get(&item_type)
        .unwrap_or_else(|| panic!("missing rule for library item type {}", item_type.as_str()))
}

/// Whether an item type stores a text instruction.
pub fn is_text_instruction_type(item_type: LibraryItemType) -> bool {
    library_type_rule(item_type).text
}

/// Whether an item type exists only at the global level.
pub fn is_global_only_type(item_type: LibraryItemType) -> bool {
    !library_type_rule(item_type)
        .scopes
        .contains(&LibraryScope::Project)
}

/// Stored metadata of a library item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItemRecord {
    /// Item identifier.
    pub id: String,
    /// Item type.
    #[serde(rename = "type")]
    pub item_type: LibraryItemType,
    /// Identifier used by the item within its type.
    pub slug: String,
    /// Display title.
    pub title: String,
    /// Short description.
    pub description: String,
    /// Availability scope.
    pub scope: LibraryScope,
    /// Legacy single project id kept only for contract compatibility.
    pub project_id: Option<String>,
    /// Projects or groups directly targeted by the item.
    #[serde(default)]
    pub targets: Vec<String>,
    /// Groups whose own folder receives the item but not their projects.
    #[serde(default)]
    pub own_only: Vec<String>,
    /// Projects that excluded this shared item for themselves.
    #[serde(default)]
    pub excluded: Vec<String>,
    /// Group item this project copy was detached from.
    pub detached_from: Option<String>,
    /// Arbitrary frontmatter metadata.
    pub frontmatter: Value,
    /// Agent ids the item is filtered to.
    #[serde(default)]
    pub agent_filter: Vec<String>,
    /// Whether the item is active.
    pub enabled: bool,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
}

/// Eagerly loaded library item with content and agent overrides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItemWithContent {
    /// Item metadata.
    #[serde(flatten)]
    pub item: LibraryItemRecord,
    /// Instruction text stored in SQLite.
    pub content: String,
    /// Agent-specific override texts (`agent_type -> content`), including
    /// explicitly saved empty overrides.
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

impl Deref for LibraryItemWithContent {
    type Target = LibraryItemRecord;

    fn deref(&self) -> &Self::Target {
        &self.item
    }
}

/// Filters of the library item listing query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryItemFilter {
    /// Restrict to one item type.
    #[serde(rename = "type")]
    pub item_type: Option<LibraryItemType>,
    /// Restrict to one scope.
    pub scope: Option<LibraryScope>,
    /// Restrict to items targeted exactly at this project/group; `Some("")`
    /// means global items.
    pub project_id: Option<String>,
    /// Only active items.
    pub enabled_only: bool,
}

/// Library item metadata annotated with the level it reaches a project from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedLibraryItem {
    /// Item metadata.
    #[serde(flatten)]
    pub item: LibraryItemRecord,
    /// How the item reaches the project.
    pub origin: LibraryOrigin,
}

/// Library item with content and overrides annotated with its origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedLibraryItemWithContent {
    /// Item with content and overrides.
    #[serde(flatten)]
    pub item: LibraryItemWithContent,
    /// How the item reaches the project.
    pub origin: LibraryOrigin,
}

/// Effective level of an instruction text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstructionLevel {
    /// The project's own item.
    Direct,
    /// The project's group item.
    Group,
    /// A global item.
    Global,
    /// The built-in text.
    Default,
}

/// Resolved effective instruction text and its provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedInstructionText {
    /// Instruction item type.
    #[serde(rename = "type")]
    pub item_type: LibraryItemType,
    /// Slug of the instruction or its fixed default slug.
    pub slug: String,
    /// Level that supplied the effective text.
    pub level: InstructionLevel,
    /// Identifier of the supplying item, if any.
    pub item_id: Option<String>,
    /// Whether the type exists only at the global level.
    pub global_only: bool,
    /// Effective text (may be an intentionally saved empty string).
    pub content: String,
}

/// Level shown in the instruction editor provenance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstructionTextSourceLevel {
    /// The level currently being edited.
    Own,
    /// The project's group.
    Group,
    /// Global level.
    Global,
    /// Built-in default text.
    Default,
}

/// Provenance of an instruction text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionTextSource {
    /// Provenance level.
    pub level: InstructionTextSourceLevel,
    /// Source item identifier.
    pub item_id: Option<String>,
    /// Owner project/group identifier.
    pub project_id: Option<String>,
    /// Owner display name.
    pub name: Option<String>,
}

/// Inherited instruction text and its provenance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedInstructionText {
    /// Inherited text.
    pub content: String,
    /// Provenance of the inherited text.
    pub source: InstructionTextSource,
}

/// Full state of the instruction editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstructionTextState {
    /// Effective text in force.
    pub content: String,
    /// Provenance of the effective text.
    pub source: InstructionTextSource,
    /// Item stored at the currently edited level, even when disabled.
    pub own: Option<LibraryItemWithContent>,
    /// Built-in default text of the type.
    pub default_content: String,
    /// Closest inherited text when editing a project.
    pub inherited: Option<InheritedInstructionText>,
}

/// Review skill entry shown in pickers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSkillSummary {
    /// Skill identifier.
    pub id: String,
    /// Skill title.
    pub title: String,
    /// Short description.
    pub description: String,
    /// Origin of the skill.
    pub origin: LibraryOrigin,
    /// Whether the skill is the project's default code review skill.
    #[serde(default)]
    pub is_default: bool,
}

/// Resolved review skill with its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedReviewSkill {
    /// Skill identifier.
    pub id: String,
    /// Skill title.
    pub title: String,
    /// Skill text.
    pub content: String,
}

/// Selection of the code review skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeReviewSkillSelection {
    /// No explicit selection: use `project.git_settings.review_skill_id`.
    Default,
    /// Explicitly no skill (no fallback).
    None,
    /// A concrete skill identifier (no fallback when unavailable).
    Skill(String),
}

/// Review skill type of a preparation material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MaterialReviewSkillType {
    /// Plan review skill.
    PlanReviewSkill,
    /// Architecture review skill.
    ArchitectureReviewSkill,
    /// QA review skill.
    QaReviewSkill,
}

impl MaterialReviewSkillType {
    /// Matching library item type.
    pub fn library_item_type(self) -> LibraryItemType {
        match self {
            Self::PlanReviewSkill => LibraryItemType::PlanReviewSkill,
            Self::ArchitectureReviewSkill => LibraryItemType::ArchitectureReviewSkill,
            Self::QaReviewSkill => LibraryItemType::QaReviewSkill,
        }
    }
}

/// Requested availability of a library item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryAvailability {
    /// Availability scope.
    pub scope: LibraryScope,
    /// Direct project or group targets.
    #[serde(default)]
    pub targets: Vec<String>,
    /// Groups whose own folder receives the item but not their projects.
    #[serde(default)]
    pub own_only: Vec<String>,
}

/// Input of [`crate::unchecked::save_library_item_in_tx`].
///
/// Absent fields keep the current value when updating an existing item or the
/// natural empty/default value when creating one. `project_id` selects detach
/// mode: the shared group item is copied into the given project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveLibraryItemInput {
    /// Existing item identifier for update or detach; `None` creates a new item.
    pub id: Option<String>,
    /// Project id for detaching a shared group item into that project.
    pub project_id: Option<String>,
    /// New item type.
    #[serde(rename = "type")]
    pub item_type: Option<LibraryItemType>,
    /// New slug.
    pub slug: Option<String>,
    /// New title.
    pub title: Option<String>,
    /// New description.
    pub description: Option<String>,
    /// New availability scope.
    pub scope: Option<LibraryScope>,
    /// New direct targets.
    pub targets: Option<Vec<String>>,
    /// New group own-folder targets.
    pub own_only: Option<Vec<String>>,
    /// New frontmatter object.
    pub frontmatter: Option<Value>,
    /// New agent filter.
    pub agent_filter: Option<Vec<String>>,
    /// New enabled flag.
    pub enabled: Option<bool>,
    /// New instruction content.
    pub content: Option<String>,
}

/// Result of a transactionally saved library item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItemMutationOutcome {
    /// Saved or newly created item.
    pub item: LibraryItemWithContent,
    /// Item state before the save, when updating or detaching.
    pub previous: Option<LibraryItemWithContent>,
    /// Project id when the save created a detached project copy.
    pub detached_project_id: Option<String>,
}

/// Result of removing or excluding a library item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItemRemovalOutcome {
    /// Item state after exclusion, or the removed item snapshot.
    pub item: LibraryItemWithContent,
    /// Whether the stored item row was deleted.
    pub removed: bool,
    /// Project id when the item was only excluded from that project.
    pub project_id: Option<String>,
}

/// Values written by the library item insert/update repository primitives.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryItemWriteValues {
    /// Item identifier.
    pub id: String,
    /// Item type.
    pub item_type: LibraryItemType,
    /// Item slug.
    pub slug: String,
    /// Item title.
    pub title: String,
    /// Item description.
    pub description: String,
    /// Availability scope.
    pub scope: LibraryScope,
    /// Direct targets.
    pub targets: Vec<String>,
    /// Group own-folder targets.
    pub own_only: Vec<String>,
    /// Source group item for a detached copy.
    pub detached_from: Option<String>,
    /// Frontmatter object.
    pub frontmatter: Value,
    /// Agent filter.
    pub agent_filter: Vec<String>,
    /// Enabled flag.
    pub enabled: bool,
    /// Instruction text.
    pub content: String,
}

/// Project fields needed by instruction validation and resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct InstructionProjectInfo {
    /// Project, group or source id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Kind of row.
    pub kind: ProjectKind,
    /// Parent group id, when any.
    pub group_id: Option<String>,
    /// Stored validated Git settings JSON.
    pub git_settings: Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn library_types_json_matches_every_enum_variant_and_rule() {
        let raw: BTreeMap<String, LibraryTypeRule> =
            serde_json::from_str(include_str!("../../../../common/library-types.json"))
                .expect("library-types.json must parse");
        let json_keys: BTreeSet<&str> = raw.keys().map(String::as_str).collect();
        let variant_keys: BTreeSet<&str> = LibraryItemType::ALL
            .iter()
            .map(|item_type| item_type.as_str())
            .collect();
        assert_eq!(
            json_keys, variant_keys,
            "common/library-types.json keys must exactly match LibraryItemType variants"
        );
        assert_eq!(
            LibraryItemType::ALL.len(),
            variant_keys.len(),
            "LibraryItemType::ALL must not contain duplicates"
        );
        for item_type in LibraryItemType::ALL {
            assert_eq!(
                LibraryItemType::parse(item_type.as_str()),
                Some(item_type),
                "type identifier round-trip failed for {item_type}"
            );
            let serialized = serde_json::to_string(&item_type).expect("serialize item type");
            assert_eq!(serialized, format!("\"{item_type}\""));
            let json_rule = raw
                .get(item_type.as_str())
                .unwrap_or_else(|| panic!("missing JSON key for {item_type}"));
            assert_eq!(
                library_type_rule(item_type),
                json_rule,
                "rule mismatch for {item_type}"
            );
        }
        assert_eq!(library_type_rules().len(), LibraryItemType::ALL.len());
    }
}
