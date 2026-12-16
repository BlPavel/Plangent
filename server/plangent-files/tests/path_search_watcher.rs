//! Public API tests of fuzzy path search and the filesystem watcher.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use plangent_files::{
    Files, FilesError, PathSearch, PathSearchQuery, WatchEvent, WatchEventSink, WatchId,
    WatchOptions, Watcher,
};
use plangent_utils::paths::same_path;
use tempfile::TempDir;

const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct EventLog {
    events: Mutex<Vec<WatchEvent>>,
    signal: Condvar,
}

impl EventLog {
    fn sink(self: &Arc<Self>) -> WatchEventSink {
        let log = Arc::clone(self);
        Arc::new(move |event| {
            let mut events = log.events.lock().unwrap_or_else(|error| error.into_inner());
            events.push(event);
            log.signal.notify_all();
        })
    }

    fn snapshot(&self) -> Vec<WatchEvent> {
        self.events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn total(&self) -> usize {
        self.events
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }

    fn invalidated(&self) -> usize {
        count_events(&self.snapshot(), is_invalidated)
    }

    fn changed(&self) -> usize {
        count_events(&self.snapshot(), is_changed)
    }

    fn wait_for(&self, predicate: impl Fn(&[WatchEvent]) -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut events = self
            .events
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        loop {
            if predicate(&events) {
                return true;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self
                .signal
                .wait_timeout(events, remaining)
                .unwrap_or_else(|error| error.into_inner());
            events = next;
        }
    }

    fn wait_invalidated_after(&self, baseline: usize, timeout: Duration) -> bool {
        self.wait_for(
            |events| count_events(events, is_invalidated) > baseline,
            timeout,
        )
    }

    fn wait_changed_after(&self, baseline: usize, timeout: Duration) -> bool {
        self.wait_for(
            |events| count_events(events, is_changed) > baseline,
            timeout,
        )
    }
}

fn is_invalidated(event: &WatchEvent) -> bool {
    matches!(event, WatchEvent::Invalidated { .. })
}

fn is_changed(event: &WatchEvent) -> bool {
    matches!(event, WatchEvent::Changed { .. })
}

fn count_events(events: &[WatchEvent], predicate: fn(&WatchEvent) -> bool) -> usize {
    events.iter().filter(|event| predicate(event)).count()
}

fn event_root(event: &WatchEvent) -> &Path {
    match event {
        WatchEvent::Invalidated { root } | WatchEvent::Changed { root } => root,
    }
}

fn write(root: &Path, relative: &str, content: &str) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("create parent directory");
    }
    std::fs::write(full, content).expect("write file");
}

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

fn watch_options(
    debounce_ms: u64,
    watch_git_metadata: bool,
    extra_paths: Vec<PathBuf>,
) -> WatchOptions {
    WatchOptions {
        debounce_ms: Some(debounce_ms),
        watch_git_metadata: Some(watch_git_metadata),
        extra_paths,
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

/// Lets FSEvents assign IDs to setup writes before the watch starts, so they
/// cannot be delivered as fresh events after the watcher begins.
async fn flush_setup_writes() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn path_search_returns_top_level_ranking_and_limits() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "README.md", "x");
    write(root, "app/main.ts", "x");
    write(root, "docs/guide.md", "x");
    write(root, "package.json", "{}");
    write(root, "src/App.tsx", "x");
    write(root, "src/app.ts", "x");
    write(root, "src/application.md", "x");
    write(root, "src/myapp.ts", "x");

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let search = files.path_search();

    let top = search.find_paths(root, query("")).await.expect("top level");
    let summary: Vec<(&str, bool)> = top
        .iter()
        .map(|item| (item.path.as_str(), item.dir))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("app/", true),
            ("docs/", true),
            ("src/", true),
            ("package.json", false),
            ("README.md", false),
        ]
    );

    let ranked = search.find_paths(root, query("app")).await.expect("ranked");
    let paths: Vec<&str> = ranked.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            "app/",
            "src/app.ts",
            "src/App.tsx",
            "src/application.md",
            "src/myapp.ts",
            "app/main.ts",
        ]
    );
    assert!(ranked[0].dir);
    assert!(ranked[1..].iter().all(|item| !item.dir));

    let exact = search
        .find_paths(root, query("APP.TSX"))
        .await
        .expect("case-insensitive score");
    assert_eq!(exact[0].path, "src/App.tsx");

    let limited = search
        .find_paths(root, query_with_limit("", 2))
        .await
        .expect("limited");
    let paths: Vec<&str> = limited.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(paths, vec!["app/", "docs/"]);

    let none = search
        .find_paths(root, query_with_limit("", 0))
        .await
        .expect("zero limit");
    assert!(none.is_empty());

    let exact_only = search
        .find_paths(root, query("src/app.ts"))
        .await
        .expect("exact excluded");
    assert!(exact_only.iter().all(|item| item.path != "src/app.ts"));

    let backslashes = search
        .find_paths(root, query("src\\App"))
        .await
        .expect("normalized query");
    assert!(backslashes.iter().any(|item| item.path == "src/App.tsx"));
}

#[tokio::test]
async fn path_search_orders_top_level_entries_by_locale() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "Zebra.ts", "x");
    write(root, "apple.ts", "x");
    let files = Files::new(Arc::new(|_event: WatchEvent| {}));
    let top = files
        .path_search()
        .find_paths(root, query(""))
        .await
        .expect("top level");
    let paths: Vec<&str> = top.iter().map(|item| item.path.as_str()).collect();
    assert_eq!(paths, vec!["apple.ts", "Zebra.ts"]);
}

#[tokio::test]
async fn path_search_cache_clears_on_invalidate_and_skips_noise() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "node_modules/pkg/index.js", "x");
    write(root, "src/app.ts", "x");

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let search = files.path_search();

    assert!(search
        .find_paths(root, query("index"))
        .await
        .expect("noise hidden")
        .is_empty());
    let found = search.find_paths(root, query("app")).await.expect("app");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "src/app.ts");

    write(root, "src/new.ts", "x");
    assert!(
        search
            .find_paths(root, query("new"))
            .await
            .expect("cached index")
            .is_empty(),
        "the index is cached until invalidated"
    );

    search.invalidate(root);
    let found = search.find_paths(root, query("new")).await.expect("new");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "src/new.ts");

    let error = search
        .find_paths(&root.join("missing"), query("x"))
        .await
        .expect_err("missing root");
    assert!(matches!(error, FilesError::NotFound { .. }));
}

#[tokio::test]
async fn watcher_debounces_series_of_writes_into_one_changed() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "file.txt", "initial");
    flush_setup_writes().await;

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let watcher = files.watcher();
    let registration = watcher
        .watch(root, watch_options(250, false, Vec::new()))
        .expect("watch");
    assert!(same_path(
        &registration.root,
        &std::fs::canonicalize(root).expect("canonical root")
    ));
    assert!(registration.recursive);
    settle().await;
    let changed_baseline = log.changed();
    let invalidated_baseline = log.invalidated();

    for index in 0..3 {
        tokio::time::sleep(Duration::from_millis(30)).await;
        write(root, "file.txt", &format!("change {index}"));
    }
    assert!(
        log.wait_changed_after(changed_baseline, WAIT_TIMEOUT),
        "expected a changed event"
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        log.changed(),
        changed_baseline + 1,
        "a series of writes must produce one changed event"
    );
    assert!(log.invalidated() > invalidated_baseline);
    let events = log.snapshot();
    assert!(events
        .iter()
        .all(|event| same_path(event_root(event), &registration.root)));

    watcher.unwatch(&registration.id);
}

#[tokio::test]
async fn watcher_invalidates_caches_immediately_before_debounced_changed() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "old.txt", "old");
    flush_setup_writes().await;

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let search = files.path_search();
    let watcher = files.watcher();
    let found = search.find_paths(root, query("old")).await.expect("prime");
    assert_eq!(found.len(), 1);

    let registration = watcher
        .watch(root, watch_options(1500, false, Vec::new()))
        .expect("watch");
    settle().await;
    let changed_baseline = log.changed();
    let invalidated_baseline = log.invalidated();

    write(root, "new.txt", "new");
    assert!(
        log.wait_invalidated_after(invalidated_baseline, WAIT_TIMEOUT),
        "invalidated must arrive without waiting for debounce"
    );
    assert_eq!(
        log.changed(),
        changed_baseline,
        "changed must wait for the debounce delay"
    );
    let found = search
        .find_paths(root, query("new"))
        .await
        .expect("search after invalidation");
    assert!(
        found.iter().any(|item| item.path == "new.txt"),
        "path search cache must be reset before the debounce expires"
    );

    assert!(
        log.wait_changed_after(changed_baseline, WAIT_TIMEOUT),
        "debounced changed event"
    );
    assert_eq!(log.changed(), changed_baseline + 1);

    watcher.unwatch(&registration.id);
}

#[tokio::test]
async fn watcher_ignores_service_task_files_and_noise_directories() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "src/main.ts", "initial");
    write(root, ".git/objects/ab/cd", "object");
    write(root, ".git/logs/HEAD", "log");
    flush_setup_writes().await;

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let watcher = files.watcher();
    let registration = watcher
        .watch(root, watch_options(120, false, Vec::new()))
        .expect("watch");
    settle().await;
    let baseline = log.total();

    for (relative, content) in [
        (".plangent/T-1/architecture.md", "architecture"),
        (".plangent/T-1/plan.md", "plan"),
        ("node_modules/pkg/index.js", "dependency"),
        ("dist/app.js", "build"),
        ("target/debug/app", "binary"),
        (".git/objects/cd/ef", "object"),
        (".git/logs/refs/heads/main", "log"),
    ] {
        write(root, relative, content);
    }
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        log.total(),
        baseline,
        "service task files and noise must not invalidate or notify"
    );

    write(root, "src/main.ts", "changed");
    assert!(
        log.wait_changed_after(0, WAIT_TIMEOUT),
        "a visible workspace change must still notify"
    );
    assert!(log.invalidated() > 0);

    watcher.unwatch(&registration.id);
}

#[tokio::test]
async fn watcher_shares_root_and_stops_after_last_unwatch() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "shared.txt", "zero");
    flush_setup_writes().await;

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let watcher = files.watcher();
    let first = watcher
        .watch(root, watch_options(100, false, Vec::new()))
        .expect("first watch");
    let second = watcher
        .watch(root, watch_options(100, false, Vec::new()))
        .expect("second watch");
    assert_ne!(first.id, second.id);
    assert!(same_path(&first.root, &second.root));
    assert_eq!(first.recursive, second.recursive);
    settle().await;
    let changed_baseline = log.changed();

    write(root, "shared.txt", "one");
    assert!(log.wait_changed_after(changed_baseline, WAIT_TIMEOUT));

    watcher.unwatch(&first.id);
    write(root, "shared.txt", "two");
    assert!(
        log.wait_changed_after(changed_baseline + 1, WAIT_TIMEOUT),
        "remaining registration keeps the shared watcher alive"
    );

    tokio::time::sleep(Duration::from_millis(250)).await;
    watcher.unwatch(&second.id);
    watcher.unwatch(&second.id);
    watcher.unwatch(&WatchId("missing".to_owned()));
    let total_before = log.total();
    let changed_before = log.changed();

    write(root, "shared.txt", "three");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        log.total(),
        total_before,
        "no events after the last registration is removed"
    );
    assert_eq!(log.changed(), changed_before);
}

#[tokio::test]
async fn watcher_observes_linked_worktree_gitdir_metadata() {
    let workspace = TempDir::new().expect("workspace");
    let git_metadata = TempDir::new().expect("git metadata");
    let root = workspace.path();
    let metadata = git_metadata.path();
    write(root, "src/main.ts", "x");
    write(metadata, "HEAD", "ref: refs/heads/main\n");
    write(metadata, "config", "[core]\n");
    std::fs::write(
        root.join(".git"),
        format!("gitdir: {}\r\n", metadata.display()),
    )
    .expect("write gitdir pointer");
    flush_setup_writes().await;

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let watcher = files.watcher();
    let registration = watcher
        .watch(root, watch_options(120, true, Vec::new()))
        .expect("watch");
    assert!(registration.recursive);
    settle().await;
    let changed_baseline = log.changed();

    tokio::time::sleep(Duration::from_millis(30)).await;
    write(metadata, "HEAD", "ref: refs/heads/feature\n");
    assert!(
        log.wait_changed_after(changed_baseline, WAIT_TIMEOUT),
        "gitdir metadata change must notify"
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    let changed_before_config = log.changed();
    let invalidated_before_config = log.invalidated();

    write(metadata, "config", "[core]\n\teditor = vim\n");
    assert!(
        log.wait_invalidated_after(invalidated_before_config, WAIT_TIMEOUT),
        "any metadata event publishes invalidated"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        log.changed(),
        changed_before_config,
        "irrelevant git metadata files must not emit changed"
    );

    watcher.unwatch(&registration.id);
}

#[tokio::test]
async fn watcher_observes_extra_paths() {
    let directory = TempDir::new().expect("root");
    let extra = TempDir::new().expect("extra");
    let root = directory.path();
    let extra_path = extra.path();
    write(root, "src/main.ts", "x");
    write(extra_path, "HEAD", "ref: refs/heads/main\n");
    flush_setup_writes().await;

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let watcher = files.watcher();
    let registration = watcher
        .watch(
            root,
            watch_options(
                100,
                false,
                vec![extra_path.to_path_buf(), extra_path.to_path_buf()],
            ),
        )
        .expect("watch");
    settle().await;
    let changed_baseline = log.changed();

    write(extra_path, "HEAD", "ref: refs/heads/feature\n");
    assert!(
        log.wait_changed_after(changed_baseline, WAIT_TIMEOUT),
        "extra path metadata change must notify"
    );

    watcher.unwatch(&registration.id);
}

#[tokio::test]
async fn watcher_shutdown_closes_all_active_watchers() {
    let directory = TempDir::new().expect("root");
    let root = directory.path();
    write(root, "file.txt", "zero");
    flush_setup_writes().await;

    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let watcher = files.watcher();
    let registration = watcher
        .watch(root, watch_options(100, false, Vec::new()))
        .expect("watch");
    settle().await;
    let changed_baseline = log.changed();

    write(root, "file.txt", "one");
    assert!(log.wait_changed_after(changed_baseline, WAIT_TIMEOUT));
    tokio::time::sleep(Duration::from_millis(250)).await;

    watcher.shutdown();
    watcher.shutdown();
    let total_before = log.total();
    let changed_before = log.changed();

    write(root, "file.txt", "two");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(log.total(), total_before, "shutdown must close watchers");
    assert_eq!(log.changed(), changed_before);
    watcher.unwatch(&registration.id);
}

#[tokio::test]
async fn watcher_rejects_missing_root() {
    let directory = TempDir::new().expect("root");
    let missing = directory.path().join("missing");
    let log = Arc::new(EventLog::default());
    let files = Files::new(log.sink());
    let result = files
        .watcher()
        .watch(&missing, watch_options(100, false, Vec::new()));
    assert!(matches!(result, Err(FilesError::NotFound { .. })));
}
