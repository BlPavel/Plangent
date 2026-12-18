//! Path normalization, workspace glob matching, substring and regex matching
//! for user restriction rules.

use std::fs;
use std::path::{Component, Path, PathBuf};

use globset::GlobBuilder;
use plangent_utils::os::HostOs;
use plangent_utils::paths::to_host_path;
use plangent_utils::regex::{compile_user_pattern, PatternFlags};

use crate::models::{RestrictionKind, RestrictionMatchMode, RestrictionRule};

/// Resolves `raw` against `base` (or keeps an absolute path) and removes `.`
/// and `..` components lexically.
pub fn resolve_path(base: &Path, raw: &str) -> PathBuf {
    let raw_path = Path::new(raw);
    let joined = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        base.join(raw_path)
    };
    normalize_lexically(&joined)
}

/// Removes `.` and resolves `..` without touching the filesystem.
pub fn normalize_lexically(path: &Path) -> PathBuf {
    let path = to_host_path(path);
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn absolute_normalized(path: &Path) -> PathBuf {
    let normalized = normalize_lexically(path);
    if normalized.is_absolute() {
        normalized
    } else {
        match std::env::current_dir() {
            Ok(current) => normalize_lexically(&current.join(normalized)),
            Err(_) => normalized,
        }
    }
}

/// Converts a path to a lexically normalized absolute path.
pub fn absolute_path(path: &Path) -> PathBuf {
    absolute_normalized(path)
}

/// Resolves existing ancestors through `canonicalize` so a new file under an
/// external symlink or junction resolves to its physical location.
pub fn physical_path(path: &Path) -> PathBuf {
    let target = absolute_normalized(path);
    let mut ancestor = target.clone();
    let mut suffix = PathBuf::new();
    loop {
        if ancestor.exists() {
            if let Ok(real) = fs::canonicalize(&ancestor) {
                let real = to_host_path(&real);
                return normalize_lexically(&real.join(&suffix));
            }
            return target;
        }
        let Some(name) = ancestor.file_name() else {
            return target;
        };
        suffix = Path::new(name).join(&suffix);
        let Some(parent) = ancestor.parent() else {
            return target;
        };
        if parent == ancestor {
            return target;
        }
        ancestor = parent.to_path_buf();
    }
}

fn component_eq(left: Component<'_>, right: Component<'_>, case_insensitive: bool) -> bool {
    if case_insensitive {
        left.as_os_str().to_string_lossy().to_lowercase()
            == right.as_os_str().to_string_lossy().to_lowercase()
    } else {
        left.as_os_str() == right.as_os_str()
    }
}

/// Whether `target` lies inside `root` (lexically, case-insensitively on
/// Windows). A relative target is resolved against `root`.
pub fn is_inside(root: &Path, target: &Path) -> bool {
    let root = normalize_lexically(root);
    let target = if target.is_absolute() {
        normalize_lexically(target)
    } else {
        normalize_lexically(&root.join(target))
    };
    let case_insensitive = HostOs::current().is_case_insensitive_paths();
    let root_components: Vec<Component<'_>> = root.components().collect();
    let target_components: Vec<Component<'_>> = target.components().collect();
    if target_components.len() < root_components.len() {
        return false;
    }
    target_components.iter().zip(root_components.iter()).all(
        |(target_component, root_component)| {
            component_eq(*target_component, *root_component, case_insensitive)
        },
    )
}

fn relative_to(target: &Path, base: &Path) -> Option<String> {
    let target = normalize_lexically(target);
    let base = normalize_lexically(base);
    let case_insensitive = HostOs::current().is_case_insensitive_paths();
    let target_components: Vec<Component<'_>> = target.components().collect();
    let base_components: Vec<Component<'_>> = base.components().collect();
    if target_components.len() < base_components.len() {
        return None;
    }
    for (target_component, base_component) in target_components.iter().zip(base_components.iter()) {
        if !component_eq(*target_component, *base_component, case_insensitive) {
            return None;
        }
    }
    let mut parts = Vec::new();
    for component in &target_components[base_components.len()..] {
        match component {
            Component::Normal(name) => parts.push(name.to_string_lossy().replace('\\', "/")),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Whether a path has a protected system segment (`.git`, `.agents`,
/// `.codex`, `.aws`).
pub fn is_protected_path(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('\\', "/");
    text.split('/').any(|segment| {
        matches!(
            segment.to_lowercase().as_str(),
            ".git" | ".agents" | ".codex" | ".aws"
        )
    })
}

/// Whether a path has a segment that even plain read-only shell commands must
/// not read directly (`.git` metadata and `.aws` credentials). `.agents` and
/// `.codex` stay readable so agents can load exported skills and instructions
/// via shell read utilities, matching native file reads.
pub fn is_read_protected_path(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('\\', "/");
    text.split('/')
        .any(|segment| matches!(segment.to_lowercase().as_str(), ".git" | ".aws"))
}

/// Builds every candidate string a glob rule can match for `target`: the
/// normalized absolute path, its physical path, and paths relative to the
/// workspace root and the actual command cwd (both lexical and physical).
pub fn path_candidates(
    target: &Path,
    workspace_root: Option<&Path>,
    cwd: Option<&Path>,
) -> Vec<String> {
    let lexical = absolute_normalized(target);
    let physical = physical_path(&lexical);
    let mut candidates: Vec<String> = Vec::new();
    let mut push = |value: String| {
        if value.is_empty() {
            return;
        }
        if !candidates.iter().any(|existing| existing == &value) {
            candidates.push(value);
        }
    };
    push(lexical.to_string_lossy().replace('\\', "/"));
    push(physical.to_string_lossy().replace('\\', "/"));

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(root) = workspace_root {
        roots.push(absolute_normalized(root));
    }
    if let Some(directory) = cwd {
        roots.push(absolute_normalized(directory));
    }
    for root in roots {
        let physical_root = physical_path(&root);
        for base in [&root, &physical_root] {
            if let Some(relative) = relative_to(&lexical, base) {
                push(relative);
            }
            if let Some(relative) = relative_to(&physical, base) {
                push(relative);
            }
        }
    }
    candidates
}

/// Builds candidate strings for a directory search scope, keeping the empty
/// relative path for the root itself so relative masks can intersect it.
pub fn directory_path_candidates(
    target: &Path,
    workspace_root: Option<&Path>,
    cwd: Option<&Path>,
) -> Vec<String> {
    let lexical = absolute_normalized(target);
    let physical = physical_path(&lexical);
    let mut candidates: Vec<String> = Vec::new();
    let mut push = |value: String| {
        if !candidates.iter().any(|existing| existing == &value) {
            candidates.push(value);
        }
    };
    push(lexical.to_string_lossy().replace('\\', "/"));
    push(physical.to_string_lossy().replace('\\', "/"));

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(root) = workspace_root {
        roots.push(absolute_normalized(root));
    }
    if let Some(directory) = cwd {
        roots.push(absolute_normalized(directory));
    }
    for root in roots {
        let physical_root = physical_path(&root);
        for base in [&root, &physical_root] {
            if let Some(relative) = relative_to(&lexical, base) {
                push(relative);
            }
            if let Some(relative) = relative_to(&physical, base) {
                push(relative);
            }
        }
    }
    candidates
}

fn is_absolute_path_text(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'/')
}

fn glob_segments_intersect(pattern: &[&str], directory: &[&str], case_insensitive: bool) -> bool {
    fn consume(
        pattern_index: usize,
        directory_index: usize,
        pattern: &[&str],
        directory: &[&str],
        case_insensitive: bool,
        memo: &mut [Vec<Option<bool>>],
    ) -> bool {
        if directory_index == directory.len() {
            // Any remaining pattern segment can still be satisfied by a
            // descendant name below the directory.
            return true;
        }
        if pattern_index == pattern.len() {
            return false;
        }
        if let Some(cached) = memo[pattern_index][directory_index] {
            return cached;
        }
        let segment = pattern[pattern_index];
        let result = if segment == "**" {
            consume(
                pattern_index + 1,
                directory_index,
                pattern,
                directory,
                case_insensitive,
                memo,
            ) || consume(
                pattern_index,
                directory_index + 1,
                pattern,
                directory,
                case_insensitive,
                memo,
            )
        } else {
            build_glob(segment, case_insensitive).is_some_and(|matcher| {
                matcher.is_match(directory[directory_index])
                    && consume(
                        pattern_index + 1,
                        directory_index + 1,
                        pattern,
                        directory,
                        case_insensitive,
                        memo,
                    )
            })
        };
        memo[pattern_index][directory_index] = Some(result);
        result
    }

    let mut memo = vec![vec![None; directory.len()]; pattern.len()];
    consume(0, 0, pattern, directory, case_insensitive, &mut memo)
}

/// Whether a glob mask can match some file path inside any directory scope.
/// Relative masks are checked against workspace-relative directory candidates
/// and absolute masks against absolute candidates; masks without a separator
/// match any basename and therefore intersect every directory.
pub fn glob_intersects_directory(pattern: &str, directory_candidates: &[String]) -> bool {
    if pattern.trim().is_empty() || directory_candidates.is_empty() {
        return false;
    }
    let case_insensitive = HostOs::current().is_case_insensitive_paths();
    let normalized_pattern = if case_insensitive {
        pattern.replace('\\', "/")
    } else {
        pattern.to_string()
    };
    if build_glob(&normalized_pattern, case_insensitive).is_none() {
        return false;
    }
    if !normalized_pattern.contains('/') {
        return true;
    }
    let pattern_is_absolute = is_absolute_path_text(&normalized_pattern);
    let mut segments: Vec<&str> = normalized_pattern.split('/').collect();
    if !pattern_is_absolute {
        while segments.first() == Some(&".") {
            segments.remove(0);
        }
    }
    for candidate in directory_candidates {
        let normalized = candidate.replace('\\', "/");
        let candidate_is_absolute = is_absolute_path_text(&normalized);
        if pattern_is_absolute != candidate_is_absolute {
            continue;
        }
        let directory: Vec<&str> = normalized
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        if glob_segments_intersect(&segments, &directory, case_insensitive) {
            return true;
        }
    }
    false
}

/// Whether a `read_file`/`write_file` glob rule intersects a directory search
/// scope.
pub fn file_rule_intersects_directories(
    rule: &RestrictionRule,
    directory_candidates: &[String],
) -> bool {
    if !matches!(
        rule.kind,
        RestrictionKind::ReadFile | RestrictionKind::WriteFile
    ) {
        return false;
    }
    if rule.match_mode != RestrictionMatchMode::Glob {
        return false;
    }
    glob_intersects_directory(&rule.pattern, directory_candidates)
}

/// Matches a glob mask against any of the candidate paths. Patterns without a
/// path separator also match the file's basename, so `.env` covers nested
/// `.env` files as well as the workspace root one.
fn build_glob(pattern: &str, case_insensitive: bool) -> Option<globset::GlobMatcher> {
    let built = if case_insensitive {
        GlobBuilder::new(pattern)
            .literal_separator(true)
            .case_insensitive(true)
            .backslash_escape(false)
            .build()
    } else {
        GlobBuilder::new(pattern)
            .literal_separator(true)
            .case_insensitive(false)
            .build()
    };
    built.ok().map(|glob| glob.compile_matcher())
}

pub fn glob_matches(pattern: &str, candidates: &[String]) -> bool {
    if pattern.trim().is_empty() {
        return false;
    }
    let case_insensitive = HostOs::current().is_case_insensitive_paths();
    let normalized_pattern = if case_insensitive {
        pattern.replace('\\', "/")
    } else {
        pattern.to_string()
    };
    let Some(matcher) = build_glob(&normalized_pattern, case_insensitive) else {
        return false;
    };
    let prefix_matcher = normalized_pattern
        .strip_suffix("/**")
        .filter(|prefix| !prefix.is_empty())
        .and_then(|prefix| build_glob(prefix, case_insensitive));
    let pattern_has_separator = normalized_pattern.contains('/');
    for candidate in candidates {
        let normalized = candidate.replace('\\', "/");
        if normalized.is_empty() {
            continue;
        }
        if matcher.is_match(&normalized)
            || prefix_matcher
                .as_ref()
                .is_some_and(|prefix| prefix.is_match(&normalized))
        {
            return true;
        }
        if !pattern_has_separator {
            let basename = normalized.rsplit('/').next().unwrap_or(&normalized);
            if matcher.is_match(basename) {
                return true;
            }
        }
    }
    false
}

/// Matches the command text of a `command` rule.
pub fn command_matches(rule: &RestrictionRule, command: &str) -> bool {
    if rule.kind != RestrictionKind::Command || rule.pattern.is_empty() {
        return false;
    }
    match rule.match_mode {
        RestrictionMatchMode::Substring => command
            .to_lowercase()
            .contains(&rule.pattern.to_lowercase()),
        RestrictionMatchMode::Regex => compile_user_pattern(&rule.pattern, PatternFlags::default())
            .is_ok_and(|pattern| pattern.is_match(command)),
        RestrictionMatchMode::Glob => false,
    }
}

/// Matches file path candidates of a `read_file` or `write_file` rule.
pub fn file_rule_matches(rule: &RestrictionRule, candidates: &[String]) -> bool {
    if !matches!(
        rule.kind,
        RestrictionKind::ReadFile | RestrictionKind::WriteFile
    ) {
        return false;
    }
    if rule.match_mode != RestrictionMatchMode::Glob {
        return false;
    }
    glob_matches(&rule.pattern, candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RestrictionAction;

    fn rule(kind: RestrictionKind, pattern: &str, mode: RestrictionMatchMode) -> RestrictionRule {
        RestrictionRule {
            id: "rule".to_string(),
            kind,
            pattern: pattern.to_string(),
            match_mode: mode,
            action: RestrictionAction::Ask,
            title: "Rule".to_string(),
        }
    }

    #[test]
    fn glob_rules_match_workspace_relative_paths() {
        let root = Path::new("/workspace");
        let cases = [
            ("env", ".env", true),
            ("nested env", "config/.env", true),
            ("env local", ".env.local", true),
            ("env example", ".env.example", true),
            ("dot env pattern miss", "README.md", false),
            ("pem nested", "certs/a.pem", true),
            ("pem root", "a.pem", true),
            ("secrets", "secrets/token.txt", true),
            ("migrations", "migrations/001.sql", true),
            ("workflows", ".github/workflows/ci.yml", true),
            ("lock", "package-lock.json", true),
        ];
        let patterns = [
            (".env", ".env"),
            (".env", ".env"),
            (".env.*", ".env.*"),
            (".env.*", ".env.*"),
            (".env", ".env"),
            ("**/*.pem", "**/*.pem"),
            ("**/*.pem", "**/*.pem"),
            ("secrets/**", "secrets/**"),
            ("migrations/**", "migrations/**"),
            (".github/workflows/**", ".github/workflows/**"),
            ("package-lock.json", "package-lock.json"),
        ];
        for ((_, path, expected), (_, pattern)) in cases.into_iter().zip(patterns) {
            let target = root.join(path);
            let candidates = path_candidates(&target, Some(root), Some(root));
            assert_eq!(
                glob_matches(pattern, &candidates),
                expected,
                "pattern {pattern} path {path} candidates {candidates:?}"
            );
        }
        let target = root.join("README.md");
        let candidates = path_candidates(&target, Some(root), Some(root));
        assert!(!glob_matches(".env", &candidates));
    }

    #[test]
    fn glob_rules_match_absolute_patterns() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let target = root.join("secret.txt");
        fs::write(&target, "x").unwrap();
        let candidates = path_candidates(&target, Some(root), Some(root));
        let absolute_pattern = target.to_string_lossy().to_string();
        assert!(glob_matches(&absolute_pattern, &candidates));
    }

    #[test]
    fn paths_resolve_relative_to_cwd_and_workspace() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let server = root.join("server");
        fs::create_dir_all(&server).unwrap();
        let env = resolve_path(&server, "../.env");
        assert_eq!(
            normalize_lexically(&env),
            normalize_lexically(&root.join(".env"))
        );
        let candidates = path_candidates(&env, Some(root), Some(&server));
        assert!(glob_matches(".env", &candidates), "{candidates:?}");

        let migration = resolve_path(&server, "migrations/001.sql");
        let candidates = path_candidates(&migration, Some(root), Some(&server));
        assert!(glob_matches("migrations/**", &candidates), "{candidates:?}");
        assert!(
            glob_matches("server/migrations/**", &candidates),
            "{candidates:?}"
        );
    }

    #[test]
    fn physical_path_resolves_symlinked_ancestors() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let real = root.join(".github");
        fs::create_dir_all(real.join("workflows")).unwrap();
        fs::write(real.join("workflows/ci.yml"), "x").unwrap();
        let link = root.join("alias");
        if !try_symlink_dir(&real, &link) {
            return;
        }
        let target = link.join("workflows/ci.yml");
        let physical = physical_path(&target);
        assert_eq!(
            normalize_lexically(&physical),
            normalize_lexically(&real.join("workflows/ci.yml"))
        );
        let candidates = path_candidates(&target, Some(root), Some(root));
        assert!(
            glob_matches(".github/workflows/**", &candidates),
            "{candidates:?}"
        );
    }

    #[test]
    fn substring_is_case_insensitive_and_regex_uses_user_patterns() {
        let substring = rule(
            RestrictionKind::Command,
            "Deploy PROD",
            RestrictionMatchMode::Substring,
        );
        assert!(command_matches(&substring, "npm run deploy prod --now"));
        assert!(!command_matches(&substring, "npm test"));

        let regex = rule(
            RestrictionKind::Command,
            r"rm\s+-rf",
            RestrictionMatchMode::Regex,
        );
        assert!(command_matches(&regex, "sudo rm -rf build"));
        assert!(!command_matches(&regex, "rm file"));

        let invalid = rule(RestrictionKind::Command, "[", RestrictionMatchMode::Regex);
        assert!(!command_matches(&invalid, "["));
    }

    #[test]
    fn file_rules_match_expected_kind_and_mode() {
        let read = rule(
            RestrictionKind::ReadFile,
            ".env",
            RestrictionMatchMode::Glob,
        );
        let candidates = vec![".env".to_string()];
        assert!(file_rule_matches(&read, &candidates));
        let write = rule(
            RestrictionKind::WriteFile,
            ".env",
            RestrictionMatchMode::Glob,
        );
        assert!(file_rule_matches(&write, &candidates));
        let wrong_mode = rule(
            RestrictionKind::ReadFile,
            ".env",
            RestrictionMatchMode::Substring,
        );
        assert!(!file_rule_matches(&wrong_mode, &candidates));
        let command_in_file_rule =
            rule(RestrictionKind::Command, ".env", RestrictionMatchMode::Glob);
        assert!(!file_rule_matches(&command_in_file_rule, &candidates));
    }

    #[test]
    fn protected_paths_cover_system_segments() {
        assert!(is_protected_path(Path::new("/work/.git/config")));
        assert!(is_protected_path(Path::new(r"C:\work\.AGENTS\skill.md")));
        assert!(is_protected_path(Path::new("/work/.codex/a")));
        assert!(is_protected_path(Path::new("/work/.aws/credentials")));
        assert!(!is_protected_path(Path::new("/work/src/main.rs")));
    }

    fn try_symlink_dir(source: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(source, link).is_ok()
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(source, link).is_ok() {
                return true;
            }
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(source)
                .output()
                .is_ok_and(|output| output.status.success())
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (source, link);
            false
        }
    }
}
