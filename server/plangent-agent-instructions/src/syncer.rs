//! Projection of `skill`, `command` and `main` instructions onto the filesystem.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;

use plangent_git::{ExcludeUpdate, Git, GitContext, GitError, RepoPath, Repository};

use crate::models::{
    AgentInstructionsError, AgentInstructionsResult, AgentLayoutDescriptor, FileBackupEntry,
    InstructionExportItem, InstructionKind, InstructionScope, LayoutProfile, LayoutSlot,
    ProjectExcludeTarget,
};

const EXCLUDE_START: &str = "# >>> plangent";
const EXCLUDE_END: &str = "# <<< plangent";

fn marker_start(slug: &str) -> String {
    format!("<!-- plangent:{slug}:start -->")
}

fn marker_end(slug: &str) -> String {
    format!("<!-- plangent:{slug}:end -->")
}

fn io_error(action: &str, path: &Path, error: impl std::fmt::Display) -> AgentInstructionsError {
    AgentInstructionsError::Io {
        message: format!("Failed to {action} {}: {error}", path.display()),
    }
}

struct Journal {
    entries: Vec<FileBackupEntry>,
    seen: HashSet<PathBuf>,
}

impl Journal {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            seen: HashSet::new(),
        }
    }

    fn remember(&mut self, path: &Path) -> AgentInstructionsResult<()> {
        if self.seen.contains(path) {
            return Ok(());
        }
        let previous = if path.exists() {
            let bytes = fs::read(path).map_err(|error| io_error("read", path, error))?;
            Some(BASE64.encode(bytes))
        } else {
            None
        };
        self.seen.insert(path.to_path_buf());
        self.entries.push(FileBackupEntry {
            path: path.to_path_buf(),
            previous_bytes_base64: previous,
        });
        Ok(())
    }
}

fn restore_entry(entry: &FileBackupEntry) -> Result<(), String> {
    match &entry.previous_bytes_base64 {
        Some(encoded) => {
            let bytes = BASE64.decode(encoded).map_err(|error| {
                format!("{}: invalid backup content: {error}", entry.path.display())
            })?;
            if let Some(parent) = entry.path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|error| format!("{}: {error}", entry.path.display()))?;
                }
            }
            fs::write(&entry.path, bytes)
                .map_err(|error| format!("{}: {error}", entry.path.display()))
        }
        None => {
            if !entry.path.exists() {
                return Ok(());
            }
            match fs::remove_file(&entry.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!("{}: {error}", entry.path.display())),
            }
        }
    }
}

fn restore_entries(entries: &[FileBackupEntry]) -> Vec<String> {
    let mut failures = Vec::new();
    for entry in entries.iter().rev() {
        if let Err(failure) = restore_entry(entry) {
            failures.push(failure);
        }
    }
    failures
}

fn fail_with_rollback(
    entries: &[FileBackupEntry],
    error: AgentInstructionsError,
) -> AgentInstructionsError {
    let failures = restore_entries(entries);
    if failures.is_empty() {
        error
    } else {
        AgentInstructionsError::Io {
            message: format!("{error}; rollback failed: {}", failures.join("; ")),
        }
    }
}

pub fn rollback_files(entries: &[FileBackupEntry]) -> AgentInstructionsResult<()> {
    let failures = restore_entries(entries);
    if failures.is_empty() {
        Ok(())
    } else {
        Err(AgentInstructionsError::Io {
            message: format!("Failed to roll back library files: {}", failures.join("; ")),
        })
    }
}

fn expand_home_with_home(value: &str, home: &Path) -> PathBuf {
    let normalized = value.replace('\\', "/");
    if let Some(rest) = normalized.strip_prefix("~/") {
        let mut result = home.to_path_buf();
        for segment in rest.split('/') {
            if !segment.is_empty() {
                result.push(segment);
            }
        }
        result
    } else {
        PathBuf::from(value)
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
}

fn expand_home(value: &str) -> PathBuf {
    let normalized = value.replace('\\', "/");
    if normalized.starts_with("~/") {
        if let Some(home) = home_dir() {
            return expand_home_with_home(value, &home);
        }
    }
    PathBuf::from(value)
}

pub(crate) fn normalize_slot_dir(dir: &str) -> String {
    dir.replace('\\', "/").trim_end_matches('/').to_string()
}

fn is_our_file(path: &Path) -> bool {
    let name_matches = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.starts_with("plangent-"))
        .unwrap_or(false);
    let parent_matches = path
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        .map(|name| name.starts_with("plangent-"))
        .unwrap_or(false);
    name_matches || parent_matches
}

fn set_frontmatter_field(
    fields: &mut Vec<(String, serde_json::Value)>,
    key: &str,
    value: serde_json::Value,
) {
    if let Some(existing) = fields.iter_mut().find(|(name, _)| name == key) {
        existing.1 = value;
    } else {
        fields.push((key.to_string(), value));
    }
}

fn build_skill_file_content(item: &InstructionExportItem, body: &str) -> String {
    let description = if item.description.is_empty() {
        item.name.as_str()
    } else {
        item.description.as_str()
    };
    let mut fields = Vec::new();
    set_frontmatter_field(
        &mut fields,
        "name",
        serde_json::Value::String(item.slug.clone()),
    );
    set_frontmatter_field(
        &mut fields,
        "description",
        serde_json::Value::String(description.to_string()),
    );
    if let Some(extra) = item.frontmatter.as_object() {
        for (key, value) in extra {
            set_frontmatter_field(&mut fields, key, value.clone());
        }
    }
    let mut result = String::from("---\n");
    for (key, value) in fields {
        let text = match value {
            serde_json::Value::String(text) => text,
            other => other.to_string(),
        };
        result.push_str(&key);
        result.push_str(": ");
        result.push_str(&text);
        result.push('\n');
    }
    result.push_str("---\n\n");
    result.push_str(body);
    result
}

fn build_file_content(item: &InstructionExportItem, body: &str, as_skill: bool) -> String {
    if item.kind == InstructionKind::Skill || as_skill {
        build_skill_file_content(item, body)
    } else {
        body.to_string()
    }
}

fn resolve_body<'a>(item: &'a InstructionExportItem, agent_id: &str) -> &'a str {
    item.overrides
        .get(agent_id)
        .map(String::as_str)
        .unwrap_or(item.default_body.as_str())
}

fn get_slot(profile: &LayoutProfile, kind: InstructionKind) -> Option<&LayoutSlot> {
    match kind {
        InstructionKind::Skill => profile.skills.as_ref(),
        InstructionKind::Command => profile.commands.as_ref(),
        InstructionKind::Main => None,
    }
}

fn main_target(
    profile: &LayoutProfile,
    scope: InstructionScope,
    repo_cwd: Option<&Path>,
) -> Option<PathBuf> {
    let main = profile.main.as_ref()?;
    match scope {
        InstructionScope::Global => Some(expand_home(&main.global)),
        InstructionScope::Project => repo_cwd.map(|root| root.join(main.file.replace('\\', "/"))),
    }
}

fn resolve_target_path(
    slot: &LayoutSlot,
    slug: &str,
    scope: InstructionScope,
    repo_cwd: Option<&Path>,
) -> Option<PathBuf> {
    let file_template = slot.file.replace("<slug>", slug);
    match scope {
        InstructionScope::Global => Some(expand_home(&slot.global).join(file_template)),
        InstructionScope::Project => repo_cwd.map(|root| {
            root.join(normalize_slot_dir(&slot.dir))
                .join(&file_template)
        }),
    }
}

struct SyncTarget {
    path: PathBuf,
    content: String,
    main_slug: Option<String>,
}

fn targets_for_item(
    item: &InstructionExportItem,
    agent: &AgentLayoutDescriptor,
    repo_cwd: Option<&Path>,
) -> Vec<SyncTarget> {
    let Some(profile) = agent.layout_profile.as_ref() else {
        return Vec::new();
    };
    if !item.agent_filter.is_empty()
        && !item
            .agent_filter
            .iter()
            .any(|filter| filter == &agent.agent_id || filter == &agent.agent_name)
    {
        return Vec::new();
    }
    let body = resolve_body(item, &agent.agent_id);
    let mut targets = Vec::new();
    match item.kind {
        InstructionKind::Main => {
            if let Some(path) = main_target(profile, item.scope, repo_cwd) {
                targets.push(SyncTarget {
                    path,
                    content: body.to_string(),
                    main_slug: Some(item.slug.clone()),
                });
            }
        }
        InstructionKind::Skill | InstructionKind::Command => {
            let Some(slot) = get_slot(profile, item.kind) else {
                return targets;
            };
            let content = build_file_content(item, body, slot.as_skill);
            if slot.as_merged {
                if let Some(path) = main_target(profile, item.scope, repo_cwd) {
                    targets.push(SyncTarget {
                        path,
                        content,
                        main_slug: Some(format!("{}-{}", item.kind.as_str(), item.slug)),
                    });
                }
            } else if let Some(path) = resolve_target_path(slot, &item.slug, item.scope, repo_cwd) {
                targets.push(SyncTarget {
                    path,
                    content,
                    main_slug: None,
                });
            }
        }
    }
    targets
}

fn upsert_main_section_content(existing: Option<&str>, slug: &str, content: &str) -> String {
    let start = marker_start(slug);
    let end = marker_end(slug);
    let trimmed = content.trim();
    let Some(existing) = existing else {
        return format!("{start}\n{trimmed}\n{end}\n");
    };
    let eol = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let body = trimmed.replace("\r\n", "\n").replace('\n', eol);
    let block = format!("{start}{eol}{body}{eol}{end}");
    let start_index = existing.find(&start);
    let end_index = existing.find(&end);
    if let (Some(start_index), Some(end_index)) = (start_index, end_index) {
        if end_index >= start_index + start.len() {
            return format!(
                "{}{}{}",
                &existing[..start_index],
                block,
                &existing[end_index + end.len()..]
            );
        }
    }
    format!("{}{eol}{eol}{block}{eol}", existing.trim_end())
}

enum MainSectionRemoval {
    Unchanged,
    Updated(String),
    Delete,
}

fn collapse_line_breaks(text: &str, eol: &str) -> String {
    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        let starts_newline = bytes[index] == b'\n'
            || (bytes[index] == b'\r' && index + 1 < bytes.len() && bytes[index + 1] == b'\n');
        if !starts_newline {
            let ch = text[index..].chars().next().unwrap();
            result.push(ch);
            index += ch.len_utf8();
            continue;
        }
        let run_start = index;
        let mut count = 0;
        while index < bytes.len() {
            if bytes[index] == b'\r' && index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
                index += 2;
                count += 1;
            } else if bytes[index] == b'\n' {
                index += 1;
                count += 1;
            } else {
                break;
            }
        }
        if count >= 3 {
            result.push_str(eol);
            result.push_str(eol);
        } else {
            result.push_str(&text[run_start..index]);
        }
    }
    result
}

fn remove_main_section_content(existing: &str, slug: &str) -> MainSectionRemoval {
    let start = marker_start(slug);
    let end = marker_end(slug);
    let Some(start_index) = existing.find(&start) else {
        return MainSectionRemoval::Unchanged;
    };
    let Some(end_index) = existing.find(&end) else {
        return MainSectionRemoval::Unchanged;
    };
    if end_index < start_index + start.len() {
        return MainSectionRemoval::Unchanged;
    }
    let eol = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let joined = format!(
        "{}{}",
        &existing[..start_index],
        &existing[end_index + end.len()..]
    );
    let collapsed = collapse_line_breaks(&joined, eol);
    let trimmed = collapsed.trim_end_matches(['\r', '\n']);
    let next = if trimmed.is_empty() || trimmed.len() == collapsed.len() {
        collapsed
    } else {
        format!("{trimmed}{eol}")
    };
    if next.trim().is_empty() {
        MainSectionRemoval::Delete
    } else if next != existing {
        MainSectionRemoval::Updated(next)
    } else {
        MainSectionRemoval::Unchanged
    }
}

fn upsert_main_section(
    main_file: &Path,
    slug: &str,
    content: &str,
    journal: &mut Journal,
) -> AgentInstructionsResult<()> {
    if !main_file.exists() {
        let next = upsert_main_section_content(None, slug, content);
        journal.remember(main_file)?;
        if let Some(parent) = main_file.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|error| io_error("create directory for", main_file, error))?;
            }
        }
        return fs::write(main_file, next).map_err(|error| io_error("write", main_file, error));
    }
    let existing =
        fs::read_to_string(main_file).map_err(|error| io_error("read", main_file, error))?;
    let next = upsert_main_section_content(Some(&existing), slug, content);
    if next == existing {
        return Ok(());
    }
    journal.remember(main_file)?;
    fs::write(main_file, next).map_err(|error| io_error("write", main_file, error))
}

fn remove_main_section(
    main_file: &Path,
    slug: &str,
    journal: &mut Journal,
) -> AgentInstructionsResult<()> {
    if !main_file.exists() {
        return Ok(());
    }
    let existing =
        fs::read_to_string(main_file).map_err(|error| io_error("read", main_file, error))?;
    match remove_main_section_content(&existing, slug) {
        MainSectionRemoval::Unchanged => Ok(()),
        MainSectionRemoval::Updated(next) => {
            journal.remember(main_file)?;
            fs::write(main_file, next).map_err(|error| io_error("write", main_file, error))
        }
        MainSectionRemoval::Delete => {
            journal.remember(main_file)?;
            fs::remove_file(main_file).map_err(|error| io_error("delete", main_file, error))
        }
    }
}

fn safe_write(target: &Path, content: &str, journal: &mut Journal) -> AgentInstructionsResult<()> {
    if target.exists() {
        if !is_our_file(target) {
            return Ok(());
        }
        let existing = fs::read(target).map_err(|error| io_error("read", target, error))?;
        if existing == content.as_bytes() {
            return Ok(());
        }
    }
    journal.remember(target)?;
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| io_error("create directory for", target, error))?;
        }
    }
    fs::write(target, content).map_err(|error| io_error("write", target, error))
}

fn safe_delete(target: &Path, journal: &mut Journal) -> AgentInstructionsResult<()> {
    if !is_our_file(target) {
        return Ok(());
    }
    if target.exists() {
        journal.remember(target)?;
        fs::remove_file(target).map_err(|error| io_error("delete", target, error))?;
    }
    let Some(directory) = target.parent() else {
        return Ok(());
    };
    if is_our_file(directory) && directory.exists() {
        let empty = match fs::read_dir(directory) {
            Ok(mut entries) => entries.next().is_none(),
            Err(error) => return Err(io_error("read directory", directory, error)),
        };
        if empty {
            fs::remove_dir(directory)
                .map_err(|error| io_error("remove empty directory", directory, error))?;
        }
    }
    Ok(())
}

fn clean_plangent_entry(
    target: &Path,
    expected_paths: &HashSet<PathBuf>,
) -> AgentInstructionsResult<()> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error("inspect", target, error)),
    };
    if metadata.is_dir() {
        let entries = match fs::read_dir(target) {
            Ok(entries) => entries,
            Err(_) => return Ok(()),
        };
        let mut children = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => children.push(entry.path()),
                Err(_) => return Ok(()),
            }
        }
        for child in children {
            clean_plangent_entry(&child, expected_paths)?;
        }
        let empty = match fs::read_dir(target) {
            Ok(mut entries) => entries.next().is_none(),
            Err(_) => false,
        };
        if empty {
            fs::remove_dir(target).map_err(|error| io_error("remove directory", target, error))?;
        }
        return Ok(());
    }
    if !metadata.is_file() || expected_paths.contains(target) {
        return Ok(());
    }
    let mut discarded = Journal::new();
    safe_delete(target, &mut discarded)
}

fn clean_plangent_directory(
    directory: &Path,
    expected_paths: &HashSet<PathBuf>,
) -> AgentInstructionsResult<()> {
    if directory.as_os_str().is_empty() {
        return Ok(());
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    let mut candidates = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        if entry.file_name().to_string_lossy().starts_with("plangent-") {
            candidates.push(entry.path());
        }
    }
    for candidate in candidates {
        clean_plangent_entry(&candidate, expected_paths)?;
    }
    Ok(())
}

fn layout_directories(profile: Option<&LayoutProfile>) -> Vec<(String, Option<PathBuf>)> {
    let Some(profile) = profile else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for slot in [profile.skills.as_ref(), profile.commands.as_ref()]
        .into_iter()
        .flatten()
    {
        let local = normalize_slot_dir(&slot.dir);
        if local.is_empty() {
            continue;
        }
        let global = if slot.global.is_empty() {
            None
        } else {
            Some(expand_home(&slot.global))
        };
        result.push((local, global));
    }
    result
}

fn validate_items(items: &[InstructionExportItem]) -> AgentInstructionsResult<()> {
    for item in items {
        item.validate()?;
    }
    Ok(())
}

fn validate_agents(agents: &[AgentLayoutDescriptor]) -> AgentInstructionsResult<()> {
    for agent in agents {
        agent.validate()?;
    }
    Ok(())
}

fn item_roots<'a>(
    item: &'a InstructionExportItem,
    only_roots: Option<&'a [PathBuf]>,
) -> Vec<Option<&'a Path>> {
    match item.scope {
        InstructionScope::Global => vec![None],
        InstructionScope::Project => match only_roots {
            Some(roots) => roots.iter().map(|root| Some(root.as_path())).collect(),
            None => item
                .target_roots
                .iter()
                .map(|root| Some(root.as_path()))
                .collect(),
        },
    }
}

fn write_target(target: &SyncTarget, journal: &mut Journal) -> AgentInstructionsResult<()> {
    if let Some(slug) = &target.main_slug {
        upsert_main_section(&target.path, slug, &target.content, journal)
    } else {
        safe_write(&target.path, &target.content, journal)
    }
}

fn sync_item_targets(
    item: &InstructionExportItem,
    agents: &[&AgentLayoutDescriptor],
    journal: &mut Journal,
) -> AgentInstructionsResult<()> {
    let roots = item_roots(item, None);
    for agent in agents {
        for root in &roots {
            for target in targets_for_item(item, agent, *root) {
                write_target(&target, journal)?;
            }
        }
    }
    Ok(())
}

fn unsync_item_inner(
    item: &InstructionExportItem,
    agents: &[&AgentLayoutDescriptor],
    only_roots: Option<&[PathBuf]>,
    journal: &mut Journal,
) -> AgentInstructionsResult<()> {
    let roots = item_roots(item, only_roots);
    for agent in agents {
        let Some(profile) = agent.layout_profile.as_ref() else {
            continue;
        };
        for root in &roots {
            match item.kind {
                InstructionKind::Main => {
                    if let Some(path) = main_target(profile, item.scope, *root) {
                        remove_main_section(&path, &item.slug, journal)?;
                    }
                }
                InstructionKind::Skill | InstructionKind::Command => {
                    let Some(slot) = get_slot(profile, item.kind) else {
                        continue;
                    };
                    if slot.as_merged {
                        if let Some(path) = main_target(profile, item.scope, *root) {
                            remove_main_section(
                                &path,
                                &format!("{}-{}", item.kind.as_str(), item.slug),
                                journal,
                            )?;
                        }
                    } else if let Some(path) =
                        resolve_target_path(slot, &item.slug, item.scope, *root)
                    {
                        safe_delete(&path, journal)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn sync_items_files_inner(
    items: &[InstructionExportItem],
    agents: &[&AgentLayoutDescriptor],
    journal: &mut Journal,
) -> AgentInstructionsResult<()> {
    for item in items {
        if item.enabled {
            sync_item_targets(item, agents, journal)?;
        } else {
            unsync_item_inner(item, agents, None, journal)?;
        }
    }
    Ok(())
}

pub fn sync_items_files(
    items: &[InstructionExportItem],
    active_agents: &[AgentLayoutDescriptor],
) -> AgentInstructionsResult<Vec<FileBackupEntry>> {
    validate_items(items)?;
    validate_agents(active_agents)?;
    let agents = active_agents
        .iter()
        .filter(|agent| agent.active)
        .collect::<Vec<_>>();
    let mut journal = Journal::new();
    match sync_items_files_inner(items, &agents, &mut journal) {
        Ok(()) => Ok(journal.entries),
        Err(error) => Err(fail_with_rollback(&journal.entries, error)),
    }
}

pub fn unsync_item_files(
    item: &InstructionExportItem,
    active_agents: &[AgentLayoutDescriptor],
    only_roots: Option<&[PathBuf]>,
) -> AgentInstructionsResult<Vec<FileBackupEntry>> {
    validate_items(std::slice::from_ref(item))?;
    validate_agents(active_agents)?;
    let agents = active_agents
        .iter()
        .filter(|agent| agent.active)
        .collect::<Vec<_>>();
    let mut journal = Journal::new();
    match unsync_item_inner(item, &agents, only_roots, &mut journal) {
        Ok(()) => Ok(journal.entries),
        Err(error) => Err(fail_with_rollback(&journal.entries, error)),
    }
}

fn sync_workspace_inner(
    root: &Path,
    items: &[InstructionExportItem],
    agents: &[&AgentLayoutDescriptor],
    journal: &mut Journal,
) -> AgentInstructionsResult<()> {
    for item in items {
        if !item.enabled || item.scope != InstructionScope::Project {
            continue;
        }
        for agent in agents {
            for target in targets_for_item(item, agent, Some(root)) {
                write_target(&target, journal)?;
            }
        }
    }
    Ok(())
}

pub fn sync_workspace(
    root: &Path,
    items: &[InstructionExportItem],
    active_agents: &[AgentLayoutDescriptor],
) -> AgentInstructionsResult<Vec<FileBackupEntry>> {
    validate_items(items)?;
    validate_agents(active_agents)?;
    let agents = active_agents
        .iter()
        .filter(|agent| agent.active)
        .collect::<Vec<_>>();
    let mut journal = Journal::new();
    match sync_workspace_inner(root, items, &agents, &mut journal) {
        Ok(()) => Ok(journal.entries),
        Err(error) => Err(fail_with_rollback(&journal.entries, error)),
    }
}

pub fn main_sections_by_path(
    items: &[InstructionExportItem],
    active_agents: &[AgentLayoutDescriptor],
) -> AgentInstructionsResult<HashMap<PathBuf, HashSet<String>>> {
    validate_agents(active_agents)?;
    let agents = active_agents
        .iter()
        .filter(|agent| agent.active)
        .collect::<Vec<_>>();
    let mut sections: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    for item in items {
        if !item.enabled {
            continue;
        }
        let roots = item_roots(item, None);
        for agent in &agents {
            for root in &roots {
                for target in targets_for_item(item, agent, *root) {
                    if let Some(slug) = target.main_slug {
                        sections.entry(target.path).or_default().insert(slug);
                    }
                }
            }
        }
    }
    Ok(sections)
}

fn next_unkept_main_section(existing: &str, keep: &HashSet<String>) -> Option<String> {
    let prefix = "<!-- plangent:";
    let mut search = 0;
    while let Some(offset) = existing[search..].find(prefix) {
        let start = search + offset;
        let after_prefix = start + prefix.len();
        let rest = &existing[after_prefix..];
        if let Some(marker) = rest.find(":start -->") {
            let slug = &rest[..marker];
            if !slug.is_empty()
                && !slug.contains('\n')
                && !slug.contains('\r')
                && !slug.contains(':')
                && !keep.contains(slug)
            {
                let content_start = after_prefix + marker + ":start -->".len();
                let end_marker = marker_end(slug);
                if existing[content_start..].contains(&end_marker) {
                    return Some(slug.to_string());
                }
            }
        }
        search = after_prefix;
    }
    None
}

fn remove_unkept_main_sections(
    main_file: &Path,
    keep: &HashSet<String>,
) -> AgentInstructionsResult<()> {
    if !main_file.exists() {
        return Ok(());
    }
    let original =
        fs::read_to_string(main_file).map_err(|error| io_error("read", main_file, error))?;
    let mut existing = original.clone();
    while let Some(slug) = next_unkept_main_section(&existing, keep) {
        match remove_main_section_content(&existing, &slug) {
            MainSectionRemoval::Unchanged => break,
            MainSectionRemoval::Updated(next) => existing = next,
            MainSectionRemoval::Delete => {
                fs::remove_file(main_file).map_err(|error| io_error("delete", main_file, error))?;
                return Ok(());
            }
        }
    }
    if existing != original {
        fs::write(main_file, existing).map_err(|error| io_error("write", main_file, error))?;
    }
    Ok(())
}

pub fn remove_agent_files(
    agent: &AgentLayoutDescriptor,
    project_roots: &[PathBuf],
) -> AgentInstructionsResult<()> {
    remove_agent_files_keeping(agent, project_roots, &HashMap::new())
}

pub fn remove_agent_files_keeping(
    agent: &AgentLayoutDescriptor,
    project_roots: &[PathBuf],
    keep_main_sections: &HashMap<PathBuf, HashSet<String>>,
) -> AgentInstructionsResult<()> {
    agent.validate()?;
    let directories = layout_directories(agent.layout_profile.as_ref());
    let expected = HashSet::new();
    for (local, global) in &directories {
        if let Some(global) = global {
            clean_plangent_directory(global, &expected)?;
        }
        for root in project_roots {
            clean_plangent_directory(&root.join(local), &expected)?;
        }
    }
    let Some(main) = agent
        .layout_profile
        .as_ref()
        .and_then(|profile| profile.main.as_ref())
    else {
        return Ok(());
    };
    let empty = HashSet::new();
    let global = expand_home(&main.global);
    remove_unkept_main_sections(&global, keep_main_sections.get(&global).unwrap_or(&empty))?;
    let file = main.file.replace('\\', "/");
    for root in project_roots {
        let path = root.join(&file);
        remove_unkept_main_sections(&path, keep_main_sections.get(&path).unwrap_or(&empty))?;
    }
    Ok(())
}

fn exclude_lines(agents: &[&AgentLayoutDescriptor], has_project_main: bool) -> Vec<String> {
    let mut lines = vec![".plangent/".to_string()];
    for agent in agents {
        let Some(profile) = agent.layout_profile.as_ref() else {
            continue;
        };
        for slot in [profile.skills.as_ref(), profile.commands.as_ref()]
            .into_iter()
            .flatten()
        {
            let dir = normalize_slot_dir(&slot.dir);
            if dir.is_empty() {
                continue;
            }
            let pattern = format!("{dir}/plangent-*");
            if !lines.contains(&pattern) {
                lines.push(pattern);
            }
        }
    }
    if has_project_main {
        for agent in agents {
            let Some(main) = agent
                .layout_profile
                .as_ref()
                .and_then(|profile| profile.main.as_ref())
            else {
                continue;
            };
            if !main.file.is_empty() && !lines.contains(&main.file) {
                lines.push(main.file.clone());
            }
        }
    }
    lines
}

async fn update_excludes(
    git: &Git,
    repo_path: &Path,
    update: ExcludeUpdate,
) -> AgentInstructionsResult<()> {
    let repo = RepoPath::from_verified(repo_path.to_path_buf());
    match git
        .repository(GitContext::new())
        .update_excludes(&repo, update)
        .await
    {
        Ok(()) => Ok(()),
        // A plain folder outside Git has no exclude file to update.
        Err(GitError::NotRepository) => Ok(()),
        Err(GitError::Io { message }) => Err(AgentInstructionsError::Io { message }),
        Err(error) => Err(AgentInstructionsError::Git {
            message: error.to_string(),
        }),
    }
}

async fn apply_git_exclude(
    git: &Git,
    project: &ProjectExcludeTarget,
    agents: &[&AgentLayoutDescriptor],
) -> AgentInstructionsResult<()> {
    if !project.repo_path.exists() {
        return Ok(());
    }
    update_excludes(
        git,
        &project.repo_path,
        ExcludeUpdate::replace_block(
            EXCLUDE_START,
            EXCLUDE_END,
            exclude_lines(agents, project.has_project_main),
        ),
    )
    .await
}

async fn remove_git_exclude(
    git: &Git,
    project: &ProjectExcludeTarget,
) -> AgentInstructionsResult<()> {
    if !project.repo_path.exists() {
        return Ok(());
    }
    update_excludes(
        git,
        &project.repo_path,
        ExcludeUpdate::remove_block(EXCLUDE_START, EXCLUDE_END),
    )
    .await
}

pub async fn sync_excludes(
    git: &Git,
    projects: &[ProjectExcludeTarget],
    active_agents: &[AgentLayoutDescriptor],
) -> AgentInstructionsResult<()> {
    validate_agents(active_agents)?;
    let agents = active_agents
        .iter()
        .filter(|agent| agent.active)
        .collect::<Vec<_>>();
    for project in projects {
        if project.hide_from_git {
            apply_git_exclude(git, project, &agents).await?;
        } else {
            remove_git_exclude(git, project).await?;
        }
    }
    Ok(())
}

fn write_all_files(
    items: &[InstructionExportItem],
    all_agents: &[AgentLayoutDescriptor],
    projects: &[ProjectExcludeTarget],
) -> AgentInstructionsResult<()> {
    validate_items(items)?;
    validate_agents(all_agents)?;
    let agents = all_agents
        .iter()
        .filter(|agent| agent.active)
        .collect::<Vec<_>>();
    let enabled_items = items.iter().filter(|item| item.enabled).collect::<Vec<_>>();
    let enabled_refs = enabled_items
        .iter()
        .map(|item| (*item).clone())
        .collect::<Vec<_>>();

    let mut expected_paths = HashSet::<PathBuf>::new();
    for item in &enabled_items {
        let roots = item_roots(item, None);
        for agent in &agents {
            for root in &roots {
                for target in targets_for_item(item, agent, *root) {
                    if target.main_slug.is_none() {
                        expected_paths.insert(target.path);
                    }
                }
            }
        }
    }

    let mut journal = Journal::new();
    let write_result = sync_items_files_inner(&enabled_refs, &agents, &mut journal);
    if let Err(error) = write_result {
        return Err(fail_with_rollback(&journal.entries, error));
    }

    let mut directories_to_scan = HashSet::<PathBuf>::new();
    for path in &expected_paths {
        if let Some(parent) = path.parent() {
            directories_to_scan.insert(parent.to_path_buf());
            if let Some(grandparent) = parent.parent() {
                directories_to_scan.insert(grandparent.to_path_buf());
            }
        }
    }
    for agent in all_agents {
        for (local, _) in layout_directories(agent.layout_profile.as_ref()) {
            for project in projects {
                directories_to_scan.insert(project.repo_path.join(&local));
            }
        }
    }
    for directory in directories_to_scan {
        clean_plangent_directory(&directory, &expected_paths)?;
    }
    Ok(())
}

/// Writes all active instruction files and cleans orphaned `plangent-*`
/// entries without touching `.git/info/exclude`.
pub fn sync_all_files(
    items: &[InstructionExportItem],
    all_agents: &[AgentLayoutDescriptor],
    projects: &[ProjectExcludeTarget],
) -> AgentInstructionsResult<()> {
    write_all_files(items, all_agents, projects)
}

pub async fn sync_all(
    git: &Git,
    items: &[InstructionExportItem],
    all_agents: &[AgentLayoutDescriptor],
    projects: &[ProjectExcludeTarget],
) -> AgentInstructionsResult<()> {
    write_all_files(items, all_agents, projects)?;
    let agents = all_agents
        .iter()
        .filter(|agent| agent.active)
        .collect::<Vec<_>>();
    for project in projects {
        if project.hide_from_git {
            apply_git_exclude(git, project, &agents).await?;
        } else {
            remove_git_exclude(git, project).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{LayoutProfile, LayoutSlot, MainLayout};
    use std::collections::BTreeMap;

    fn item(kind: InstructionKind, scope: InstructionScope, slug: &str) -> InstructionExportItem {
        InstructionExportItem {
            slug: slug.to_string(),
            name: format!("Title {slug}"),
            description: "Description".to_string(),
            kind,
            scope,
            enabled: true,
            agent_filter: Vec::new(),
            default_body: "Body".to_string(),
            overrides: BTreeMap::new(),
            frontmatter: serde_json::json!({}),
            target_roots: Vec::new(),
        }
    }

    fn agent(id: &str, name: &str, profile: LayoutProfile) -> AgentLayoutDescriptor {
        AgentLayoutDescriptor {
            agent_id: id.to_string(),
            agent_name: name.to_string(),
            active: true,
            layout_profile: Some(profile),
        }
    }

    fn sample_profile() -> LayoutProfile {
        LayoutProfile {
            skills: Some(LayoutSlot {
                dir: ".agent/skills".to_string(),
                global: "~/.agent/skills".to_string(),
                file: "plangent-<slug>/SKILL.md".to_string(),
                as_skill: false,
                as_merged: false,
            }),
            commands: Some(LayoutSlot {
                dir: ".agent/commands".to_string(),
                global: "~/.agent/commands".to_string(),
                file: "plangent-<slug>.md".to_string(),
                as_skill: true,
                as_merged: true,
            }),
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.agent/AGENTS.md".to_string(),
            }),
        }
    }

    #[test]
    fn renders_skill_frontmatter_and_command_bodies() {
        let mut skill = item(InstructionKind::Skill, InstructionScope::Project, "demo");
        skill.description = "Demo description".to_string();
        assert_eq!(
            build_skill_file_content(&skill, "Skill body"),
            "---\nname: demo\ndescription: Demo description\n---\n\nSkill body"
        );
        let mut fallback = item(InstructionKind::Command, InstructionScope::Project, "cmd");
        fallback.description.clear();
        assert_eq!(
            build_skill_file_content(&fallback, "Body"),
            "---\nname: cmd\ndescription: Title cmd\n---\n\nBody"
        );
        assert_eq!(
            build_file_content(&skill, "Skill body", false),
            "---\nname: demo\ndescription: Demo description\n---\n\nSkill body"
        );
        assert_eq!(
            build_file_content(&fallback, "Command body", false),
            "Command body"
        );
        assert_eq!(
            build_file_content(&fallback, "Command body", true),
            "---\nname: cmd\ndescription: Title cmd\n---\n\nCommand body"
        );
    }

    #[test]
    fn skill_frontmatter_merges_custom_fields_over_name_and_description() {
        let mut skill = item(InstructionKind::Skill, InstructionScope::Project, "demo");
        skill.description = "Demo description".to_string();
        skill.frontmatter = serde_json::json!({
            "name": "custom-name",
            "description": "Custom description",
            "license": "MIT",
            "enabled": false,
        });
        assert_eq!(
            build_skill_file_content(&skill, "Skill body"),
            "---\nname: custom-name\ndescription: Custom description\nlicense: MIT\nenabled: false\n---\n\nSkill body"
        );
    }

    #[test]
    fn selects_slots_for_skill_merged_command_filter_overrides_and_main() {
        let profile = sample_profile();
        let agent = agent("agent-1", "Agent One", profile);
        let root = Path::new("/work/project");

        let skill = item(InstructionKind::Skill, InstructionScope::Project, "demo");
        let targets = targets_for_item(&skill, &agent, Some(root));
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].path,
            PathBuf::from("/work/project/.agent/skills/plangent-demo/SKILL.md")
        );
        assert_eq!(targets[0].main_slug, None);
        assert!(targets[0].content.starts_with("---\nname: demo\n"));

        let command = item(InstructionKind::Command, InstructionScope::Project, "run");
        let targets = targets_for_item(&command, &agent, Some(root));
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].path, PathBuf::from("/work/project/AGENTS.md"));
        assert_eq!(targets[0].main_slug.as_deref(), Some("command-run"));
        assert_eq!(
            targets[0].content,
            "---\nname: run\ndescription: Description\n---\n\nBody"
        );

        let main = item(InstructionKind::Main, InstructionScope::Global, "rules");
        let targets = targets_for_item(&main, &agent, None);
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].path,
            expand_home_with_home("~/.agent/AGENTS.md", &home_dir().unwrap_or_default())
        );
        assert_eq!(targets[0].main_slug.as_deref(), Some("rules"));
        assert_eq!(targets[0].content, "Body");

        let mut filtered = skill.clone();
        filtered.agent_filter = vec!["another-agent".to_string()];
        assert!(targets_for_item(&filtered, &agent, Some(root)).is_empty());
        filtered.agent_filter = vec!["agent-1".to_string()];
        assert_eq!(targets_for_item(&filtered, &agent, Some(root)).len(), 1);
        filtered.agent_filter = vec!["Agent One".to_string()];
        assert_eq!(targets_for_item(&filtered, &agent, Some(root)).len(), 1);

        let mut overridden = skill;
        overridden
            .overrides
            .insert("agent-1".to_string(), "Override".to_string());
        let targets = targets_for_item(&overridden, &agent, Some(root));
        assert!(targets[0].content.ends_with("\n\nOverride"));
    }

    #[test]
    fn expands_tilde_with_home_and_leaves_other_paths() {
        let home = Path::new("/home/tester");
        assert_eq!(
            expand_home_with_home("~/.claude/skills", home),
            PathBuf::from("/home/tester/.claude/skills")
        );
        assert_eq!(
            expand_home_with_home("~/.claude/CLAUDE.md", home),
            PathBuf::from("/home/tester/.claude/CLAUDE.md")
        );
        assert_eq!(
            expand_home_with_home("/absolute/path", home),
            PathBuf::from("/absolute/path")
        );
    }

    #[test]
    fn upserts_and_removes_main_sections_preserving_line_endings() {
        assert_eq!(
            upsert_main_section_content(None, "rules", "  Line 1\nLine 2  "),
            "<!-- plangent:rules:start -->\nLine 1\nLine 2\n<!-- plangent:rules:end -->\n"
        );

        let lf = "# Title\n";
        assert_eq!(
            upsert_main_section_content(Some(lf), "s", "Line1\r\nLine2"),
            "# Title\n\n<!-- plangent:s:start -->\nLine1\nLine2\n<!-- plangent:s:end -->\n"
        );

        let crlf = "# Title\r\n";
        assert_eq!(
            upsert_main_section_content(Some(crlf), "s", "Line1\nLine2"),
            "# Title\r\n\r\n<!-- plangent:s:start -->\r\nLine1\r\nLine2\r\n<!-- plangent:s:end -->\r\n"
        );

        let existing = "Intro\r\n\r\n<!-- plangent:s:start -->\r\nOld\r\n<!-- plangent:s:end -->\r\n\r\nOutro\r\n";
        let updated = upsert_main_section_content(Some(existing), "s", "New\r\nBody");
        assert_eq!(
            updated,
            "Intro\r\n\r\n<!-- plangent:s:start -->\r\nNew\r\nBody\r\n<!-- plangent:s:end -->\r\n\r\nOutro\r\n"
        );
        assert_eq!(
            upsert_main_section_content(Some(&updated), "s", "New\nBody"),
            updated
        );

        let removed = remove_main_section_content(
            "Intro\n\n<!-- plangent:s:start -->\nBody\n<!-- plangent:s:end -->\n\nOutro\n",
            "s",
        );
        assert!(matches!(removed, MainSectionRemoval::Updated(text) if text == "Intro\n\nOutro\n"));

        let removed_crlf = remove_main_section_content(
            "Intro\r\n\r\n<!-- plangent:s:start -->\r\nBody\r\n<!-- plangent:s:end -->\r\n\r\nOutro\r\n",
            "s",
        );
        assert!(
            matches!(removed_crlf, MainSectionRemoval::Updated(text) if text == "Intro\r\n\r\nOutro\r\n")
        );

        let deleted = remove_main_section_content(
            "<!-- plangent:s:start -->\nBody\n<!-- plangent:s:end -->\n",
            "s",
        );
        assert!(matches!(deleted, MainSectionRemoval::Delete));

        assert!(matches!(
            remove_main_section_content("No markers\n", "s"),
            MainSectionRemoval::Unchanged
        ));
        assert!(matches!(
            remove_main_section_content("Only <!-- plangent:s:start -->\n", "s"),
            MainSectionRemoval::Unchanged
        ));
    }

    #[test]
    fn cleanup_touches_only_plangent_entries_and_keeps_expected_files() {
        let temp = tempfile::tempdir().unwrap();
        let slot = temp.path().join(".agent/skills");
        let orphan = slot.join("plangent-orphan/SKILL.md");
        let expected = slot.join("plangent-keep/SKILL.md");
        let direct = slot.join("plangent-old.md");
        let user_dir = slot.join("user-skill/SKILL.md");
        let notes = slot.join("notes.txt");
        for path in [&orphan, &expected, &direct, &user_dir, &notes] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "content").unwrap();
        }
        let expected_paths: HashSet<PathBuf> = [expected.clone()].into_iter().collect();
        clean_plangent_directory(&slot, &expected_paths).unwrap();
        assert!(!orphan.exists());
        assert!(!orphan.parent().unwrap().exists());
        assert!(!direct.exists());
        assert!(expected.exists());
        assert!(user_dir.exists());
        assert!(notes.exists());
    }

    #[test]
    fn rollback_restores_entries_in_reverse_order() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file.txt");
        fs::write(&file, "initial").unwrap();
        let entries = vec![
            FileBackupEntry {
                path: file.clone(),
                previous_bytes_base64: Some(BASE64.encode("first")),
            },
            FileBackupEntry {
                path: file.clone(),
                previous_bytes_base64: Some(BASE64.encode("second")),
            },
        ];
        rollback_files(&entries).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "first");

        let created = temp.path().join("created.txt");
        fs::write(&created, "created").unwrap();
        let entry = FileBackupEntry {
            path: created.clone(),
            previous_bytes_base64: None,
        };
        rollback_files(&[entry]).unwrap();
        assert!(!created.exists());
        assert!(rollback_files(&[FileBackupEntry {
            path: created,
            previous_bytes_base64: Some("not base64!".to_string()),
        }])
        .is_err());
    }

    #[test]
    fn detects_our_files_by_parent_or_file_name() {
        assert!(is_our_file(Path::new(
            "/tmp/.claude/skills/plangent-demo/SKILL.md"
        )));
        assert!(is_our_file(Path::new(
            "/tmp/.claude/commands/plangent-run.md"
        )));
        assert!(!is_our_file(Path::new("/tmp/.claude/skills/user/SKILL.md")));
        assert!(!is_our_file(Path::new("/tmp/CLAUDE.md")));
    }
}
