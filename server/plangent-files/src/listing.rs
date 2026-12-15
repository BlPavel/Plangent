//! Directory content reads and working tree traversal respecting ignore files.

use std::future::Future;
use std::io;
use std::path::{Component, Path};

use icu_collator::options::CollatorOptions;
use icu_collator::{CollatorBorrowed, CollatorPreferences};
use icu_locale_core::Locale;
use ignore::{IncrementalIgnore, WalkBuilder};
use plangent_utils::paths::{resolve_code_path, RootPath};
use tokio_util::sync::CancellationToken;

use crate::contract::{
    DirectoryEntry, DirectoryListing, DirectoryQuery, FilesError, FilesResult, ListFilesQuery,
};

/// Directory names treated as noise in non-Git working trees without `.gitignore`.
pub(crate) const NOISE_DIRECTORIES: &[&str] = &[
    "node_modules",
    "dist",
    "build",
    "out",
    "coverage",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    "target",
];

/// Directories the old non-Git `list_files` walk skipped.
const NON_GIT_LIST_DIRECTORIES: &[&str] = &["node_modules", "dist", "build", "coverage", ".venv"];

/// Noise directories pruned while walking a working tree.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NoiseFilter {
    directories: &'static [&'static str],
    case_insensitive: bool,
}

impl NoiseFilter {
    pub(crate) const NONE: Self = Self {
        directories: &[],
        case_insensitive: false,
    };

    /// The `@`-mention index skips its noise list in non-Git trees without `.gitignore`.
    pub(crate) const PATH_SEARCH: Self = Self {
        directories: NOISE_DIRECTORIES,
        case_insensitive: false,
    };

    /// The flat file list and content search keep the old non-Git cache filter.
    const NON_GIT_LIST: Self = Self {
        directories: NON_GIT_LIST_DIRECTORIES,
        case_insensitive: true,
    };

    fn matches(self, name: &str) -> bool {
        if self.case_insensitive {
            self.directories
                .iter()
                .any(|noise| noise.eq_ignore_ascii_case(name))
        } else {
            self.directories.contains(&name)
        }
    }
}

pub(crate) fn cancelled(tokens: &[CancellationToken]) -> bool {
    tokens.iter().any(CancellationToken::is_cancelled)
}

pub(crate) fn locale_collator() -> CollatorBorrowed<'static> {
    let preferences = system_locale()
        .and_then(|value| Locale::try_from_str(&value).ok())
        .map(CollatorPreferences::from)
        .unwrap_or_default();
    CollatorBorrowed::try_new(preferences, CollatorOptions::default()).unwrap_or_else(|_| {
        CollatorBorrowed::try_new(CollatorPreferences::default(), CollatorOptions::default())
            .expect("root collator")
    })
}

fn system_locale() -> Option<String> {
    let raw = sys_locale::get_locale()?;
    let language = raw.split('.').next().unwrap_or_default().replace('_', "-");
    if language.is_empty()
        || language.eq_ignore_ascii_case("c")
        || language.eq_ignore_ascii_case("posix")
    {
        return None;
    }
    Some(language)
}

/// Implementation of directory listing over the `ignore` crate.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TreeListing;

impl TreeListing {
    /// Lists visible files while stopping the blocking walk on cancellation.
    pub(crate) async fn list_files_cancellable(
        &self,
        root: &Path,
        query: ListFilesQuery,
        cancellation: Vec<CancellationToken>,
    ) -> FilesResult<Vec<String>> {
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || list_files(&root, &query, &cancellation))
            .await
            .map_err(join_error)?
    }
}

impl DirectoryListing for TreeListing {
    fn list_directory(
        &self,
        root: &Path,
        query: DirectoryQuery,
    ) -> impl Future<Output = FilesResult<Vec<DirectoryEntry>>> + Send {
        let root = root.to_path_buf();
        async move {
            tokio::task::spawn_blocking(move || list_directory(&root, &query))
                .await
                .map_err(join_error)?
        }
    }

    fn list_files(
        &self,
        root: &Path,
        query: ListFilesQuery,
    ) -> impl Future<Output = FilesResult<Vec<String>>> + Send {
        let root = root.to_path_buf();
        async move {
            tokio::task::spawn_blocking(move || list_files(&root, &query, &[]))
                .await
                .map_err(join_error)?
        }
    }
}

fn join_error(error: tokio::task::JoinError) -> FilesError {
    FilesError::Io {
        message: error.to_string(),
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};

    use plangent_utils::paths::same_path;

    pub(crate) type WalkHook = Arc<dyn Fn() + Send + Sync>;

    struct Hook {
        root: PathBuf,
        callback: WalkHook,
    }

    static HOOK: OnceLock<Mutex<Option<Hook>>> = OnceLock::new();
    static ACTIVE_WALKS: AtomicUsize = AtomicUsize::new(0);

    fn state() -> &'static Mutex<Option<Hook>> {
        HOOK.get_or_init(|| Mutex::new(None))
    }

    pub(crate) fn set(root: PathBuf, callback: WalkHook) {
        *state().lock().unwrap_or_else(|error| error.into_inner()) = Some(Hook { root, callback });
    }

    pub(crate) fn clear() {
        *state().lock().unwrap_or_else(|error| error.into_inner()) = None;
    }

    pub(crate) fn current(root: &Path) -> Option<WalkHook> {
        let guard = state().lock().unwrap_or_else(|error| error.into_inner());
        guard
            .as_ref()
            .filter(|hook| same_path(&hook.root, root))
            .map(|hook| Arc::clone(&hook.callback))
    }

    pub(crate) fn active() -> usize {
        ACTIVE_WALKS.load(Ordering::SeqCst)
    }

    pub(crate) struct ActiveGuard;

    impl ActiveGuard {
        pub(crate) fn enter() -> Self {
            ACTIVE_WALKS.fetch_add(1, Ordering::SeqCst);
            Self
        }
    }

    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            ACTIVE_WALKS.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn is_dot_git(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
}

fn join_posix(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

fn relative_posix(path: &Path, root: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn io_error(error: io::Error, not_found_message: &str) -> FilesError {
    if FilesError::is_access_denied(&error) {
        return FilesError::PermissionDenied {
            message: error.to_string(),
        };
    }
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FilesError::NotFound {
            message: not_found_message.to_owned(),
        },
        _ => FilesError::Io {
            message: error.to_string(),
        },
    }
}

fn ignore_error(error: ignore::Error) -> FilesError {
    let message = error.to_string();
    if error.io_error().is_some_and(FilesError::is_access_denied) {
        return FilesError::PermissionDenied { message };
    }
    match error.io_error().map(io::Error::kind) {
        Some(io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            FilesError::NotFound { message }
        }
        _ => FilesError::Io { message },
    }
}

fn configured_walk(directory: &Path, include_ignored: bool) -> WalkBuilder {
    let mut builder = WalkBuilder::new(directory);
    builder
        .hidden(false)
        .parents(true)
        .require_git(false)
        .git_ignore(!include_ignored)
        .git_exclude(!include_ignored)
        .git_global(!include_ignored)
        // Git's `--exclude-standard` never reads `.ignore` files.
        .ignore(false)
        .follow_links(false);
    builder
}

fn build_matcher(root: &Path) -> IncrementalIgnore {
    let builder = configured_walk(root, false);
    builder
        .build_matchers()
        .into_iter()
        .next()
        .expect("one configured root matcher")
}

fn list_directory(root: &Path, query: &DirectoryQuery) -> FilesResult<Vec<DirectoryEntry>> {
    let root_path = RootPath::resolve(root)?;
    let directory = resolve_code_path(root, &query.directory, true)?;
    let mut matcher = build_matcher(root_path.as_path());

    let read_dir = std::fs::read_dir(&directory.full)
        .map_err(|error| io_error(error, "Directory not found"))?;
    let mut entries = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|error| io_error(error, "Directory not found"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_dot_git(&name) {
            continue;
        }
        let path = join_posix(&directory.relative, &name);
        // Do not expose symlinks outside the root or broken links.
        if resolve_code_path(root, &path, false).is_err() {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let is_directory = file_type.is_dir();
        if !is_directory && !file_type.is_file() {
            continue;
        }
        let ignored = matcher.matched(Path::new(&path), is_directory).is_ignore();
        if ignored && !query.include_ignored {
            continue;
        }
        entries.push(DirectoryEntry {
            name,
            path,
            directory: is_directory,
            ignored,
        });
    }

    let collator = locale_collator();
    entries.sort_by(|left, right| {
        right
            .directory
            .cmp(&left.directory)
            .then_with(|| collator.compare(&left.name, &right.name))
    });
    Ok(entries)
}

fn is_git_root(root: &Path) -> bool {
    root.join(".git").exists()
}

fn list_files(
    root: &Path,
    query: &ListFilesQuery,
    cancellation: &[CancellationToken],
) -> FilesResult<Vec<String>> {
    let root_path = RootPath::resolve(root)?;
    let noise = if is_git_root(root_path.as_path()) {
        NoiseFilter::NONE
    } else {
        NoiseFilter::NON_GIT_LIST
    };
    collect_visible_files(&root_path, query.include_ignored, noise, None, cancellation)
}

/// Collects visible files of a working tree as sorted POSIX paths.
///
/// `noise` prunes noise directories of non-Git trees. `limit` stops the walk
/// once that many files have been collected. Cancellation is checked during the
/// walk so dropping a search stops the blocking traversal promptly.
pub(crate) fn collect_visible_files(
    root: &RootPath,
    include_ignored: bool,
    noise: NoiseFilter,
    limit: Option<usize>,
    cancellation: &[CancellationToken],
) -> FilesResult<Vec<String>> {
    if cancelled(cancellation) {
        return Err(FilesError::Cancelled);
    }
    let canonical = root.as_path().to_path_buf();
    let mut builder = configured_walk(&canonical, include_ignored);
    let root_for_filter = canonical.clone();
    let cancellation_for_filter = cancellation.to_vec();
    builder.filter_entry(move |entry| {
        // Let the iterator yield promptly when cancelled; the loop checks the tokens first.
        if cancelled(&cancellation_for_filter) {
            return true;
        }
        if entry.depth() == 0 {
            return true;
        }
        let name = entry.file_name().to_string_lossy();
        if is_dot_git(&name) || entry.path_is_symlink() {
            return false;
        }
        if entry
            .file_type()
            .is_some_and(|file_type| file_type.is_dir())
        {
            if noise.matches(&name) {
                return false;
            }
            // Prune directories that escape the root through links or junctions.
            return relative_posix(entry.path(), &root_for_filter).is_some_and(|relative| {
                resolve_code_path(&root_for_filter, &relative, false).is_ok()
            });
        }
        true
    });

    let mut files = Vec::new();
    #[cfg(test)]
    let walk_hook = test_hooks::current(&canonical);
    #[cfg(test)]
    let _active_walk = walk_hook.as_ref().map(|_| test_hooks::ActiveGuard::enter());
    let mut walk = builder.build();
    loop {
        if cancelled(cancellation) {
            return Err(FilesError::Cancelled);
        }
        let Some(result) = walk.next() else {
            break;
        };
        #[cfg(test)]
        if let Some(callback) = &walk_hook {
            callback();
        }
        let entry = result.map_err(ignore_error)?;
        if entry.depth() == 0 {
            continue;
        }
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() || entry.path_is_symlink() {
            continue;
        }
        if limit.is_some_and(|limit| files.len() >= limit) {
            break;
        }
        if let Some(relative) = relative_posix(entry.path(), &canonical) {
            files.push(relative);
        }
    }
    if cancelled(cancellation) {
        return Err(FilesError::Cancelled);
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn detects_dot_git_names_case_insensitively() {
        assert!(is_dot_git(".git"));
        assert!(is_dot_git(".GIT"));
        assert!(is_dot_git(".Git"));
        assert!(!is_dot_git("git"));
        assert!(!is_dot_git(".gitignore"));
    }

    #[test]
    fn builds_posix_relative_paths() {
        assert_eq!(join_posix("", "src"), "src");
        assert_eq!(join_posix("src", "main.ts"), "src/main.ts");
        assert_eq!(
            relative_posix(Path::new("/work/tree/src/main.ts"), Path::new("/work/tree")),
            Some("src/main.ts".to_owned())
        );
        assert_eq!(
            relative_posix(Path::new("/work/tree"), Path::new("/work/tree")),
            None
        );
        assert_eq!(
            relative_posix(Path::new("/other/file.ts"), Path::new("/work/tree")),
            None
        );
    }

    #[test]
    fn maps_io_and_walk_errors() {
        assert!(matches!(
            io_error(
                io::Error::from(io::ErrorKind::NotFound),
                "Directory not found"
            ),
            FilesError::NotFound { .. }
        ));
        assert!(matches!(
            io_error(
                io::Error::from(io::ErrorKind::PermissionDenied),
                "Directory not found"
            ),
            FilesError::PermissionDenied { .. }
        ));
        assert!(matches!(
            io_error(io::Error::other("boom"), "Directory not found"),
            FilesError::Io { .. }
        ));
        assert!(matches!(
            ignore_error(ignore::Error::Io(io::Error::from(
                io::ErrorKind::PermissionDenied
            ))),
            FilesError::PermissionDenied { .. }
        ));
        assert!(matches!(
            ignore_error(ignore::Error::Io(io::Error::from(io::ErrorKind::NotFound))),
            FilesError::NotFound { .. }
        ));
    }

    #[tokio::test]
    async fn lists_one_level_and_respects_ignored_flag() {
        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        std::fs::write(root.join(".gitignore"), "ignored/\n").expect("write");
        std::fs::create_dir_all(root.join("ignored")).expect("folder");
        std::fs::write(root.join("ignored/hidden.txt"), "x").expect("write");
        std::fs::create_dir_all(root.join("empty")).expect("folder");
        std::fs::write(root.join("b.txt"), "b").expect("write");
        std::fs::write(root.join("a.txt"), "a").expect("write");

        let entries = TreeListing
            .list_directory(
                root,
                DirectoryQuery {
                    directory: String::new(),
                    include_ignored: false,
                },
            )
            .await
            .expect("list");
        let names: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(names, vec!["empty", ".gitignore", "a.txt", "b.txt"]);
        assert!(entries.iter().all(|entry| !entry.ignored));

        let entries = TreeListing
            .list_directory(
                root,
                DirectoryQuery {
                    directory: String::new(),
                    include_ignored: true,
                },
            )
            .await
            .expect("list");
        let ignored = entries
            .iter()
            .find(|entry| entry.path == "ignored")
            .expect("ignored folder");
        assert!(ignored.directory);
        assert!(ignored.ignored);
        let empty = entries
            .iter()
            .find(|entry| entry.path == "empty")
            .expect("empty folder");
        assert!(!empty.ignored);
    }
}
