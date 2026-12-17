//! Cross-platform filesystem watcher over `notify`.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use notify::{
    Config, Event, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher as NotifyWatcher,
};
use plangent_utils::os::HostOs;
use plangent_utils::paths::{same_path, to_host_path, RootPath};

use crate::api::Files;
use crate::contract::{
    FilesResult, WatchEvent, WatchEventSink, WatchId, WatchOptions, WatchRegistration, Watcher,
};
use crate::listing::NOISE_DIRECTORIES;
use crate::path_search::PathSearchCache;

/// Registry of working tree watchers sharing one OS watcher per canonical root.
#[derive(Clone)]
pub(crate) struct WatchRegistry {
    inner: Arc<WatchRegistryInner>,
}

struct WatchRegistryInner {
    path_search: PathSearchCache,
    sink: WatchEventSink,
    state: Mutex<RegistryState>,
}

struct RegistryState {
    roots: HashMap<RootPath, RootEntry>,
    registrations: HashMap<WatchId, RootPath>,
    next_id: u64,
}

impl WatchRegistry {
    pub(crate) fn new(path_search: PathSearchCache, sink: WatchEventSink) -> Self {
        Self {
            inner: Arc::new(WatchRegistryInner {
                path_search,
                sink,
                state: Mutex::new(RegistryState {
                    roots: HashMap::new(),
                    registrations: HashMap::new(),
                    next_id: 0,
                }),
            }),
        }
    }
}

impl Watcher for WatchRegistry {
    fn watch(&self, root: &Path, options: WatchOptions) -> FilesResult<WatchRegistration> {
        let root_path = RootPath::resolve(root)?;
        let mut state = lock(&self.inner.state);
        let recursive = if state.roots.contains_key(&root_path) {
            let entry = state.roots.get_mut(&root_path).expect("checked root entry");
            entry.subscriptions += 1;
            entry.recursive
        } else {
            let entry = RootEntry::start(
                root_path.clone(),
                &options,
                self.inner.path_search.clone(),
                Arc::clone(&self.inner.sink),
            );
            let recursive = entry.recursive;
            state.roots.insert(root_path.clone(), entry);
            recursive
        };
        state.next_id = state.next_id.wrapping_add(1);
        let id = WatchId(format!("watch-{}", state.next_id));
        state.registrations.insert(id.clone(), root_path.clone());
        Ok(WatchRegistration {
            id,
            root: root_path.as_path().to_path_buf(),
            recursive,
        })
    }

    fn unwatch(&self, id: &WatchId) {
        let removed = {
            let mut state = lock(&self.inner.state);
            let Some(root_key) = state.registrations.remove(id) else {
                return;
            };
            let remove_root = match state.roots.get_mut(&root_key) {
                Some(entry) => {
                    entry.subscriptions = entry.subscriptions.saturating_sub(1);
                    entry.subscriptions == 0
                }
                None => false,
            };
            if remove_root {
                state.roots.remove(&root_key)
            } else {
                None
            }
        };
        if let Some(entry) = removed {
            entry.shutdown();
        }
    }

    fn shutdown(&self) {
        let entries: Vec<RootEntry> = {
            let mut state = lock(&self.inner.state);
            state.registrations.clear();
            state.roots.drain().map(|(_, entry)| entry).collect()
        };
        for entry in entries {
            entry.shutdown();
        }
    }

    fn is_relevant_change(&self, relative_path: &str) -> bool {
        is_relevant_change(relative_path)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

fn read_guard(lock: &RwLock<()>) -> RwLockReadGuard<'_, ()> {
    lock.read().unwrap_or_else(|error| error.into_inner())
}

fn write_guard(lock: &RwLock<()>) -> RwLockWriteGuard<'_, ()> {
    lock.write().unwrap_or_else(|error| error.into_inner())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PathRelevance {
    /// Whether the Code screen must re-read the working tree.
    changed: bool,
    /// Whether cached snapshots of the root must be dropped.
    invalidate: bool,
}

/// Workspace paths that never affect the Code screen: noise directories and the
/// root-level `.plangent` service folder with task documents.
fn workspace_relevance(relative_path: &str) -> PathRelevance {
    let normalized = relative_path.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').collect();
    if parts.iter().any(|part| NOISE_DIRECTORIES.contains(part))
        || parts.first().is_some_and(|part| *part == ".plangent")
    {
        return PathRelevance {
            changed: false,
            invalidate: false,
        };
    }
    let Some(git_index) = parts.iter().position(|part| *part == ".git") else {
        return PathRelevance {
            changed: true,
            invalidate: true,
        };
    };
    let rest = parts[git_index + 1..].join("/");
    // The local exclude file changes which files appear in Git status even
    // though it is not a visible workspace file, so the Code screen must refresh.
    let changed = has_git_metadata_prefix(&rest) || rest == "info/exclude";
    // Git config affects `git status` too; objects and logs are write-only noise.
    let invalidate = changed || rest.is_empty() || rest == "config";
    PathRelevance {
        changed,
        invalidate,
    }
}

/// Pure check whether a relative path is a relevant change.
///
/// Noise directories and the `.plangent` service folder are ignored; inside
/// `.git` only Git metadata entries are relevant.
pub(crate) fn is_relevant_change(relative_path: &str) -> bool {
    workspace_relevance(relative_path).changed
}

fn is_relevant_git_metadata(relative_path: &str) -> bool {
    if relative_path.is_empty() {
        return true;
    }
    let normalized = relative_path.replace('\\', "/");
    let rest = normalized.trim_start_matches('/');
    !rest.is_empty() && has_git_metadata_prefix(rest)
}

fn has_git_metadata_prefix(relative_path: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "HEAD",
        "index",
        "packed-refs",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ];
    PREFIXES
        .iter()
        .any(|prefix| relative_path.starts_with(prefix))
        || relative_path == "refs"
        || relative_path.starts_with("refs/")
}

/// Reads Git's directory locally without invoking Git: a `.git` folder or the
/// `gitdir:` pointer of a linked worktree.
fn local_git_directory(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    let metadata = fs::metadata(&dot_git).ok()?;
    if metadata.is_dir() {
        return Some(
            fs::canonicalize(&dot_git)
                .map(|path| to_host_path(&path))
                .unwrap_or_else(|_| to_host_path(&dot_git)),
        );
    }
    if !metadata.is_file() {
        return None;
    }
    let contents = fs::read_to_string(&dot_git).ok()?;
    let pointer = parse_gitdir(&contents)?;
    let pointer = Path::new(&pointer);
    let joined = if pointer.is_absolute() {
        pointer.to_path_buf()
    } else {
        root.join(pointer)
    };
    Some(
        fs::canonicalize(&joined)
            .map(|path| to_host_path(&path))
            .unwrap_or_else(|_| to_host_path(&joined)),
    )
}

fn parse_gitdir(contents: &str) -> Option<String> {
    for line in contents.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(rest) = line.strip_prefix("gitdir:") {
            let value = rest.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn is_inside(root: &Path, path: &Path) -> bool {
    strip_path_prefix(root, path).is_some()
}

fn strip_path_prefix(base: &Path, target: &Path) -> Option<PathBuf> {
    let base_components: Vec<Component<'_>> = base.components().collect();
    let target_components: Vec<Component<'_>> = target.components().collect();
    if target_components.len() < base_components.len() {
        return None;
    }
    let case_insensitive = HostOs::current().is_case_insensitive_paths();
    for (base_component, target_component) in base_components.iter().zip(target_components.iter()) {
        if !component_eq(*base_component, *target_component, case_insensitive) {
            return None;
        }
    }
    let mut relative = PathBuf::new();
    for component in &target_components[base_components.len()..] {
        match component {
            Component::Normal(name) => relative.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(relative)
}

fn component_eq(left: Component<'_>, right: Component<'_>, case_insensitive: bool) -> bool {
    if case_insensitive {
        left.as_os_str().to_string_lossy().to_lowercase()
            == right.as_os_str().to_string_lossy().to_lowercase()
    } else {
        left.as_os_str() == right.as_os_str()
    }
}

fn relative_posix(base: &Path, target: &Path) -> Option<String> {
    let relative = strip_path_prefix(base, target)?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

#[derive(Clone, Debug)]
enum WatchTarget {
    Workspace,
    MetadataDirectory(PathBuf),
}

struct RootEntry {
    runtime: Arc<RootRuntime>,
    watchers: Vec<RecommendedWatcher>,
    worker: Option<JoinHandle<()>>,
    recursive: bool,
    subscriptions: usize,
}

impl RootEntry {
    fn start(
        root: RootPath,
        options: &WatchOptions,
        path_search: PathSearchCache,
        sink: WatchEventSink,
    ) -> Self {
        let debounce = options
            .debounce_ms
            .map(Duration::from_millis)
            .unwrap_or(Files::DEFAULT_DEBOUNCE);
        let runtime = Arc::new(RootRuntime::new(root.clone(), path_search, sink, debounce));
        let worker = runtime.spawn_worker();

        let mut watchers = Vec::new();
        let mut watched_directories: Vec<PathBuf> = Vec::new();
        let mut recursive = false;

        if let Some(mut watcher) = create_watcher(&runtime, WatchTarget::Workspace) {
            if NotifyWatcher::watch(&mut watcher, root.as_path(), RecursiveMode::Recursive).is_ok()
            {
                recursive = true;
                watched_directories.push(root.as_path().to_path_buf());
                watchers.push(watcher);
            }
        }

        if options.watch_git_metadata.unwrap_or(true) {
            if let Some(git_directory) = local_git_directory(root.as_path()) {
                let covered = recursive && is_inside(root.as_path(), &git_directory);
                let duplicate = watched_directories
                    .iter()
                    .any(|directory| same_path(directory, &git_directory));
                if covered
                    || (!duplicate
                        && add_non_recursive_watcher(&runtime, &git_directory, &mut watchers))
                {
                    watched_directories.push(git_directory);
                }
            }
        }

        for extra in &options.extra_paths {
            let resolved = fs::canonicalize(extra)
                .map(|path| to_host_path(&path))
                .unwrap_or_else(|_| to_host_path(extra));
            if watched_directories
                .iter()
                .any(|directory| same_path(directory, &resolved))
            {
                continue;
            }
            if add_non_recursive_watcher(&runtime, &resolved, &mut watchers) {
                watched_directories.push(resolved);
            }
        }

        Self {
            runtime,
            watchers,
            worker,
            recursive,
            subscriptions: 1,
        }
    }

    fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.runtime.stop();
        self.watchers.clear();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for RootEntry {
    fn drop(&mut self) {
        self.stop();
    }
}

fn create_watcher(runtime: &Arc<RootRuntime>, target: WatchTarget) -> Option<RecommendedWatcher> {
    let runtime = Arc::clone(runtime);
    let config = Config::default().with_event_kinds(EventKindMask::CORE);
    <RecommendedWatcher as NotifyWatcher>::new(
        move |result: notify::Result<Event>| runtime.handle_event(&target, result),
        config,
    )
    .ok()
}

fn add_non_recursive_watcher(
    runtime: &Arc<RootRuntime>,
    directory: &Path,
    watchers: &mut Vec<RecommendedWatcher>,
) -> bool {
    let Some(mut watcher) = create_watcher(
        runtime,
        WatchTarget::MetadataDirectory(directory.to_path_buf()),
    ) else {
        return false;
    };
    if NotifyWatcher::watch(&mut watcher, directory, RecursiveMode::NonRecursive).is_err() {
        return false;
    }
    watchers.push(watcher);
    true
}

struct RootRuntime {
    root: RootPath,
    path_search: PathSearchCache,
    sink: WatchEventSink,
    debounce: Duration,
    debounce_state: Mutex<DebounceState>,
    debounce_signal: Condvar,
    stopped: AtomicBool,
    lifetime: RwLock<()>,
}

struct DebounceState {
    deadline: Option<Instant>,
    stopped: bool,
}

impl RootRuntime {
    fn new(
        root: RootPath,
        path_search: PathSearchCache,
        sink: WatchEventSink,
        debounce: Duration,
    ) -> Self {
        Self {
            root,
            path_search,
            sink,
            debounce,
            debounce_state: Mutex::new(DebounceState {
                deadline: None,
                stopped: false,
            }),
            debounce_signal: Condvar::new(),
            stopped: AtomicBool::new(false),
            lifetime: RwLock::new(()),
        }
    }

    fn spawn_worker(self: &Arc<Self>) -> Option<JoinHandle<()>> {
        let runtime = Arc::clone(self);
        thread::Builder::new()
            .name("plangent-files-watch".to_owned())
            .spawn(move || runtime.run_worker())
            .ok()
    }

    fn handle_event(&self, target: &WatchTarget, result: notify::Result<Event>) {
        let _guard = read_guard(&self.lifetime);
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        let (relevant, invalidate) = match result {
            Err(_) => (true, true),
            Ok(event) => {
                if event.paths.is_empty() {
                    (true, true)
                } else {
                    let mut relevant = false;
                    let mut invalidate = false;
                    for path in &event.paths {
                        let (changed, invalidated) = self.path_relevance(target, path);
                        relevant |= changed;
                        invalidate |= invalidated;
                    }
                    (relevant, invalidate)
                }
            }
        };
        if invalidate {
            self.path_search.invalidate_root(&self.root);
            let root = self.root.as_path().to_path_buf();
            (self.sink)(WatchEvent::Invalidated { root });
        }
        if relevant {
            self.schedule_changed();
        }
    }

    fn path_relevance(&self, target: &WatchTarget, path: &Path) -> (bool, bool) {
        let path = to_host_path(path);
        match target {
            WatchTarget::Workspace => {
                relative_posix(self.root.as_path(), &path).map_or((true, true), |relative| {
                    let relevance = workspace_relevance(&relative);
                    (relevance.changed, relevance.invalidate)
                })
            }
            WatchTarget::MetadataDirectory(directory) => (
                relative_posix(directory, &path)
                    .is_none_or(|relative| is_relevant_git_metadata(&relative)),
                true,
            ),
        }
    }

    fn schedule_changed(&self) {
        let mut state = lock(&self.debounce_state);
        if state.stopped {
            return;
        }
        state.deadline = Some(Instant::now() + self.debounce);
        self.debounce_signal.notify_all();
    }

    fn run_worker(self: Arc<Self>) {
        loop {
            let fire = {
                let mut state = lock(&self.debounce_state);
                loop {
                    if state.stopped {
                        return;
                    }
                    match state.deadline {
                        None => {
                            state = self
                                .debounce_signal
                                .wait(state)
                                .unwrap_or_else(|error| error.into_inner());
                        }
                        Some(deadline) => {
                            let now = Instant::now();
                            if now >= deadline {
                                state.deadline = None;
                                break true;
                            }
                            let remaining = deadline.saturating_duration_since(now);
                            let (next, _) = self
                                .debounce_signal
                                .wait_timeout(state, remaining)
                                .unwrap_or_else(|error| error.into_inner());
                            state = next;
                        }
                    }
                }
            };
            if fire {
                let _guard = read_guard(&self.lifetime);
                if self.stopped.load(Ordering::Acquire) {
                    return;
                }
                (self.sink)(WatchEvent::Changed {
                    root: self.root.as_path().to_path_buf(),
                });
            }
        }
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        {
            let mut state = lock(&self.debounce_state);
            state.stopped = true;
            self.debounce_signal.notify_all();
        }
        let _guard = write_guard(&self.lifetime);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn filters_noise_and_non_metadata_git_paths() {
        for noise in NOISE_DIRECTORIES {
            assert!(!is_relevant_change(&format!("{noise}/file.js")));
            assert!(!is_relevant_change(&format!("src/{noise}/nested/file.js")));
            assert!(!is_relevant_change(&format!("{noise}\\file.js")));
        }
        assert!(!is_relevant_change(".git/objects/ab/cd"));
        assert!(!is_relevant_change(".git/config"));
        assert!(!is_relevant_change(".git/logs/HEAD"));
        assert!(!is_relevant_change(".git/refsx"));
        assert!(!is_relevant_change(".plangent"));
        assert!(!is_relevant_change(".plangent/T-1/architecture.md"));
        assert!(!is_relevant_change(".plangent\\T-1\\plan.md"));

        assert!(is_relevant_change("src/main.ts"));
        assert!(is_relevant_change("src/.plangent/keep.ts"));
        assert!(is_relevant_change(".gitignore"));
        assert!(is_relevant_change(".git/info/exclude"));
        assert!(is_relevant_change(".git\\info\\exclude"));
        assert!(is_relevant_change(".git/HEAD"));
        assert!(is_relevant_change(".git\\HEAD"));
        assert!(is_relevant_change(".git/index"));
        assert!(is_relevant_change(".git/index.lock"));
        assert!(is_relevant_change(".git/packed-refs"));
        assert!(is_relevant_change(".git/refs"));
        assert!(is_relevant_change(".git/refs/heads/main"));
        assert!(is_relevant_change(".git/MERGE_HEAD"));
        assert!(is_relevant_change(".git/CHERRY_PICK_HEAD"));
        assert!(is_relevant_change(".git/REVERT_HEAD"));
        assert!(is_relevant_change(".git/rebase-merge/head-name"));
        assert!(is_relevant_change(".git/rebase-apply/next"));
    }

    #[test]
    fn parses_gitdir_pointer_lines() {
        assert_eq!(
            parse_gitdir("gitdir: ../repo.git/worktrees/task\n"),
            Some("../repo.git/worktrees/task".to_owned())
        );
        assert_eq!(
            parse_gitdir("noise\r\ngitdir:   /tmp/gitdir  \r\n"),
            Some("/tmp/gitdir".to_owned())
        );
        assert_eq!(parse_gitdir("gitdir:   \n"), None);
        assert_eq!(parse_gitdir("gitdir:\n"), None);
        assert_eq!(parse_gitdir("gitdir"), None);
        assert_eq!(parse_gitdir(""), None);
    }

    #[test]
    fn detects_local_dot_git_directory_and_pointer() {
        let root = TempDir::new().expect("root");
        fs::create_dir_all(root.path().join(".git")).expect("create .git");
        let detected = local_git_directory(root.path()).expect("git directory");
        let expected = to_host_path(&fs::canonicalize(root.path().join(".git")).expect("canon"));
        assert!(same_path(&detected, &expected));

        let worktree = TempDir::new().expect("worktree");
        let git_dir = worktree.path().join("meta");
        fs::create_dir_all(&git_dir).expect("create gitdir");
        let pointer = format!("gitdir: {}\r\n", git_dir.display());
        fs::write(worktree.path().join(".git"), pointer).expect("write .git file");
        let detected = local_git_directory(worktree.path()).expect("pointer git directory");
        let expected = to_host_path(&fs::canonicalize(&git_dir).expect("canon"));
        assert!(same_path(&detected, &expected));

        fs::remove_file(worktree.path().join(".git")).expect("remove .git");
        fs::write(worktree.path().join(".git"), "gitdir: meta\n").expect("relative pointer");
        let detected = local_git_directory(worktree.path()).expect("relative git directory");
        assert!(same_path(&detected, &expected));

        let empty = TempDir::new().expect("empty");
        assert!(local_git_directory(empty.path()).is_none());
    }

    #[test]
    fn strips_path_prefixes_with_host_case_rules() {
        let base = Path::new("/work/tree");
        assert_eq!(
            relative_posix(base, Path::new("/work/tree/src/main.ts")),
            Some("src/main.ts".to_owned())
        );
        assert_eq!(relative_posix(base, base), Some(String::new()));
        assert_eq!(relative_posix(base, Path::new("/work/other/main.ts")), None);
        assert!(is_inside(base, Path::new("/work/tree/src")));
        assert!(!is_inside(base, Path::new("/work/tree-other")));
    }
}
