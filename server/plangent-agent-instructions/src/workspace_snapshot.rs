//! Temporary workspace overlays: snapshot, installation and restoration of
//! project instructions inside a foreign or temporary worktree.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use plangent_utils::paths::same_path;
use serde::{Deserialize, Serialize};

use crate::models::{
    validation_error, AgentInstructionsError, AgentInstructionsResult, AgentLayoutDescriptor,
    InstructionExportItem,
};
use crate::syncer::{normalize_slot_dir, sync_workspace};

type Snapshot = BTreeMap<String, String>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Installation {
    paths: Vec<String>,
    original: Snapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installed: Option<Snapshot>,
}

fn io_error(action: &str, path: &Path, error: impl std::fmt::Display) -> AgentInstructionsError {
    AgentInstructionsError::Io {
        message: format!("Failed to {action} {}: {error}", path.display()),
    }
}

fn is_link_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn manifest_path(root: &Path) -> PathBuf {
    let mut os = root.as_os_str().to_os_string();
    os.push(".instructions.json");
    PathBuf::from(os)
}

fn temporary_path(file: &Path) -> PathBuf {
    let mut os = file.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn save_installation(file: &Path, installation: &Installation) -> AgentInstructionsResult<()> {
    let temporary = temporary_path(file);
    let payload =
        serde_json::to_string(installation).map_err(|error| AgentInstructionsError::Io {
            message: format!(
                "Failed to serialize instruction manifest {}: {error}",
                file.display()
            ),
        })?;
    fs::write(&temporary, payload).map_err(|error| io_error("write", &temporary, error))?;
    if let Err(error) = fs::rename(&temporary, file) {
        let _ = fs::remove_file(&temporary);
        return Err(io_error("replace", file, error));
    }
    Ok(())
}

fn read_installation(file: &Path) -> AgentInstructionsResult<Option<Installation>> {
    match fs::read_to_string(file) {
        Ok(text) => {
            let installation =
                serde_json::from_str(&text).map_err(|error| AgentInstructionsError::Io {
                    message: format!(
                        "Failed to parse instruction manifest {}: {error}",
                        file.display()
                    ),
                })?;
            Ok(Some(installation))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error("read", file, error)),
    }
}

fn remove_manifest(file: &Path) -> AgentInstructionsResult<()> {
    match fs::remove_file(file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error("remove", file, error)),
    }
}

/// Layout paths are an explicit allowlist, never arbitrary project files or global folders.
fn checked(root: &Path, relative: &str) -> AgentInstructionsResult<PathBuf> {
    let normalized = relative.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    let first_segment = parts.first().copied().unwrap_or("");
    let looks_absolute = Path::new(relative).is_absolute()
        || normalized.starts_with('/')
        || first_segment.ends_with(':');
    if relative.contains('\0')
        || looks_absolute
        || parts.is_empty()
        || parts.iter().any(|part| {
            part.is_empty() || *part == ".." || *part == "." || part.eq_ignore_ascii_case(".git")
        })
    {
        return Err(validation_error(format!(
            "Invalid review instruction path: {relative}"
        )));
    }
    let mut current = root.to_path_buf();
    for part in parts {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if is_link_or_reparse(&metadata) => {
                return Err(validation_error(format!(
                    "Review instructions cannot follow links: {relative}"
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(AgentInstructionsError::Io {
                    message: format!("Failed to inspect {}: {error}", current.display()),
                });
            }
        }
    }
    Ok(current)
}

fn snapshot(root: &Path, paths: &[String]) -> AgentInstructionsResult<Snapshot> {
    let mut result = Snapshot::new();
    for relative in paths {
        visit_snapshot(root, relative, &mut result)?;
    }
    Ok(result)
}

fn visit_snapshot(
    root: &Path,
    relative: &str,
    result: &mut Snapshot,
) -> AgentInstructionsResult<()> {
    let file = checked(root, relative)?;
    let metadata = match fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io_error("inspect", &file, error)),
    };
    if is_link_or_reparse(&metadata) {
        return Err(validation_error(format!(
            "Review instructions cannot follow links: {relative}"
        )));
    }
    if metadata.is_dir() {
        let mut names = Vec::new();
        for entry in
            fs::read_dir(&file).map_err(|error| io_error("read directory", &file, error))?
        {
            let entry = entry.map_err(|error| io_error("read directory", &file, error))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        let base = relative.trim_end_matches('/');
        for name in names {
            visit_snapshot(root, &format!("{base}/{name}"), result)?;
        }
    } else if metadata.is_file() {
        let bytes = fs::read(&file).map_err(|error| io_error("read", &file, error))?;
        result.insert(relative.replace('\\', "/"), BASE64.encode(bytes));
    } else {
        return Err(validation_error(format!(
            "Unsupported review instruction file: {relative}"
        )));
    }
    Ok(())
}

fn same(left: &Snapshot, right: &Snapshot) -> bool {
    left == right
}

/// Delete only recorded instruction files and empty directories, preserving unrelated work.
fn restore(root: &Path, installation: &Installation) -> AgentInstructionsResult<()> {
    let current = snapshot(root, &installation.paths)?;
    if let Some(installed) = &installation.installed {
        if !same(&current, installed) {
            return Err(AgentInstructionsError::Conflict {
                message:
                    "Review instruction files changed outside Plangent; refusing to overwrite them"
                        .to_string(),
            });
        }
    }
    for relative in current.keys() {
        if installation.original.contains_key(relative) {
            continue;
        }
        let file = checked(root, relative)?;
        fs::remove_file(&file).map_err(|error| io_error("delete", &file, error))?;
        let Some(mut directory) = file.parent().map(Path::to_path_buf) else {
            continue;
        };
        while !same_path(&directory, root) {
            let empty = match fs::read_dir(&directory) {
                Ok(mut entries) => entries.next().is_none(),
                Err(_) => false,
            };
            if !empty {
                break;
            }
            fs::remove_dir(&directory)
                .map_err(|error| io_error("remove empty directory", &directory, error))?;
            let Some(parent) = directory.parent() else {
                break;
            };
            directory = parent.to_path_buf();
        }
    }
    for (relative, encoded) in &installation.original {
        let bytes = BASE64
            .decode(encoded)
            .map_err(|error| AgentInstructionsError::Validation {
                message: format!("Invalid backup content for {relative}: {error}"),
            })?;
        let file = checked(root, relative)?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| io_error("create directory for", &file, error))?;
        }
        fs::write(&file, bytes).map_err(|error| io_error("write", &file, error))?;
    }
    Ok(())
}

fn layout_paths(agent: &AgentLayoutDescriptor) -> AgentInstructionsResult<Vec<String>> {
    agent.validate()?;
    let Some(profile) = &agent.layout_profile else {
        return Ok(Vec::new());
    };
    let mut paths = Vec::new();
    if let Some(main) = &profile.main {
        let relative = main.file.replace('\\', "/");
        if !relative.is_empty() {
            paths.push(relative);
        }
    }
    for slot in [profile.skills.as_ref(), profile.commands.as_ref()]
        .into_iter()
        .flatten()
    {
        let relative = normalize_slot_dir(&slot.dir);
        if !relative.is_empty() {
            paths.push(relative);
        }
    }
    Ok(paths)
}

fn add_path(paths: &mut Vec<String>, seen: &mut HashSet<String>, relative: String) {
    if seen.insert(relative.clone()) {
        paths.push(relative);
    }
}

fn copy_local_files(root: &Path, local: &Snapshot) -> AgentInstructionsResult<()> {
    for (relative, encoded) in local {
        let bytes = BASE64
            .decode(encoded)
            .map_err(|error| AgentInstructionsError::Validation {
                message: format!("Invalid local instruction content for {relative}: {error}"),
            })?;
        let file = checked(root, relative)?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| io_error("create directory for", &file, error))?;
        }
        fs::write(&file, bytes).map_err(|error| io_error("write", &file, error))?;
    }
    Ok(())
}

pub(crate) fn prepare_workspace_overlay(
    project_repo_path: &Path,
    worktree_root: &Path,
    items: &[InstructionExportItem],
    active_agents: &[AgentLayoutDescriptor],
) -> AgentInstructionsResult<bool> {
    for item in items {
        item.validate()?;
    }
    let saved = manifest_path(worktree_root);
    let previous = read_installation(&saved)?;
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for agent in active_agents.iter().filter(|agent| agent.active) {
        for relative in layout_paths(agent)? {
            checked(worktree_root, &relative)?;
            add_path(&mut paths, &mut seen, relative);
        }
    }
    let local = snapshot(project_repo_path, &paths)?;
    if let Some(previous_installation) = &previous {
        for relative in &previous_installation.paths {
            add_path(&mut paths, &mut seen, relative.clone());
        }
        restore(worktree_root, previous_installation)?;
    }
    let installation = Installation {
        paths: paths.clone(),
        original: snapshot(worktree_root, &paths)?,
        installed: None,
    };
    save_installation(&saved, &installation)?;
    let outcome = (|| -> AgentInstructionsResult<bool> {
        copy_local_files(worktree_root, &local)?;
        sync_workspace(worktree_root, items, active_agents)?;
        let installed = snapshot(worktree_root, &paths)?;
        let changed = match previous
            .as_ref()
            .and_then(|previous_installation| previous_installation.installed.as_ref())
        {
            Some(previous_installed) => !same(previous_installed, &installed),
            None => true,
        };
        let updated = Installation {
            paths: paths.clone(),
            original: installation.original.clone(),
            installed: Some(installed),
        };
        save_installation(&saved, &updated)?;
        Ok(changed)
    })();
    match outcome {
        Ok(changed) => Ok(changed),
        Err(error) => {
            let cleanup =
                restore(worktree_root, &installation).and_then(|()| remove_manifest(&saved));
            match cleanup {
                Ok(()) => Err(error),
                Err(cleanup_error) => Err(AgentInstructionsError::Io {
                    message: format!(
                        "{error}; failed to clean up workspace overlay: {cleanup_error}"
                    ),
                }),
            }
        }
    }
}

pub(crate) fn restore_workspace_overlay(worktree_root: &Path) -> AgentInstructionsResult<()> {
    let saved = manifest_path(worktree_root);
    let Some(installation) = read_installation(&saved)? else {
        return Ok(());
    };
    restore(worktree_root, &installation)?;
    remove_manifest(&saved)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_dir_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(target, link).is_ok() {
                return true;
            }
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn checked_rejects_absolute_parent_git_and_empty_paths() {
        let root = tempfile::tempdir().unwrap();
        for relative in [
            "/abs/path",
            "../outside",
            "a/../../outside",
            ".git/config",
            "sub/.GIT/HEAD",
            "./a",
            "a//b",
            "",
            "C:/absolute",
            "/abs/path",
        ] {
            let error = checked(root.path(), relative).unwrap_err();
            assert!(
                matches!(error, AgentInstructionsError::Validation { .. }),
                "path must be rejected: {relative:?} -> {error}"
            );
        }
        for relative in ["AGENTS.md", ".agent/skills", "nested/dir/file.md"] {
            assert!(checked(root.path(), relative).is_ok());
        }
    }

    #[test]
    fn checked_rejects_symlink_components() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = root.path().join(".agent");
        if !create_dir_symlink(outside.path(), &link) {
            return;
        }
        let error = checked(root.path(), ".agent/skills").unwrap_err();
        assert!(
            matches!(error, AgentInstructionsError::Validation { .. }),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains("cannot follow links"));
    }

    #[test]
    fn snapshot_records_files_as_base64_and_ignores_missing_paths() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join(".agent/skills/demo");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("SKILL.md"), "hello").unwrap();
        fs::write(root.path().join("AGENTS.md"), "rules").unwrap();
        let snapshot = snapshot(
            root.path(),
            &[
                ".agent/skills".to_string(),
                "AGENTS.md".to_string(),
                "missing.txt".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(
            snapshot
                .get(".agent/skills/demo/SKILL.md")
                .map(String::as_str),
            Some(BASE64.encode("hello").as_str())
        );
        assert_eq!(
            snapshot.get("AGENTS.md").map(String::as_str),
            Some(BASE64.encode("rules").as_str())
        );
        assert!(same(&snapshot, &snapshot));
        let mut changed = snapshot.clone();
        changed.remove("AGENTS.md");
        assert!(!same(&snapshot, &changed));
    }

    #[test]
    fn restore_detects_external_change_and_writes_manifest_atomically() {
        let temp = tempfile::tempdir().unwrap();
        let worktree = temp.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(worktree.join("AGENTS.md"), "installed").unwrap();
        let saved = manifest_path(&worktree);
        let installation = Installation {
            paths: vec!["AGENTS.md".to_string()],
            original: BTreeMap::from([("AGENTS.md".to_string(), BASE64.encode("original"))]),
            installed: Some(BTreeMap::from([(
                "AGENTS.md".to_string(),
                BASE64.encode("installed"),
            )])),
        };
        save_installation(&saved, &installation).unwrap();
        assert!(saved.exists());
        assert!(!temporary_path(&saved).exists());
        save_installation(&saved, &installation).unwrap();
        assert!(!temporary_path(&saved).exists());

        fs::write(worktree.join("AGENTS.md"), "external edit").unwrap();
        let error = restore_workspace_overlay(&worktree).unwrap_err();
        assert!(
            matches!(error, AgentInstructionsError::Conflict { .. }),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains("outside Plangent"));
        assert_eq!(
            fs::read_to_string(worktree.join("AGENTS.md")).unwrap(),
            "external edit"
        );
        assert!(saved.exists());

        fs::write(worktree.join("AGENTS.md"), "installed").unwrap();
        restore_workspace_overlay(&worktree).unwrap();
        assert_eq!(
            fs::read_to_string(worktree.join("AGENTS.md")).unwrap(),
            "original"
        );
        assert!(!saved.exists());
    }
}
