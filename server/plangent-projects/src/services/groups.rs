//! Service folder of a group and its generated `README.md`.
//!
//! A group is not a code folder: its projects live anywhere on disk, so the
//! agent starts in `DATA_DIR/groups/<id>` and the README lists where the
//! member projects are. Origins are read from Git by [`sync_group_readme`];
//! the structural write inside create/update/delete stays synchronous and
//! uses no origins.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::models::{ProjectError, ProjectKind, ProjectsResult};

use super::projects::public_url;
use super::Context;

/// Folder of a group: `DATA_DIR/groups/<id>`.
pub fn group_folder(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("groups").join(id)
}

/// Writes the group README without member origins.
pub fn write_group_readme(ctx: &Context<'_>, group_id: &str) -> ProjectsResult<()> {
    write_group_readme_with_origins(ctx, group_id, &HashMap::new())
}

/// Reads member origins through Git and writes the complete group README.
pub async fn sync_group_readme(ctx: &Context<'_>, group_id: &str) -> ProjectsResult<()> {
    let Some(group) = ctx.repo.get(group_id)? else {
        return Ok(());
    };
    if group.kind != ProjectKind::Group {
        return Ok(());
    }
    let members = ctx.repo.group_members(group_id)?;
    let mut origins = HashMap::new();
    for member in members {
        let origin = match ctx.git.origin(Path::new(&member.repo_path)).await {
            Ok(Some(raw)) if !raw.is_empty() => public_url(ctx, &raw),
            _ => String::new(),
        };
        origins.insert(member.id, origin);
    }
    write_group_readme_with_origins(ctx, group_id, &origins)
}

fn write_group_readme_with_origins(
    ctx: &Context<'_>,
    group_id: &str,
    origins: &HashMap<String, String>,
) -> ProjectsResult<()> {
    let Some(group) = ctx.repo.get(group_id)? else {
        return Ok(());
    };
    if group.kind != ProjectKind::Group {
        return Ok(());
    }
    let folder = PathBuf::from(&group.repo_path);
    if group.repo_path.is_empty() {
        return Err(ProjectError::internal("group has no folder"));
    }
    fs::create_dir_all(&folder)?;
    let members = ctx.repo.group_members(group_id)?;
    let mut lines = vec![format!("# {}", group.name), String::new()];
    if !group.description.is_empty() {
        lines.push(group.description.clone());
        lines.push(String::new());
    }
    lines.push(
        "Это рабочая папка группы проектов Plangent. Сами проекты лежат в других местах:".into(),
    );
    lines.push(String::new());
    if members.is_empty() {
        lines.push("- (в группе пока нет проектов)".into());
    } else {
        for member in &members {
            let mut line = format!(
                "- **{}** (`@{}`): `{}`",
                member.name,
                member.key.as_deref().unwrap_or_default(),
                member.repo_path
            );
            if let Some(origin) = origins.get(&member.id).filter(|value| !value.is_empty()) {
                line.push_str(&format!(", origin: `{origin}`"));
            }
            if !member.description.is_empty() {
                line.push_str(&format!(" — {}", member.description));
            }
            lines.push(line);
        }
    }
    lines.push(String::new());
    lines.push(
        "Изменения вносите в папках проектов выше. Читайте только то, что нужно для задачи.".into(),
    );
    lines.push(String::new());
    fs::write(folder.join("README.md"), lines.join("\n"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Project;
    use crate::test_support::{git_remote, TestEnv};
    use serde_json::json;

    fn group_via(env: &TestEnv, name: &str) -> Project {
        env.projects
            .create_project(&json!({ "kind": "group", "name": name }), &env.docs)
            .expect("create group")
    }

    #[test]
    fn group_folder_uses_the_data_directory() {
        let data = Path::new("DATA");
        assert_eq!(group_folder(data, "abc"), data.join("groups").join("abc"));
    }

    #[test]
    fn empty_group_readme_has_the_placeholder_line() {
        let env = TestEnv::new();
        let group = group_via(&env, "Orders");
        let readme =
            fs::read_to_string(Path::new(&group.repo_path).join("README.md")).expect("README");
        assert!(readme.starts_with("# Orders\n\n"));
        assert!(readme.contains(
            "Это рабочая папка группы проектов Plangent. Сами проекты лежат в других местах:\n\n"
        ));
        assert!(readme.contains("- (в группе пока нет проектов)\n\n"));
        assert!(readme.ends_with(
            "Изменения вносите в папках проектов выше. Читайте только то, что нужно для задачи.\n"
        ));
    }

    #[test]
    fn readme_lists_members_with_key_path_and_description() {
        let env = TestEnv::new();
        let group = group_via(&env, "Orders");
        env.projects
            .create_project(
                &json!({
                    "name": "Profile",
                    "group_id": group.id,
                    "repo_path": env.folder("profile"),
                    "description": "Личный кабинет",
                }),
                &env.docs,
            )
            .expect("member");
        let readme =
            fs::read_to_string(Path::new(&group.repo_path).join("README.md")).expect("README");
        assert!(readme.contains("- **Profile** (`@profile`): `"));
        assert!(readme.contains("` — Личный кабинет"));
    }

    #[test]
    fn description_is_rendered_after_the_header() {
        let env = TestEnv::new();
        let group = env
            .projects
            .create_project(
                &json!({ "kind": "group", "name": "Orders", "description": "Service group" }),
                &env.docs,
            )
            .unwrap();
        let readme = fs::read_to_string(Path::new(&group.repo_path).join("README.md")).unwrap();
        assert!(readme.starts_with("# Orders\n\nService group\n\nЭто рабочая папка"));
    }

    #[test]
    fn renaming_a_group_refreshes_the_readme() {
        let env = TestEnv::new();
        let group = group_via(&env, "Old");
        env.projects
            .update_project(
                &group.id,
                &json!({ "name": "New", "description": "Desc" }),
                &env.docs,
            )
            .expect("update");
        let readme = fs::read_to_string(Path::new(&group.repo_path).join("README.md")).unwrap();
        assert!(readme.starts_with("# New\n\nDesc\n\n"));
    }

    #[tokio::test]
    async fn sync_group_readme_reads_origins_from_git() {
        let env = TestEnv::new();
        let group = group_via(&env, "Orders");
        let member = env
            .projects
            .create_project(
                &json!({
                    "name": "Member",
                    "group_id": group.id,
                    "repo_path": env.folder("member"),
                }),
                &env.docs,
            )
            .unwrap();
        env.git.set_origin(
            Path::new(&member.repo_path),
            Some("https://user:secret@example.com/team/member.git"),
        );
        env.git.register(
            "https://user:secret@example.com/team/member.git",
            git_remote(
                "https://example.com/team/member.git",
                "example.com",
                "team/member",
            ),
        );
        env.projects
            .sync_group_readme(&group.id)
            .await
            .expect("sync readme");
        let readme = fs::read_to_string(Path::new(&group.repo_path).join("README.md")).unwrap();
        assert!(readme.contains(", origin: `https://example.com/team/member.git`"));
        assert!(!readme.contains("secret"));
    }

    #[tokio::test]
    async fn sync_group_readme_is_a_noop_for_missing_or_non_groups() {
        let env = TestEnv::new();
        env.projects
            .sync_group_readme("missing")
            .await
            .expect("missing group");
        let project = env
            .projects
            .create_project(
                &json!({ "name": "Project", "repo_path": env.folder("project") }),
                &env.docs,
            )
            .unwrap();
        env.projects
            .sync_group_readme(&project.id)
            .await
            .expect("project is not a group");
    }

    #[tokio::test]
    async fn sync_group_readme_keeps_members_without_origin() {
        let env = TestEnv::new();
        let group = group_via(&env, "Orders");
        env.projects
            .create_project(
                &json!({
                    "name": "Member",
                    "group_id": group.id,
                    "repo_path": env.folder("member"),
                }),
                &env.docs,
            )
            .unwrap();
        env.projects.sync_group_readme(&group.id).await.unwrap();
        let readme = fs::read_to_string(Path::new(&group.repo_path).join("README.md")).unwrap();
        assert!(readme.contains("- **Member** (`@member`): `"));
        assert!(!readme.contains("origin:"));
    }
}
