//! Cached fuzzy search of working tree files and directories by name and path.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use plangent_utils::paths::RootPath;

use crate::api::Files;
use crate::contract::{FilesError, FilesResult, PathMatch, PathSearch, PathSearchQuery};
use crate::listing::{collect_visible_files, locale_collator, NoiseFilter};

const DEFAULT_LIMIT: usize = 50;

/// Thread-safe TTL cache of visible file and directory indexes per root.
#[derive(Clone)]
pub(crate) struct PathSearchCache {
    state: Arc<PathSearchState>,
}

struct PathSearchState {
    ttl: Duration,
    cache: Mutex<CacheState>,
}

struct CacheState {
    entries: HashMap<RootPath, CachedIndex>,
    revisions: HashMap<RootPath, u64>,
}

struct CachedIndex {
    at: Instant,
    entries: Arc<Vec<String>>,
}

impl PathSearchCache {
    pub(crate) fn new(ttl: Duration) -> Self {
        Self {
            state: Arc::new(PathSearchState {
                ttl,
                cache: Mutex::new(CacheState {
                    entries: HashMap::new(),
                    revisions: HashMap::new(),
                }),
            }),
        }
    }

    /// Drops the cached index of a canonical root immediately.
    pub(crate) fn invalidate_root(&self, root: &RootPath) {
        let mut state = lock(&self.state.cache);
        state.entries.remove(root);
        let revision = state.revisions.entry(root.clone()).or_insert(0);
        *revision = revision.wrapping_add(1);
    }

    async fn index(&self, root: &RootPath) -> FilesResult<Arc<Vec<String>>> {
        let now = Instant::now();
        let revision = {
            let mut state = lock(&self.state.cache);
            if let Some(entry) = state.entries.get(root) {
                if now.saturating_duration_since(entry.at) < self.state.ttl {
                    return Ok(Arc::clone(&entry.entries));
                }
            }
            state.entries.remove(root);
            *state.revisions.get(root).unwrap_or(&0)
        };

        let canonical = root.clone();
        let built = tokio::task::spawn_blocking(move || build_index(&canonical))
            .await
            .map_err(|error| FilesError::Io {
                message: error.to_string(),
            })??;
        let entries = Arc::new(built);

        {
            let mut state = lock(&self.state.cache);
            if *state.revisions.get(root).unwrap_or(&0) == revision {
                state.entries.insert(
                    root.clone(),
                    CachedIndex {
                        at: Instant::now(),
                        entries: Arc::clone(&entries),
                    },
                );
            }
        }
        Ok(entries)
    }
}

impl PathSearch for PathSearchCache {
    async fn find_paths(&self, root: &Path, query: PathSearchQuery) -> FilesResult<Vec<PathMatch>> {
        let root_path = RootPath::resolve(root)?;
        let entries = self.index(&root_path).await?;
        Ok(rank(&entries, &query))
    }

    fn invalidate(&self, root: &Path) {
        if let Ok(root_path) = RootPath::resolve(root) {
            self.invalidate_root(&root_path);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Builds the index of visible files and their parent directories (with `/`).
fn build_index(root: &RootPath) -> FilesResult<Vec<String>> {
    let base = root.as_path();
    let skip_noise = !base.join(".git").exists() && !base.join(".gitignore").is_file();
    let noise = if skip_noise {
        NoiseFilter::PATH_SEARCH
    } else {
        NoiseFilter::NONE
    };
    let files = collect_visible_files(root, false, noise, Some(Files::MAX_PATH_SEARCH_FILES), &[])?;

    let mut entries = Vec::new();
    let mut directories = HashSet::new();
    for file in &files {
        let mut search = 0;
        while let Some(offset) = file[search..].find('/') {
            let index = search + offset;
            let directory = &file[..=index];
            if directories.insert(directory.to_owned()) {
                entries.push(directory.to_owned());
            }
            search = index + 1;
        }
    }
    entries.extend(files);
    Ok(entries)
}

fn normalize_query(query: &str) -> String {
    query.trim().replace('\\', "/").to_lowercase()
}

/// Returns the string without its last character, like `String#slice(0, -1)`.
fn without_last_char(value: &str) -> &str {
    let mut chars = value.chars();
    chars.next_back();
    chars.as_str()
}

fn char_index(text: &str, byte_index: usize) -> usize {
    text[..byte_index].chars().count()
}

/// Scores one index entry against a normalized lowercase query.
fn score(entry: &str, query: &str) -> Option<f64> {
    let target = entry.to_lowercase();
    let trimmed = target.strip_suffix('/').unwrap_or(&target);
    let base = trimmed.rsplit_once('/').map_or(trimmed, |(_, name)| name);

    let value = if base == query {
        1000.0
    } else if base.starts_with(query) {
        800.0
    } else if base.contains(query) {
        600.0
    } else if target.starts_with(query) {
        500.0
    } else if let Some(index) = target.find(query) {
        400.0 - char_index(&target, index) as f64
    } else {
        // Fuzzy subsequence match, rewarding consecutive characters.
        let target_chars: Vec<char> = target.chars().collect();
        let mut position: isize = -1;
        let mut streak: i64 = 0;
        let mut value = 0.0;
        for character in query.chars() {
            let start = usize::try_from(position + 1).unwrap_or(0);
            if start >= target_chars.len() {
                return None;
            }
            let offset = target_chars[start..]
                .iter()
                .position(|candidate| *candidate == character)?;
            let next = (start + offset) as isize;
            streak = if next == position + 1 { streak + 1 } else { 0 };
            value += 1.0 + streak as f64 * 3.0;
            position = next;
        }
        value
    };

    Some(value - entry.chars().count() as f64 * 0.5)
}

fn rank(entries: &[String], query: &PathSearchQuery) -> Vec<PathMatch> {
    let normalized = normalize_query(&query.query);
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    if limit == 0 {
        return Vec::new();
    }

    let picked: Vec<&String> = if normalized.is_empty() {
        // Nothing typed yet: show the top level, directories first.
        let mut top: Vec<&String> = entries
            .iter()
            .filter(|entry| !without_last_char(entry).contains('/'))
            .collect();
        let collator = locale_collator();
        top.sort_by(|left, right| {
            right
                .ends_with('/')
                .cmp(&left.ends_with('/'))
                .then_with(|| collator.compare(left, right))
        });
        top
    } else {
        let mut scored: Vec<(&String, f64)> = entries
            .iter()
            .filter(|entry| entry.to_lowercase() != normalized)
            .filter_map(|entry| score(entry, &normalized).map(|value| (entry, value)))
            .collect();
        scored.sort_by(|left, right| right.1.partial_cmp(&left.1).unwrap_or(Ordering::Equal));
        scored.into_iter().map(|(entry, _)| entry).collect()
    };

    picked
        .into_iter()
        .take(limit)
        .map(|entry| PathMatch {
            path: entry.clone(),
            dir: entry.ends_with('/'),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::PathSearch;
    use tempfile::TempDir;

    fn query(text: &str) -> PathSearchQuery {
        PathSearchQuery {
            query: text.to_owned(),
            limit: None,
        }
    }

    fn query_with_limit(text: &str, limit: usize) -> PathSearchQuery {
        PathSearchQuery {
            query: text.to_owned(),
            limit: Some(limit),
        }
    }

    fn entries(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn scores_matches_by_base_name_path_and_fuzzy_subsequence() {
        assert_eq!(score("src/app.ts", "app.ts"), Some(995.0));
        assert_eq!(score("src/app.ts", "app"), Some(795.0));
        assert_eq!(score("src/myapp.ts", "app"), Some(594.0));
        assert_eq!(score("app/main.ts", "app/main"), Some(494.5));
        assert_eq!(score("src/abc/x.ts", "abc/x"), Some(390.0));
        assert_eq!(score("controller.js", "ctrl"), Some(3.5));
        assert_eq!(score("README.md", "zzz"), None);
        assert_eq!(score("src/App.tsx", "app.tsx"), Some(994.5));
    }

    #[test]
    fn ranks_by_score_excludes_exact_and_orders_empty_query_top_level() {
        let all = entries(&[
            "src/App.tsx",
            "src/app.tsx",
            "tests/app.test.ts",
            "app/main.ts",
            "src/myapp.ts",
            "docs/",
            "src/",
        ]);

        let matches = rank(&all, &query("APP.TSX"));
        let paths: Vec<&str> = matches.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths[0], "src/App.tsx");
        assert!(paths.contains(&"src/app.tsx"));
        assert!(!paths.contains(&"apps/app.tsx"));

        let excluded = rank(
            &entries(&["src/app.ts", "src/app.tsx"]),
            &query("src/app.ts"),
        );
        let paths: Vec<&str> = excluded.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths, vec!["src/app.tsx"]);

        let top = rank(
            &entries(&["src/", "src/a.ts", "docs/", "a.txt", "readme.md"]),
            &query("  "),
        );
        let summary: Vec<(&str, bool)> = top
            .iter()
            .map(|item| (item.path.as_str(), item.dir))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("docs/", true),
                ("src/", true),
                ("a.txt", false),
                ("readme.md", false),
            ]
        );
    }

    #[test]
    fn normalizes_backslashes_and_limits_results() {
        let all = entries(&["src/nested/file.ts", "src/nested/other.ts"]);
        let matches = rank(&all, &query("src\\nested\\file"));
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].path, "src/nested/file.ts");

        let all = entries(&["d/", "a.txt", "b.txt", "c.txt"]);
        assert_eq!(rank(&all, &query_with_limit("", 2)).len(), 2);
        assert_eq!(rank(&all, &query_with_limit("", 0)).len(), 0);

        let many: Vec<String> = (0..60).map(|index| format!("file-{index}.txt")).collect();
        assert_eq!(rank(&many, &query("")).len(), DEFAULT_LIMIT);
    }

    #[test]
    fn builds_parent_directories_with_trailing_slash() {
        let directory = TempDir::new().expect("temp directory");
        let root = RootPath::resolve(directory.path()).expect("root");
        std::fs::create_dir_all(directory.path().join("src/nested")).expect("directories");
        std::fs::write(directory.path().join("src/nested/file.ts"), "x").expect("file");

        let index = build_index(&root).expect("index");
        assert_eq!(
            index,
            vec![
                "src/".to_owned(),
                "src/nested/".to_owned(),
                "src/nested/file.ts".to_owned(),
            ]
        );
    }

    #[test]
    fn filters_noise_directories_only_without_git_or_gitignore() {
        let directory = TempDir::new().expect("temp directory");
        let root = RootPath::resolve(directory.path()).expect("root");
        std::fs::create_dir_all(directory.path().join("node_modules/pkg")).expect("directories");
        std::fs::write(directory.path().join("node_modules/pkg/index.js"), "x").expect("file");
        std::fs::create_dir_all(directory.path().join("src")).expect("directories");
        std::fs::write(directory.path().join("src/app.ts"), "x").expect("file");

        let index = build_index(&root).expect("index");
        assert!(index.iter().any(|entry| entry == "src/app.ts"));
        assert!(!index.iter().any(|entry| entry.starts_with("node_modules")));

        std::fs::write(directory.path().join(".gitignore"), "").expect("gitignore");
        let index = build_index(&root).expect("index");
        assert!(index
            .iter()
            .any(|entry| entry == "node_modules/pkg/index.js"));
    }

    #[tokio::test]
    async fn caches_index_by_ttl_and_clears_on_invalidate() {
        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        std::fs::write(root.join("a.txt"), "a").expect("file");
        let cache = PathSearchCache::new(Duration::from_millis(60));

        let found = cache.find_paths(root, query("a")).await.expect("find");
        assert_eq!(found.len(), 1);

        std::fs::write(root.join("b.txt"), "b").expect("file");
        assert!(cache
            .find_paths(root, query("b"))
            .await
            .expect("find")
            .is_empty());

        cache.invalidate(root);
        let found = cache.find_paths(root, query("b")).await.expect("find");
        assert_eq!(found.len(), 1);

        std::fs::write(root.join("c.txt"), "c").expect("file");
        assert!(cache
            .find_paths(root, query("c"))
            .await
            .expect("find")
            .is_empty());
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            cache
                .find_paths(root, query("c"))
                .await
                .expect("find")
                .len(),
            1
        );
    }
}
