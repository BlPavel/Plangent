//! Two-level Assistant knowledge base stored in `help/`.
//!
//! The index (`help/index.json`), compact overview map (`help/overview.md`)
//! and thematic Markdown files are read from the configured directory. Topics
//! are resolved by exact `slug` from the index and every file path is checked
//! lexically and physically to prevent path traversal and symlink escapes.

use std::fs;
use std::path::{Component, Path, PathBuf};

use plangent_utils::paths::resolve_contained_path;
use serde::Deserialize;

use crate::models::{AssistantError, AssistantResult, HelpTopicDocument, HelpTopicSummary};

#[derive(Debug, Clone, Deserialize)]
struct RawTopic {
    slug: String,
    title: String,
    file: String,
    summary: String,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawIndex {
    #[allow(dead_code)]
    #[serde(default)]
    version: u32,
    overview: String,
    #[serde(default)]
    topics: Vec<RawTopic>,
}

#[derive(Debug, Clone)]
struct HelpIndex {
    overview: String,
    topics: Vec<RawTopic>,
}

fn validate_slug(slug: &str) -> AssistantResult<()> {
    let valid = !slug.is_empty()
        && slug
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if valid {
        Ok(())
    } else {
        Err(AssistantError::validation("Invalid help topic"))
    }
}

fn validate_file_name(file: &str) -> AssistantResult<()> {
    if file.is_empty() || file.contains('\0') || file.contains('/') || file.contains('\\') {
        return Err(AssistantError::validation("Invalid help file path"));
    }
    let path = Path::new(file);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) if file != "." && file != ".." => Ok(()),
        _ => Err(AssistantError::validation("Invalid help file path")),
    }
}

fn read_safe_file(help_dir: &Path, file: &str) -> AssistantResult<String> {
    validate_file_name(file)?;
    let root = fs::canonicalize(help_dir).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => AssistantError::not_found("Help directory not found"),
        _ => AssistantError::internal(error.to_string()),
    })?;
    let resolved = resolve_contained_path(&root, file).map_err(|error| match error {
        plangent_utils::paths::PathError::InvalidPath { .. } => {
            AssistantError::validation("Help file is outside the help directory")
        }
        plangent_utils::paths::PathError::NotFound { .. } => {
            AssistantError::not_found("Help file not found")
        }
        plangent_utils::paths::PathError::PermissionDenied { .. } => {
            AssistantError::forbidden(error.to_string())
        }
        plangent_utils::paths::PathError::Io { .. } => AssistantError::internal(error.to_string()),
    })?;
    fs::read_to_string(&resolved.full).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => AssistantError::not_found("Help file not found"),
        _ => AssistantError::internal(error.to_string()),
    })
}

fn load_index(help_dir: &Path) -> AssistantResult<HelpIndex> {
    let raw = read_safe_file(help_dir, "index.json")?;
    let parsed: RawIndex = serde_json::from_str(&raw)
        .map_err(|error| AssistantError::internal(format!("Invalid help index: {error}")))?;
    validate_file_name(&parsed.overview)?;
    for topic in &parsed.topics {
        validate_slug(&topic.slug)?;
        validate_file_name(&topic.file)?;
    }
    Ok(HelpIndex {
        overview: parsed.overview,
        topics: parsed.topics,
    })
}

/// Lists topic summaries from `help/index.json`.
pub fn list_topics(help_dir: &Path) -> AssistantResult<Vec<HelpTopicSummary>> {
    let index = load_index(help_dir)?;
    Ok(index
        .topics
        .into_iter()
        .map(|topic| HelpTopicSummary {
            slug: topic.slug,
            title: topic.title,
            summary: topic.summary,
            keywords: topic.keywords,
        })
        .collect())
}

/// Reads one topic by exact slug from `help/index.json`.
pub fn read_topic(help_dir: &Path, slug: &str) -> AssistantResult<HelpTopicDocument> {
    validate_slug(slug)?;
    let index = load_index(help_dir)?;
    let topic = index
        .topics
        .into_iter()
        .find(|topic| topic.slug == slug)
        .ok_or_else(|| AssistantError::not_found("Help topic not found"))?;
    let content = read_safe_file(help_dir, &topic.file)?;
    Ok(HelpTopicDocument {
        slug: topic.slug,
        title: topic.title,
        summary: topic.summary,
        keywords: topic.keywords,
        content,
    })
}

/// Reads the compact overview map (`help/overview.md` via the index).
pub fn overview_text(help_dir: &Path) -> AssistantResult<String> {
    let index = load_index(help_dir)?;
    read_safe_file(help_dir, &index.overview)
}

/// Reads the raw `help/index.json` for the session-start briefing.
pub fn index_json(help_dir: &Path) -> AssistantResult<String> {
    let _ = load_index(help_dir)?;
    read_safe_file(help_dir, "index.json")
}

/// Path helper used by tests and briefing assembly.
pub fn help_file_path(help_dir: &Path, file: &str) -> AssistantResult<PathBuf> {
    validate_file_name(file)?;
    Ok(help_dir.join(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_help(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        for (name, content) in files {
            fs::write(dir.path().join(name), content).expect("write help file");
        }
        dir
    }

    #[test]
    fn loads_topics_and_rejects_path_traversal_in_slugs() {
        let dir = write_help(&[
            (
                "index.json",
                r#"{
                  "version": 1,
                  "overview": "overview.md",
                  "topics": [
                    {"slug":"overview","title":"Overview","file":"overview.md","summary":"Map","keywords":["map"]},
                    {"slug":"settings-reference","title":"Settings","file":"settings.md","summary":"All","keywords":[]}
                  ]
                }"#,
            ),
            ("overview.md", "# Overview"),
            ("settings.md", "# Settings"),
        ]);
        let topics = list_topics(dir.path()).unwrap();
        assert_eq!(topics.len(), 2);
        assert_eq!(topics[1].slug, "settings-reference");
        assert_eq!(overview_text(dir.path()).unwrap(), "# Overview");
        let doc = read_topic(dir.path(), "settings-reference").unwrap();
        assert_eq!(doc.content, "# Settings");
        assert!(matches!(
            read_topic(dir.path(), "../overview.md").unwrap_err(),
            AssistantError::Validation { .. }
        ));
        assert!(matches!(
            read_topic(dir.path(), "..\\overview").unwrap_err(),
            AssistantError::Validation { .. }
        ));
        assert!(matches!(
            read_topic(dir.path(), "missing").unwrap_err(),
            AssistantError::NotFound { .. }
        ));
    }

    #[test]
    fn rejects_index_files_outside_the_help_directory() {
        let outside = write_help(&[("secret.md", "secret")]);
        let dir = write_help(&[(
            "index.json",
            r#"{
              "overview": "overview.md",
              "topics": [
                {"slug":"escape","title":"Escape","file":"../secret.md","summary":"","keywords":[]}
              ]
            }"#,
        )]);
        let _ = outside;
        let error = read_topic(dir.path(), "escape").unwrap_err();
        assert_eq!(error.code(), "validation");
        assert!(matches!(error, AssistantError::Validation { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape_from_help_directory() {
        let outside = write_help(&[("secret.md", "secret")]);
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("index.json"),
            r#"{
              "overview": "overview.md",
              "topics": [
                {"slug":"escape","title":"Escape","file":"linked.md","summary":"","keywords":[]}
              ]
            }"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.md"),
            dir.path().join("linked.md"),
        )
        .unwrap();
        let error = read_topic(dir.path(), "escape").unwrap_err();
        assert_eq!(error.code(), "validation");
    }
}
