//! Validation and business rules of group repository links.
//!
//! The service owns every check of `group_repo_links`: the group must exist,
//! both endpoints must be projects of that same group, the directed pair must
//! be unique and `copy_files` may only contain relative paths without `..` or
//! `.git` components. SQL stays in the repository; all writes run strictly on
//! the supplied transaction so Level 3 workflows can compose them inside one
//! `BEGIN IMMEDIATE` transaction.

use plangent_platform::db::sqlite::SqliteTransaction;
use uuid::Uuid;

use crate::models::{
    GroupRepoLink, GroupRepoLinkCopyRule, GroupRepoLinkInput, GroupRepoLinkPatch, Project,
    ProjectError, ProjectKind, ProjectsResult,
};
use crate::repositories::{NewGroupRepoLink, ProjectsRepository, UpdateGroupRepoLinkRecord};

use super::Context;

struct Lookup<'a, 'tx> {
    repo: &'a dyn ProjectsRepository,
    tx: Option<&'a SqliteTransaction<'tx>>,
}

impl<'a, 'tx> Lookup<'a, 'tx> {
    fn direct(repo: &'a dyn ProjectsRepository) -> Self {
        Self { repo, tx: None }
    }

    fn in_tx(repo: &'a dyn ProjectsRepository, tx: &'a SqliteTransaction<'tx>) -> Self {
        Self { repo, tx: Some(tx) }
    }

    fn project(&self, id: &str) -> ProjectsResult<Option<Project>> {
        match self.tx {
            Some(tx) => self.repo.get_in_tx(tx, id),
            None => self.repo.get(id),
        }
    }

    fn links(&self, group_id: &str) -> ProjectsResult<Vec<GroupRepoLink>> {
        match self.tx {
            Some(tx) => self.repo.list_group_repo_links_in_tx(tx, group_id),
            None => self.repo.list_group_repo_links(group_id),
        }
    }

    fn link(&self, id: &str) -> ProjectsResult<Option<GroupRepoLink>> {
        match self.tx {
            Some(tx) => self.repo.get_group_repo_link_in_tx(tx, id),
            None => self.repo.get_group_repo_link(id),
        }
    }
}

fn validate_project_id(value: &str, field: &str) -> ProjectsResult<()> {
    if value.trim().is_empty() {
        return Err(ProjectError::validation(format!("{field} is required")));
    }
    Ok(())
}

fn validate_position(position: i64) -> ProjectsResult<()> {
    if position < 0 {
        return Err(ProjectError::validation(
            "position must be a non-negative integer",
        ));
    }
    Ok(())
}

fn validate_copy_path(value: &str, field: &str) -> ProjectsResult<()> {
    if value.trim().is_empty() {
        return Err(ProjectError::validation(format!(
            "{field} must be a non-empty path"
        )));
    }
    if value.contains('\0') {
        return Err(ProjectError::validation(format!("{field} is invalid")));
    }
    let normalized = value.replace('\\', "/");
    let bytes = normalized.as_bytes();
    let windows_absolute = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if normalized.starts_with('/') || windows_absolute {
        return Err(ProjectError::validation(format!(
            "{field} must be a relative path"
        )));
    }
    for segment in normalized.split('/') {
        if segment == ".." {
            return Err(ProjectError::validation(format!(
                "{field} must not contain .."
            )));
        }
        if segment.eq_ignore_ascii_case(".git") {
            return Err(ProjectError::validation(format!(
                "{field} must not point to .git"
            )));
        }
    }
    Ok(())
}

fn validate_copy_files(rules: &[GroupRepoLinkCopyRule]) -> ProjectsResult<()> {
    for (index, rule) in rules.iter().enumerate() {
        validate_copy_path(&rule.from, &format!("copy_files[{index}].from"))?;
        validate_copy_path(&rule.to, &format!("copy_files[{index}].to"))?;
    }
    Ok(())
}

fn validate_input(input: &GroupRepoLinkInput) -> ProjectsResult<()> {
    validate_project_id(&input.upstream_project_id, "upstream_project_id")?;
    validate_project_id(&input.target_project_id, "target_project_id")?;
    if let Some(position) = input.position {
        validate_position(position)?;
    }
    validate_copy_files(&input.copy_files)
}

fn require_group(lookup: &Lookup<'_, '_>, group_id: &str) -> ProjectsResult<Project> {
    let group = lookup
        .project(group_id)?
        .filter(|project| project.kind == ProjectKind::Group);
    group.ok_or_else(|| ProjectError::not_found("Group not found"))
}

fn require_group_project(
    lookup: &Lookup<'_, '_>,
    group_id: &str,
    project_id: &str,
    field: &str,
) -> ProjectsResult<()> {
    let valid = lookup.project(project_id)?.is_some_and(|project| {
        project.kind == ProjectKind::Project && project.group_id.as_deref() == Some(group_id)
    });
    if !valid {
        return Err(ProjectError::validation(format!(
            "{field} must reference a project of the group"
        )));
    }
    Ok(())
}

fn assert_endpoints_valid(
    lookup: &Lookup<'_, '_>,
    group_id: &str,
    upstream_id: &str,
    target_id: &str,
    exclude_id: Option<&str>,
) -> ProjectsResult<()> {
    if upstream_id == target_id {
        return Err(ProjectError::validation(
            "upstream_project_id and target_project_id must be different",
        ));
    }
    require_group_project(lookup, group_id, upstream_id, "upstream_project_id")?;
    require_group_project(lookup, group_id, target_id, "target_project_id")?;
    let duplicate = lookup.links(group_id)?.into_iter().any(|link| {
        Some(link.id.as_str()) != exclude_id
            && link.upstream_project_id == upstream_id
            && link.target_project_id == target_id
    });
    if duplicate {
        return Err(ProjectError::Conflict {
            message: "Repo link already exists".to_string(),
        });
    }
    Ok(())
}

fn write_error(error: ProjectError) -> ProjectError {
    if let ProjectError::Internal { message } = &error {
        if message.contains("UNIQUE constraint failed") || message.contains("SQLITE_CONSTRAINT") {
            return ProjectError::Conflict {
                message: "Repo link already exists".to_string(),
            };
        }
    }
    error
}

/// Links of a group ordered by position, creation time and row order.
pub fn list_group_repo_links(
    ctx: &Context<'_>,
    group_id: &str,
) -> ProjectsResult<Vec<GroupRepoLink>> {
    let lookup = Lookup::direct(ctx.repo);
    require_group(&lookup, group_id)?;
    ctx.repo.list_group_repo_links(group_id)
}

/// Links of a group read inside an active transaction.
pub(crate) fn list_group_repo_links_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
) -> ProjectsResult<Vec<GroupRepoLink>> {
    let lookup = Lookup::in_tx(ctx.repo, tx);
    require_group(&lookup, group_id)?;
    ctx.repo.list_group_repo_links_in_tx(tx, group_id)
}

/// One link by identifier; `None` when it does not exist.
pub fn get_group_repo_link(
    ctx: &Context<'_>,
    link_id: &str,
) -> ProjectsResult<Option<GroupRepoLink>> {
    ctx.repo.get_group_repo_link(link_id)
}

fn create_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    input: &GroupRepoLinkInput,
) -> ProjectsResult<GroupRepoLink> {
    let lookup = Lookup::in_tx(ctx.repo, tx);
    require_group(&lookup, group_id)?;
    validate_input(input)?;
    assert_endpoints_valid(
        &lookup,
        group_id,
        &input.upstream_project_id,
        &input.target_project_id,
        None,
    )?;
    let record = NewGroupRepoLink {
        id: Uuid::new_v4().to_string(),
        group_id: group_id.to_string(),
        upstream_project_id: input.upstream_project_id.clone(),
        target_project_id: input.target_project_id.clone(),
        position: input.position,
        copy_files: input.copy_files.clone(),
        after_complete: input.after_complete.clone(),
        before_start: input.before_start.clone(),
        before_finish: input.before_finish.clone(),
    };
    ctx.repo
        .insert_group_repo_link_in_tx(tx, &record)
        .map_err(write_error)
}

/// Creates a link between two projects of the group.
pub fn create_group_repo_link(
    ctx: &Context<'_>,
    group_id: &str,
    input: &GroupRepoLinkInput,
) -> ProjectsResult<GroupRepoLink> {
    let mut created = None;
    ctx.repo.with_write_transaction(&mut |tx| {
        created = Some(create_in_tx(ctx, tx, group_id, input)?);
        Ok(())
    })?;
    created.ok_or_else(|| ProjectError::internal("created repo link disappeared"))
}

/// Creates a link inside an already open transaction.
pub(crate) fn create_group_repo_link_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    input: &GroupRepoLinkInput,
) -> ProjectsResult<GroupRepoLink> {
    create_in_tx(ctx, tx, group_id, input)
}

fn update_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    link_id: &str,
    patch: &GroupRepoLinkPatch,
) -> ProjectsResult<GroupRepoLink> {
    let lookup = Lookup::in_tx(ctx.repo, tx);
    require_group(&lookup, group_id)?;
    let existing = lookup
        .link(link_id)?
        .filter(|link| link.group_id == group_id)
        .ok_or_else(|| ProjectError::not_found("Repo link not found"))?;

    let upstream_id = match &patch.upstream_project_id {
        Some(value) => {
            validate_project_id(value, "upstream_project_id")?;
            value.clone()
        }
        None => existing.upstream_project_id.clone(),
    };
    let target_id = match &patch.target_project_id {
        Some(value) => {
            validate_project_id(value, "target_project_id")?;
            value.clone()
        }
        None => existing.target_project_id.clone(),
    };
    if let Some(position) = patch.position {
        validate_position(position)?;
    }
    let copy_files = patch
        .copy_files
        .clone()
        .unwrap_or_else(|| existing.copy_files.clone());
    validate_copy_files(&copy_files)?;
    let after_complete = patch
        .after_complete
        .clone()
        .unwrap_or_else(|| existing.after_complete.clone());
    let before_start = patch
        .before_start
        .clone()
        .unwrap_or_else(|| existing.before_start.clone());
    let before_finish = patch
        .before_finish
        .clone()
        .unwrap_or_else(|| existing.before_finish.clone());

    assert_endpoints_valid(&lookup, group_id, &upstream_id, &target_id, Some(link_id))?;
    let record = UpdateGroupRepoLinkRecord {
        upstream_project_id: upstream_id,
        target_project_id: target_id,
        position: patch.position.unwrap_or(existing.position),
        copy_files,
        after_complete,
        before_start,
        before_finish,
    };
    let updated = ctx
        .repo
        .update_group_repo_link_in_tx(tx, link_id, &record)
        .map_err(write_error)?;
    updated.ok_or_else(|| ProjectError::not_found("Repo link not found"))
}

/// Applies a partial update to a link of the group.
pub fn update_group_repo_link(
    ctx: &Context<'_>,
    group_id: &str,
    link_id: &str,
    patch: &GroupRepoLinkPatch,
) -> ProjectsResult<GroupRepoLink> {
    let mut updated = None;
    ctx.repo.with_write_transaction(&mut |tx| {
        updated = Some(update_in_tx(ctx, tx, group_id, link_id, patch)?);
        Ok(())
    })?;
    updated.ok_or_else(|| ProjectError::internal("updated repo link disappeared"))
}

/// Applies a partial update to a link inside an already open transaction.
pub(crate) fn update_group_repo_link_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    link_id: &str,
    patch: &GroupRepoLinkPatch,
) -> ProjectsResult<GroupRepoLink> {
    update_in_tx(ctx, tx, group_id, link_id, patch)
}

fn delete_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    link_id: &str,
) -> ProjectsResult<()> {
    let lookup = Lookup::in_tx(ctx.repo, tx);
    require_group(&lookup, group_id)?;
    let existing = lookup
        .link(link_id)?
        .filter(|link| link.group_id == group_id)
        .ok_or_else(|| ProjectError::not_found("Repo link not found"))?;
    let deleted = ctx.repo.delete_group_repo_link_in_tx(tx, &existing.id)?;
    if !deleted {
        return Err(ProjectError::not_found("Repo link not found"));
    }
    Ok(())
}

/// Deletes a link of the group.
pub fn delete_group_repo_link(
    ctx: &Context<'_>,
    group_id: &str,
    link_id: &str,
) -> ProjectsResult<()> {
    ctx.repo
        .with_write_transaction(&mut |tx| delete_in_tx(ctx, tx, group_id, link_id))
}

/// Deletes a link inside an already open transaction.
pub(crate) fn delete_group_repo_link_in_tx(
    ctx: &Context<'_>,
    tx: &SqliteTransaction<'_>,
    group_id: &str,
    link_id: &str,
) -> ProjectsResult<()> {
    delete_in_tx(ctx, tx, group_id, link_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_paths_accept_relative_paths_and_globs() {
        for path in [
            "src",
            "contracts/**",
            "a/b/c.txt",
            r"dir\file.txt",
            ".a/.gitignore",
        ] {
            validate_copy_path(path, "copy_files[0].from").expect(path);
        }
    }

    #[test]
    fn copy_paths_reject_absolute_traversal_null_and_git() {
        for path in [
            "",
            "  ",
            "/etc/passwd",
            "C:\\secret",
            "c:/secret",
            "a/../b",
            "..",
            ".git",
            "x/.GIT/config",
            "bad\0name",
        ] {
            let error = validate_copy_path(path, "copy_files[0].from").unwrap_err();
            assert_eq!(error.code(), "validation", "{path:?}");
        }
    }

    #[test]
    fn positions_must_be_non_negative() {
        validate_position(0).unwrap();
        validate_position(42).unwrap();
        assert_eq!(validate_position(-1).unwrap_err().code(), "validation");
    }
}
