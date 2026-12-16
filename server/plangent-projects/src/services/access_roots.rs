//! Folder access rules for agents and explicit `@key` references.
//!
//! An agent of a project may write only to the project folder; an agent of a
//! group may write to the group folder and all member project folders.
//! Reference sources are read-only everywhere. Only explicitly mentioned
//! `@keys` enter the prompt: mere membership in a group never shares context.

use std::sync::OnceLock;

use regex::Regex;

use crate::models::{Project, ProjectKind, ProjectsResult};

use super::Context;

/// Folders an agent of this project/group may change; the group's projects
/// are its working set.
pub fn writable_roots(ctx: &Context<'_>, project: &Project) -> ProjectsResult<Vec<String>> {
    if project.kind != ProjectKind::Group {
        return Ok(vec![project.repo_path.clone()]);
    }
    let mut roots = vec![project.repo_path.clone()];
    for member in ctx.repo.group_members(&project.id)? {
        roots.push(member.repo_path);
    }
    Ok(roots)
}

/// Source folders: agents only read them, so edits there are refused.
pub fn read_only_roots(ctx: &Context<'_>) -> ProjectsResult<Vec<String>> {
    Ok(ctx
        .repo
        .list(Some(ProjectKind::Source))?
        .into_iter()
        .map(|source| source.repo_path)
        .collect())
}

/// Only explicitly requested `@keys` enter the prompt; sharing alone does not
/// add context.
pub fn mentioned_references(
    ctx: &Context<'_>,
    project: &Project,
    text: &str,
) -> ProjectsResult<String> {
    let keys = mentioned_keys(text);
    if keys.is_empty() {
        return Ok(String::new());
    }
    let selected: Vec<Project> = ctx
        .repo
        .list(None)?
        .into_iter()
        .filter(|candidate| {
            candidate.id != project.id
                && candidate.kind != ProjectKind::Group
                && candidate
                    .key
                    .as_deref()
                    .map(str::to_lowercase)
                    .is_some_and(|key| keys.iter().any(|wanted| wanted == &key))
        })
        .collect();
    if selected.is_empty() {
        return Ok(String::new());
    }
    let mut lines = vec![
        "[Plangent] The developer explicitly mentioned these external references. \
         They are read-only; the current working directory is unchanged."
            .to_string(),
    ];
    for reference in selected {
        let key = reference.key.as_deref().unwrap_or_default();
        let mut line = format!("- @{} ({}): {}", key, reference.name, reference.repo_path);
        if !reference.description.is_empty() {
            line.push_str(&format!(" — {}", reference.description));
        }
        lines.push(line);
    }
    Ok(lines.join("\n"))
}

/// Extracts lowercased `@key` mentions in document order.
fn mentioned_keys(text: &str) -> Vec<String> {
    static MENTION: OnceLock<Regex> = OnceLock::new();
    let pattern = MENTION.get_or_init(|| {
        Regex::new(r"(?i)(?:^|\s)@([a-z0-9][a-z0-9._-]*)").expect("valid mention pattern")
    });
    let mut keys = Vec::new();
    for captures in pattern.captures_iter(text) {
        let Some(matched) = captures.get(1) else {
            continue;
        };
        let rest = &text[matched.end()..];
        let allowed_delimiter = match rest.chars().next() {
            None => true,
            Some(ch) => matches!(ch, '/' | ',' | ';' | ':' | '!' | '?') || ch.is_whitespace(),
        };
        if !allowed_delimiter {
            continue;
        }
        let key = matched.as_str().to_lowercase();
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestEnv;
    use serde_json::json;

    #[test]
    fn project_writer_is_its_own_folder_and_group_writer_covers_members() {
        let env = TestEnv::new();
        let group = env
            .projects
            .create_project(&json!({ "kind": "group", "name": "Orders" }), &env.docs)
            .unwrap();
        let first = env
            .projects
            .create_project(
                &json!({
                    "name": "Profile",
                    "group_id": group.id,
                    "repo_path": env.folder("profile"),
                }),
                &env.docs,
            )
            .unwrap();
        let second = env
            .projects
            .create_project(
                &json!({
                    "name": "Storefront",
                    "group_id": group.id,
                    "repo_path": env.folder("storefront"),
                }),
                &env.docs,
            )
            .unwrap();
        assert_eq!(
            env.projects.writable_roots(&first).unwrap(),
            vec![first.repo_path.clone()]
        );
        let mut group_roots = env.projects.writable_roots(&group).unwrap();
        let expected = vec![
            group.repo_path.clone(),
            first.repo_path.clone(),
            second.repo_path.clone(),
        ];
        assert_eq!(group_roots.len(), expected.len());
        for root in &expected {
            assert!(group_roots.contains(root), "missing root {root}");
        }
        group_roots.sort();
        let mut expected_sorted = expected;
        expected_sorted.sort();
        assert_eq!(group_roots, expected_sorted);
    }

    #[test]
    fn read_only_roots_are_exactly_the_sources() {
        let env = TestEnv::new();
        let source = env
            .projects
            .create_project(
                &json!({
                    "kind": "source",
                    "name": "Docs",
                    "repo_path": env.folder("docs"),
                }),
                &env.docs,
            )
            .unwrap();
        env.projects
            .create_project(
                &json!({ "name": "Project", "repo_path": env.folder("project") }),
                &env.docs,
            )
            .unwrap();
        assert_eq!(
            env.projects.read_only_roots().unwrap(),
            vec![source.repo_path.clone()]
        );
    }

    #[test]
    fn readable_root_empty_without_sources() {
        let env = TestEnv::new();
        assert!(env.projects.read_only_roots().unwrap().is_empty());
    }

    #[test]
    fn mentions_include_external_projects_and_sources_but_not_self_or_groups() {
        let env = TestEnv::new();
        let current = env
            .projects
            .create_project(
                &json!({ "name": "Current", "repo_path": env.folder("current") }),
                &env.docs,
            )
            .unwrap();
        let other = env
            .projects
            .create_project(
                &json!({
                    "name": "Orders",
                    "repo_path": env.folder("orders"),
                    "description": "Order storage",
                }),
                &env.docs,
            )
            .unwrap();
        let source = env
            .projects
            .create_project(
                &json!({
                    "kind": "source",
                    "name": "Reference",
                    "repo_path": env.folder("reference"),
                }),
                &env.docs,
            )
            .unwrap();
        env.projects
            .create_project(&json!({ "kind": "group", "name": "Group" }), &env.docs)
            .unwrap();

        let text =
            "Look at @orders/README.md and @reference, then @current and @group and @unknown.";
        let block = env.projects.mentioned_references(&current, text).unwrap();
        let lines: Vec<&str> = block.lines().collect();
        assert_eq!(
            lines[0],
            "[Plangent] The developer explicitly mentioned these external references. \
             They are read-only; the current working directory is unchanged."
        );
        assert!(block.contains(&format!(
            "- @orders (Orders): {} — Order storage",
            other.repo_path
        )));
        assert!(block.contains(&format!("- @reference (Reference): {}", source.repo_path)));
        assert!(!block.contains("@current"));
        assert!(!block.contains("@group"));
        assert!(!block.contains("@unknown"));
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn mentions_return_empty_string_without_matches() {
        let env = TestEnv::new();
        let current = env
            .projects
            .create_project(
                &json!({ "name": "Current", "repo_path": env.folder("current") }),
                &env.docs,
            )
            .unwrap();
        assert_eq!(
            env.projects
                .mentioned_references(&current, "nothing mentioned")
                .unwrap(),
            ""
        );
        assert_eq!(
            env.projects
                .mentioned_references(&current, "mail admin@example.com")
                .unwrap(),
            ""
        );
    }

    #[test]
    fn mentions_are_case_insensitive_and_require_a_delimiter_after_the_key() {
        let env = TestEnv::new();
        let current = env
            .projects
            .create_project(
                &json!({ "name": "Current", "repo_path": env.folder("current") }),
                &env.docs,
            )
            .unwrap();
        env.projects
            .create_project(
                &json!({
                    "name": "Orders",
                    "repo_path": env.folder("orders"),
                    "description": "Order storage",
                }),
                &env.docs,
            )
            .unwrap();
        let upper = env
            .projects
            .mentioned_references(&current, "See @ORDERS")
            .unwrap();
        assert!(upper.contains("- @orders (Orders)"));
        assert_eq!(
            env.projects
                .mentioned_references(&current, "See @orders(other)")
                .unwrap(),
            ""
        );
        let bracketed = env
            .projects
            .mentioned_references(&current, "See @orders?")
            .unwrap();
        assert!(bracketed.contains("- @orders (Orders)"));
    }

    #[test]
    fn extraction_returns_unique_lowercased_keys_in_order() {
        assert_eq!(
            mentioned_keys("@alpha @Beta/readme @alpha; @gamma!"),
            vec!["alpha", "beta", "gamma"]
        );
        assert!(mentioned_keys("no mentions").is_empty());
    }
}
