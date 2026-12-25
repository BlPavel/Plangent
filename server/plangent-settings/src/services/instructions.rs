//! Instruction library rules: validation, resolution and transactional
//! persistence over SQLite.
//!
//! Type rules come from the shared `common/library-types.json`, built-in
//! instruction defaults come from `plangent-builtins`, and project hierarchy
//! (`direct → group → global`) is resolved over the project records. None of
//! the code here performs file I/O.

use std::collections::{BTreeMap, BTreeSet};

use plangent_builtins::default_instruction_text_by_type;
use plangent_platform::db::sqlite::SqliteTransaction;
use plangent_projects::models::{Project, ProjectKind};
use plangent_projects::Projects;
use serde_json::json;
use uuid::Uuid;

use crate::models::{
    is_global_only_type, is_text_instruction_type, library_type_rule, CodeReviewSkillSelection,
    InheritedInstructionText, InstructionLevel, InstructionProjectInfo, InstructionTextSource,
    InstructionTextSourceLevel, InstructionTextState, LibraryAvailability, LibraryItemFilter,
    LibraryItemMutationOutcome, LibraryItemRecord, LibraryItemRemovalOutcome, LibraryItemType,
    LibraryItemWithContent, LibraryItemWriteValues, LibraryOrigin, LibraryScope,
    MaterialReviewSkillType, ResolvedInstructionText, ResolvedLibraryItem,
    ResolvedLibraryItemWithContent, ResolvedReviewSkill, ReviewSkillSummary, SaveLibraryItemInput,
    SettingsError, SettingsResult,
};
use crate::repositories::InstructionsRepository;
use crate::services::git_settings::stored_git_settings;

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

fn not_found(message: impl Into<String>) -> SettingsError {
    SettingsError::NotFound {
        message: message.into(),
    }
}

fn conflict(message: impl Into<String>) -> SettingsError {
    SettingsError::Conflict {
        message: message.into(),
    }
}

fn internal(message: impl Into<String>) -> SettingsError {
    SettingsError::Internal {
        message: message.into(),
    }
}

fn project_info(project: Project) -> InstructionProjectInfo {
    InstructionProjectInfo {
        id: project.id,
        name: project.name,
        kind: project.kind,
        group_id: project.group_id,
        git_settings: project.git_settings,
    }
}

fn lookup_project(projects: &Projects, id: &str) -> SettingsResult<Option<InstructionProjectInfo>> {
    Ok(projects.get_project(id)?.map(project_info))
}

fn lookup_project_required(
    projects: &Projects,
    id: &str,
) -> SettingsResult<InstructionProjectInfo> {
    lookup_project(projects, id)?.ok_or_else(|| not_found("Project not found"))
}

fn review_skill_id(project: &InstructionProjectInfo) -> Option<String> {
    stored_git_settings(&project.git_settings)
        .review_skill_id
        .filter(|id| !id.is_empty())
}

fn text_instruction_slug(item_type: LibraryItemType) -> String {
    item_type.as_str().replace('-', "_")
}

fn validate_availability_with(
    lookup: impl Fn(&str) -> SettingsResult<Option<InstructionProjectInfo>>,
    input: LibraryAvailability,
) -> SettingsResult<LibraryAvailability> {
    for target in &input.targets {
        let Some(info) = lookup(target)? else {
            return Err(validation("Invalid targets"));
        };
        if info.kind == ProjectKind::Source {
            return Err(validation("Invalid targets"));
        }
    }
    for own in &input.own_only {
        if !input.targets.iter().any(|target| target == own) {
            return Err(validation("Invalid own_only"));
        }
        let Some(info) = lookup(own)? else {
            return Err(validation("Invalid own_only"));
        };
        if info.kind != ProjectKind::Group {
            return Err(validation("Invalid own_only"));
        }
    }
    if input.scope == LibraryScope::Project && input.targets.is_empty() {
        return Err(validation("Project scope requires targets"));
    }
    if input.scope == LibraryScope::Global
        && (!input.targets.is_empty() || !input.own_only.is_empty())
    {
        return Err(validation("Global scope has no targets"));
    }
    let mut seen_targets = BTreeSet::new();
    let targets = input
        .targets
        .into_iter()
        .filter(|target| seen_targets.insert(target.clone()))
        .collect();
    let mut seen_own = BTreeSet::new();
    let own_only = input
        .own_only
        .into_iter()
        .filter(|own| seen_own.insert(own.clone()))
        .collect();
    Ok(LibraryAvailability {
        scope: input.scope,
        targets,
        own_only,
    })
}

/// Validates and normalizes requested item availability.
pub fn validate_library_availability(
    projects: &Projects,
    input: LibraryAvailability,
) -> SettingsResult<LibraryAvailability> {
    validate_availability_with(|id| lookup_project(projects, id), input)
}

/// Lists item metadata matching `filter`.
pub fn list_library_items(
    repo: &dyn InstructionsRepository,
    filter: &LibraryItemFilter,
) -> SettingsResult<Vec<LibraryItemRecord>> {
    repo.list_library_items(filter)
}

/// Reads one item with content and overrides.
pub fn get_library_item(
    repo: &dyn InstructionsRepository,
    id: &str,
) -> SettingsResult<Option<LibraryItemWithContent>> {
    repo.get_library_item(id)
}

fn library_origin(
    item: &LibraryItemRecord,
    project: &InstructionProjectInfo,
) -> Option<LibraryOrigin> {
    if item.scope == LibraryScope::Global {
        return Some(LibraryOrigin::Global);
    }
    if item.excluded.iter().any(|id| id == &project.id) {
        return None;
    }
    if item.targets.iter().any(|id| id == &project.id) {
        return Some(LibraryOrigin::Direct);
    }
    if let Some(group_id) = project.group_id.as_deref() {
        if item.targets.iter().any(|id| id == group_id)
            && !item.own_only.iter().any(|id| id == group_id)
        {
            return Some(LibraryOrigin::Group);
        }
    }
    None
}

/// Items applicable to a project or group, annotated with their origin.
pub fn library_items_for(
    repo: &dyn InstructionsRepository,
    projects: &Projects,
    project_id: &str,
    item_type: Option<LibraryItemType>,
) -> SettingsResult<Vec<ResolvedLibraryItem>> {
    let project = lookup_project_required(projects, project_id)?;
    let items = repo.list_library_items(&LibraryItemFilter {
        item_type,
        ..LibraryItemFilter::default()
    })?;
    Ok(items
        .into_iter()
        .filter_map(|item| {
            library_origin(&item, &project).map(|origin| ResolvedLibraryItem { item, origin })
        })
        .collect())
}

/// Transactional variant of [`library_items_for`] returning item content too.
pub(crate) fn library_items_for_in_tx(
    repo: &dyn InstructionsRepository,
    tx: &SqliteTransaction<'_>,
    project_id: &str,
    item_type: Option<LibraryItemType>,
) -> SettingsResult<Vec<ResolvedLibraryItemWithContent>> {
    let project = repo
        .project_info_in_tx(tx, project_id)?
        .ok_or_else(|| not_found("Project not found"))?;
    let items = repo.list_library_items_with_content_in_tx(
        tx,
        &LibraryItemFilter {
            item_type,
            ..LibraryItemFilter::default()
        },
    )?;
    Ok(items
        .into_iter()
        .filter_map(|item| {
            library_origin(&item.item, &project)
                .map(|origin| ResolvedLibraryItemWithContent { item, origin })
        })
        .collect())
}

fn items_for_project(
    all: Vec<LibraryItemWithContent>,
    project: Option<&InstructionProjectInfo>,
) -> Vec<(LibraryItemWithContent, LibraryOrigin)> {
    match project {
        Some(project) => all
            .into_iter()
            .filter_map(|item| library_origin(&item.item, project).map(|origin| (item, origin)))
            .collect(),
        None => all
            .into_iter()
            .filter(|item| item.scope == LibraryScope::Global)
            .map(|item| (item, LibraryOrigin::Global))
            .collect(),
    }
}

fn closest_item(
    items: &[(LibraryItemWithContent, LibraryOrigin)],
) -> Option<&(LibraryItemWithContent, LibraryOrigin)> {
    for origin in [
        LibraryOrigin::Direct,
        LibraryOrigin::Group,
        LibraryOrigin::Global,
    ] {
        if let Some(item) = items
            .iter()
            .find(|(item, item_origin)| item.enabled && *item_origin == origin)
        {
            return Some(item);
        }
    }
    None
}

fn resolve_instruction_text_from(
    item_type: LibraryItemType,
    project: Option<&InstructionProjectInfo>,
    all_items: Vec<LibraryItemWithContent>,
) -> ResolvedInstructionText {
    let effective_project = if is_global_only_type(item_type) {
        None
    } else {
        project
    };
    let items = items_for_project(all_items, effective_project);
    let selected = closest_item(&items);
    let default_text = default_instruction_text_by_type(item_type.as_str()).unwrap_or("");
    let global_only = is_global_only_type(item_type);
    let slug = selected
        .map(|(item, _)| item.slug.clone())
        .unwrap_or_else(|| text_instruction_slug(item_type));
    let level = selected
        .map(|(_, origin)| match origin {
            LibraryOrigin::Direct => InstructionLevel::Direct,
            LibraryOrigin::Group => InstructionLevel::Group,
            LibraryOrigin::Global => InstructionLevel::Global,
        })
        .unwrap_or(InstructionLevel::Default);
    let item_id = selected.map(|(item, _)| item.id.clone());
    let content = selected
        .map(|(item, _)| item.content.clone())
        .unwrap_or_else(|| default_text.to_string());
    ResolvedInstructionText {
        item_type,
        slug,
        level,
        item_id,
        global_only,
        content,
    }
}

/// Resolves the effective instruction text with the built-in fallback.
pub fn resolve_instruction_text(
    repo: &dyn InstructionsRepository,
    projects: &Projects,
    item_type: LibraryItemType,
    project_id: Option<&str>,
) -> SettingsResult<ResolvedInstructionText> {
    let project = if is_global_only_type(item_type) {
        None
    } else {
        match project_id.filter(|id| !id.is_empty()) {
            Some(id) => Some(lookup_project_required(projects, id)?),
            None => None,
        }
    };
    let items = repo.list_library_items_with_content(&LibraryItemFilter {
        item_type: Some(item_type),
        ..LibraryItemFilter::default()
    })?;
    Ok(resolve_instruction_text_from(
        item_type,
        project.as_ref(),
        items,
    ))
}

fn make_instruction_source(
    item: Option<&(LibraryItemWithContent, LibraryOrigin)>,
    own_id: Option<&str>,
    project: Option<&InstructionProjectInfo>,
    projects: &Projects,
) -> SettingsResult<InstructionTextSource> {
    let Some((item, origin)) = item else {
        return Ok(InstructionTextSource {
            level: InstructionTextSourceLevel::Default,
            item_id: None,
            project_id: None,
            name: None,
        });
    };
    let level = if Some(item.id.as_str()) == own_id {
        InstructionTextSourceLevel::Own
    } else if *origin == LibraryOrigin::Group {
        InstructionTextSourceLevel::Group
    } else {
        InstructionTextSourceLevel::Global
    };
    let owner = match level {
        InstructionTextSourceLevel::Own => project.cloned(),
        InstructionTextSourceLevel::Group => match project.and_then(|p| p.group_id.as_deref()) {
            Some(group_id) => lookup_project(projects, group_id)?,
            None => None,
        },
        InstructionTextSourceLevel::Global | InstructionTextSourceLevel::Default => None,
    };
    Ok(InstructionTextSource {
        level,
        item_id: Some(item.id.clone()),
        project_id: owner.as_ref().map(|owner| owner.id.clone()),
        name: owner.map(|owner| owner.name),
    })
}

/// Full state of the instruction editor for a type, scope and project.
pub fn instruction_text_state(
    repo: &dyn InstructionsRepository,
    projects: &Projects,
    item_type: LibraryItemType,
    scope: LibraryScope,
    project_id: Option<&str>,
) -> SettingsResult<InstructionTextState> {
    if !is_text_instruction_type(item_type) {
        return Err(validation("Invalid instruction type"));
    }
    if is_global_only_type(item_type) && scope != LibraryScope::Global {
        return Err(validation("This instruction is global only"));
    }
    let project = if scope == LibraryScope::Project {
        let Some(id) = project_id.filter(|id| !id.is_empty()) else {
            return Err(validation("A project or group is required"));
        };
        let Some(info) = lookup_project(projects, id)? else {
            return Err(validation("A project or group is required"));
        };
        if info.kind == ProjectKind::Source {
            return Err(validation("A project or group is required"));
        }
        Some(info)
    } else {
        None
    };
    let all_items = repo.list_library_items_with_content(&LibraryItemFilter {
        item_type: Some(item_type),
        ..LibraryItemFilter::default()
    })?;
    let items = items_for_project(all_items, project.as_ref());
    let own_origin = if project.is_some() {
        LibraryOrigin::Direct
    } else {
        LibraryOrigin::Global
    };
    let own = items
        .iter()
        .find(|(_, origin)| *origin == own_origin)
        .map(|(item, _)| item);
    let parent = if project.is_some() {
        let inherited = items
            .iter()
            .filter(|(_, origin)| *origin != LibraryOrigin::Direct)
            .cloned()
            .collect::<Vec<_>>();
        closest_item(&inherited).cloned()
    } else {
        None
    };
    let active = closest_item(&items);
    let default_content = default_instruction_text_by_type(item_type.as_str())
        .unwrap_or("")
        .to_string();
    let source = make_instruction_source(
        active,
        own.map(|item| item.id.as_str()),
        project.as_ref(),
        projects,
    )?;
    let content = active
        .map(|(item, _)| item.content.clone())
        .unwrap_or_else(|| default_content.clone());
    let own = own.cloned();
    let inherited = match parent {
        Some(parent) => Some(InheritedInstructionText {
            content: parent.0.content.clone(),
            source: make_instruction_source(
                Some(&parent),
                own.as_ref().map(|item| item.id.as_str()),
                project.as_ref(),
                projects,
            )?,
        }),
        None => None,
    };
    Ok(InstructionTextState {
        content,
        source,
        own,
        default_content,
        inherited,
    })
}

/// Lists active review skills available to a project in
/// `direct → group → global` order.
pub fn list_review_skills(
    repo: &dyn InstructionsRepository,
    projects: &Projects,
    item_type: LibraryItemType,
    project_id: &str,
) -> SettingsResult<Vec<ReviewSkillSummary>> {
    let Some(project) = lookup_project(projects, project_id)? else {
        return Ok(Vec::new());
    };
    let items = repo.list_library_items_with_content(&LibraryItemFilter {
        item_type: Some(item_type),
        ..LibraryItemFilter::default()
    })?;
    let default_id = if item_type == LibraryItemType::ReviewSkill {
        review_skill_id(&project)
    } else {
        None
    };
    let mut resolved: Vec<(LibraryItemWithContent, LibraryOrigin)> = items
        .into_iter()
        .filter(|item| item.enabled)
        .filter_map(|item| library_origin(&item.item, &project).map(|origin| (item, origin)))
        .collect();
    let order = |origin: LibraryOrigin| match origin {
        LibraryOrigin::Direct => 0,
        LibraryOrigin::Group => 1,
        LibraryOrigin::Global => 2,
    };
    resolved.sort_by_key(|(_, origin)| order(*origin));
    Ok(resolved
        .into_iter()
        .map(|(item, origin)| ReviewSkillSummary {
            is_default: default_id.as_deref() == Some(item.id.as_str()),
            id: item.id.clone(),
            title: item.title.clone(),
            description: item.description.clone(),
            origin,
        })
        .collect())
}

/// Resolves the code review skill without falling back to another skill.
pub fn resolve_code_review_skill(
    repo: &dyn InstructionsRepository,
    projects: &Projects,
    project_id: &str,
    selection: CodeReviewSkillSelection,
) -> SettingsResult<Option<ResolvedReviewSkill>> {
    let Some(project) = lookup_project(projects, project_id)? else {
        return Ok(None);
    };
    let selected = match selection {
        CodeReviewSkillSelection::Default => review_skill_id(&project),
        CodeReviewSkillSelection::None => None,
        CodeReviewSkillSelection::Skill(id) => {
            if id.is_empty() {
                None
            } else {
                Some(id)
            }
        }
    };
    let Some(selected) = selected else {
        return Ok(None);
    };
    let items = repo.list_library_items_with_content(&LibraryItemFilter {
        item_type: Some(LibraryItemType::ReviewSkill),
        ..LibraryItemFilter::default()
    })?;
    let found = items.into_iter().find(|item| {
        item.enabled && item.id == selected && library_origin(&item.item, &project).is_some()
    });
    Ok(found.map(|item| ResolvedReviewSkill {
        id: item.id.clone(),
        title: item.title.clone(),
        content: item.content.clone(),
    }))
}

/// Resolves a material review skill, falling back to the nearest available
/// skill when the chosen id is unavailable.
pub fn resolve_material_review_skill(
    repo: &dyn InstructionsRepository,
    projects: &Projects,
    item_type: MaterialReviewSkillType,
    project_id: &str,
    skill_id: Option<&str>,
) -> SettingsResult<Option<ResolvedReviewSkill>> {
    let Some(project) = lookup_project(projects, project_id)? else {
        return Ok(None);
    };
    let library_type = item_type.library_item_type();
    let all = repo.list_library_items_with_content(&LibraryItemFilter {
        item_type: Some(library_type),
        ..LibraryItemFilter::default()
    })?;
    let items = items_for_project(all, Some(&project));
    if let Some(skill_id) = skill_id.filter(|id| !id.is_empty()) {
        if let Some((item, _)) = items
            .iter()
            .find(|(item, _)| item.enabled && item.id == skill_id)
        {
            return Ok(Some(ResolvedReviewSkill {
                id: item.id.clone(),
                title: item.title.clone(),
                content: item.content.clone(),
            }));
        }
    }
    let found = closest_item(&items);
    Ok(found.map(|(item, _)| ResolvedReviewSkill {
        id: item.id.clone(),
        title: item.title.clone(),
        content: item.content.clone(),
    }))
}

fn prepare_save(
    repo: &dyn InstructionsRepository,
    tx: &SqliteTransaction<'_>,
    input: &SaveLibraryItemInput,
) -> SettingsResult<PreparedSave> {
    let before = match input.id.as_deref() {
        Some(id) => Some(
            repo.get_library_item_in_tx(tx, id)?
                .ok_or_else(|| not_found("Not found"))?,
        ),
        None => None,
    };

    let detach_project_id = match (before.as_ref(), input.project_id.as_deref()) {
        (Some(_), Some(project_id)) => Some(project_id.to_string()),
        _ => None,
    };
    let detach_info = if let Some(project_id) = detach_project_id.as_deref() {
        if project_id.is_empty() {
            return Err(validation("projectId required"));
        }
        let info = repo
            .project_info_in_tx(tx, project_id)?
            .ok_or_else(|| not_found("Project not found"))?;
        let before = before.as_ref().expect("detach requires an existing item");
        let shared = library_origin(&before.item, &info).is_some()
            && info.group_id.is_some()
            && before
                .targets
                .iter()
                .any(|target| Some(target) == info.group_id.as_ref());
        if !shared {
            return Err(validation("Элемент не получен через группу"));
        }
        Some(info)
    } else {
        None
    };

    let before_ref = before.as_ref();
    let item_type = input
        .item_type
        .or_else(|| before_ref.map(|item| item.item_type))
        .ok_or_else(|| validation("Invalid library type"))?;
    let scope = input
        .scope
        .or_else(|| {
            if detach_project_id.is_some() {
                Some(LibraryScope::Project)
            } else {
                None
            }
        })
        .or_else(|| before_ref.map(|item| item.scope))
        .ok_or_else(|| validation("Invalid scope"))?;
    let default_targets = if let Some(project_id) = detach_project_id.as_ref() {
        vec![project_id.clone()]
    } else if let Some(before) = before_ref {
        before.targets.clone()
    } else if scope == LibraryScope::Project {
        input
            .project_id
            .clone()
            .filter(|id| !id.is_empty())
            .map(|id| vec![id])
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let targets = input.targets.clone().unwrap_or(default_targets);
    let own_only = input
        .own_only
        .clone()
        .or_else(|| {
            if detach_project_id.is_some() {
                Some(Vec::new())
            } else {
                before_ref.map(|item| item.own_only.clone())
            }
        })
        .unwrap_or_default();
    let slug = input
        .slug
        .clone()
        .or_else(|| before_ref.map(|item| item.slug.clone()))
        .unwrap_or_default();
    let title = input
        .title
        .clone()
        .or_else(|| before_ref.map(|item| item.title.clone()))
        .unwrap_or_default();
    let description = input
        .description
        .clone()
        .or_else(|| before_ref.map(|item| item.description.clone()))
        .unwrap_or_default();
    let frontmatter = input
        .frontmatter
        .clone()
        .or_else(|| before_ref.map(|item| item.frontmatter.clone()))
        .unwrap_or_else(|| json!({}));
    let agent_filter = input
        .agent_filter
        .clone()
        .or_else(|| before_ref.map(|item| item.agent_filter.clone()))
        .unwrap_or_default();
    let enabled = input
        .enabled
        .or_else(|| before_ref.map(|item| item.enabled))
        .unwrap_or(true);
    let content = input
        .content
        .clone()
        .or_else(|| before_ref.map(|item| item.content.clone()))
        .unwrap_or_default();

    let mut project_cache: BTreeMap<String, Option<InstructionProjectInfo>> = BTreeMap::new();
    if let Some(info) = detach_info.as_ref() {
        project_cache.insert(info.id.clone(), Some(info.clone()));
    }
    for project_id in targets.iter().chain(own_only.iter()) {
        if !project_cache.contains_key(project_id) {
            let info = repo.project_info_in_tx(tx, project_id)?;
            project_cache.insert(project_id.clone(), info);
        }
    }
    let access = validate_availability_with(
        |id| Ok(project_cache.get(id).cloned().flatten()),
        LibraryAvailability {
            scope,
            targets,
            own_only,
        },
    )?;

    let rule = library_type_rule(item_type);
    if !rule.scopes.contains(&access.scope) {
        return Err(validation("This instruction is global only"));
    }
    if slug.is_empty()
        || !slug
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(validation("Invalid slug"));
    }
    if title.trim().is_empty() {
        return Err(validation("title required"));
    }
    if !frontmatter.is_object() {
        return Err(validation("Invalid frontmatter"));
    }
    if let Some(project_id) = detach_project_id.as_deref() {
        if access.scope != LibraryScope::Project
            || access.targets.len() != 1
            || access.targets[0] != project_id
            || !access.own_only.is_empty()
        {
            return Err(validation(
                "A shared group item must be detached into this project",
            ));
        }
    }

    let before_id = before.as_ref().map(|item| item.id.as_str());
    let detached =
        detach_project_id.is_some() || before_ref.is_some_and(|item| item.detached_from.is_some());
    let identity_changed =
        before_ref.is_none_or(|item| item.slug != slug || item.item_type != item_type);
    let needs_single_per_level = rule.single_per_level;
    let needs_unique_slug =
        !detached && item_type != LibraryItemType::Main && !rule.text && identity_changed;
    if needs_single_per_level || needs_unique_slug {
        let items = repo.list_library_items_in_tx(
            tx,
            &LibraryItemFilter {
                item_type: Some(item_type),
                ..LibraryItemFilter::default()
            },
        )?;
        let clashes = items
            .iter()
            .filter(|item| Some(item.id.as_str()) != before_id)
            .collect::<Vec<_>>();
        if needs_single_per_level {
            let clashes_level = clashes.iter().any(|item| {
                item.scope == access.scope
                    && (access.scope == LibraryScope::Global
                        || item
                            .targets
                            .iter()
                            .any(|target| access.targets.contains(target)))
            });
            if clashes_level {
                return Err(conflict(
                    "A main file or instruction text already exists at this level",
                ));
            }
        }
        if needs_unique_slug {
            let duplicate_slug = clashes
                .iter()
                .any(|item| item.slug == slug && item.detached_from.is_none());
            if duplicate_slug {
                return Err(conflict("A library item with this slug already exists"));
            }
        }
    }

    let id = match (&before, detach_project_id.is_some()) {
        (Some(before), false) => before.id.clone(),
        _ => Uuid::new_v4().to_string(),
    };
    let detached_from = if detach_project_id.is_some() {
        before_ref.map(|item| item.id.clone())
    } else {
        before_ref.and_then(|item| item.detached_from.clone())
    };
    Ok(PreparedSave {
        before,
        detach_project_id,
        values: LibraryItemWriteValues {
            id,
            item_type,
            slug,
            title,
            description,
            scope: access.scope,
            targets: access.targets,
            own_only: access.own_only,
            detached_from,
            frontmatter,
            agent_filter,
            enabled,
            content,
        },
    })
}

struct PreparedSave {
    before: Option<LibraryItemWithContent>,
    detach_project_id: Option<String>,
    values: LibraryItemWriteValues,
}

/// Saves (creates, updates or detaches) a library item inside the active
/// transaction.
pub(crate) fn save_library_item_in_tx(
    repo: &dyn InstructionsRepository,
    tx: &mut SqliteTransaction<'_>,
    input: SaveLibraryItemInput,
) -> SettingsResult<LibraryItemMutationOutcome> {
    let prepared = {
        let tx_ref: &SqliteTransaction<'_> = tx;
        prepare_save(repo, tx_ref, &input)?
    };
    let PreparedSave {
        before,
        detach_project_id,
        values,
    } = prepared;
    if let Some(before_item) = before {
        if let Some(project_id) = detach_project_id.as_deref() {
            let created = repo.insert_library_item_in_tx(tx, &values)?;
            repo.copy_library_overrides_in_tx(tx, &before_item.id, &created.id)?;
            repo.set_library_excluded_in_tx(tx, &before_item.id, project_id, true)?;
            let item = repo
                .get_library_item_in_tx(tx, &created.id)?
                .ok_or_else(|| internal("Created library item disappeared"))?;
            return Ok(LibraryItemMutationOutcome {
                item,
                previous: Some(before_item),
                detached_project_id: Some(project_id.to_string()),
            });
        }
        let item = repo.update_library_item_in_tx(tx, &values)?;
        return Ok(LibraryItemMutationOutcome {
            item,
            previous: Some(before_item),
            detached_project_id: None,
        });
    }
    let item = repo.insert_library_item_in_tx(tx, &values)?;
    Ok(LibraryItemMutationOutcome {
        item,
        previous: None,
        detached_project_id: None,
    })
}

/// Removes an item, or excludes it from one project when `project_id` is set.
pub(crate) fn remove_or_exclude_library_item_in_tx(
    repo: &dyn InstructionsRepository,
    tx: &mut SqliteTransaction<'_>,
    id: &str,
    project_id: Option<&str>,
) -> SettingsResult<LibraryItemRemovalOutcome> {
    let before = {
        let tx_ref: &SqliteTransaction<'_> = tx;
        repo.get_library_item_in_tx(tx_ref, id)?
            .ok_or_else(|| not_found("Not found"))?
    };
    if let Some(project_id) = project_id {
        if project_id.is_empty() {
            return Err(validation("projectId required"));
        }
        let shared = {
            let tx_ref: &SqliteTransaction<'_> = tx;
            let info = repo
                .project_info_in_tx(tx_ref, project_id)?
                .ok_or_else(|| not_found("Project not found"))?;
            library_origin(&before.item, &info).is_some()
                && info.group_id.is_some()
                && before
                    .targets
                    .iter()
                    .any(|target| Some(target) == info.group_id.as_ref())
        };
        if !shared {
            return Err(validation("Элемент не получен через группу"));
        }
        repo.set_library_excluded_in_tx(tx, id, project_id, true)?;
        let item = repo
            .get_library_item_in_tx(tx, id)?
            .ok_or_else(|| internal("Excluded library item disappeared"))?;
        return Ok(LibraryItemRemovalOutcome {
            item,
            removed: false,
            project_id: Some(project_id.to_string()),
        });
    }
    repo.delete_library_item_in_tx(tx, id)?;
    Ok(LibraryItemRemovalOutcome {
        item: before,
        removed: true,
        project_id: None,
    })
}

fn valid_agent_type(agent_type: &str) -> bool {
    !agent_type.is_empty()
        && agent_type
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Stores or removes one agent override inside the active transaction.
pub(crate) fn set_library_override(
    repo: &dyn InstructionsRepository,
    tx: &mut SqliteTransaction<'_>,
    item_id: &str,
    agent_type: &str,
    content: Option<&str>,
) -> SettingsResult<LibraryItemWithContent> {
    {
        let tx_ref: &SqliteTransaction<'_> = tx;
        if repo.get_library_item_in_tx(tx_ref, item_id)?.is_none() {
            return Err(not_found("Not found"));
        }
    }
    if !valid_agent_type(agent_type) {
        return Err(validation("Invalid agent type"));
    }
    repo.set_library_override_in_tx(tx, item_id, agent_type, content)
}

/// Reads one item with content and overrides from the active transaction.
pub(crate) fn get_library_item_in_tx(
    repo: &dyn InstructionsRepository,
    tx: &SqliteTransaction<'_>,
    id: &str,
) -> SettingsResult<Option<LibraryItemWithContent>> {
    repo.get_library_item_in_tx(tx, id)
}

/// Lists items with content and overrides from the active transaction.
pub(crate) fn list_library_items_with_content_in_tx(
    repo: &dyn InstructionsRepository,
    tx: &SqliteTransaction<'_>,
    filter: &LibraryItemFilter,
) -> SettingsResult<Vec<LibraryItemWithContent>> {
    repo.list_library_items_with_content_in_tx(tx, filter)
}

/// Resolves the effective instruction text inside the active transaction.
pub(crate) fn resolve_instruction_text_in_tx(
    repo: &dyn InstructionsRepository,
    tx: &SqliteTransaction<'_>,
    item_type: LibraryItemType,
    project_id: Option<&str>,
) -> SettingsResult<ResolvedInstructionText> {
    let project = if is_global_only_type(item_type) {
        None
    } else {
        match project_id.filter(|id| !id.is_empty()) {
            Some(id) => Some(
                repo.project_info_in_tx(tx, id)?
                    .ok_or_else(|| not_found("Project not found"))?,
            ),
            None => None,
        }
    };
    let items = repo.list_library_items_with_content_in_tx(
        tx,
        &LibraryItemFilter {
            item_type: Some(item_type),
            ..LibraryItemFilter::default()
        },
    )?;
    Ok(resolve_instruction_text_from(
        item_type,
        project.as_ref(),
        items,
    ))
}

/// Resolves the instruction text for an explicit scope inside the active
/// transaction (proposal snapshot comparison).
pub(crate) fn instruction_text_for_in_tx(
    repo: &dyn InstructionsRepository,
    tx: &SqliteTransaction<'_>,
    item_type: LibraryItemType,
    project_id: Option<&str>,
    scope: LibraryScope,
) -> SettingsResult<ResolvedInstructionText> {
    let effective_project_id = if scope == LibraryScope::Global || is_global_only_type(item_type) {
        None
    } else {
        project_id.filter(|id| !id.is_empty())
    };
    resolve_instruction_text_in_tx(repo, tx, item_type, effective_project_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::LibraryTypeRule;

    #[test]
    fn slug_and_agent_type_rules_match_the_node_patterns() {
        assert!(valid_agent_type("agent_1-a"));
        assert!(!valid_agent_type(""));
        assert!(!valid_agent_type("bad agent"));
        assert_eq!(
            text_instruction_slug(LibraryItemType::PlanReviewInstruction),
            "plan_review_instruction"
        );
    }

    #[test]
    fn type_rules_are_loaded_from_the_shared_json() {
        let rule: &LibraryTypeRule = library_type_rule(LibraryItemType::InterviewInstruction);
        assert_eq!(rule.scopes, vec![LibraryScope::Global]);
        assert!(rule.single_per_level);
        assert!(rule.text);
    }
}
