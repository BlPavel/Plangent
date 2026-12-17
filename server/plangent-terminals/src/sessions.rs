//! Thread-safe registry and lifecycle of interactive terminals.
//!
//! The registry keeps terminal metadata and its PTY session in memory. Every
//! long operating system operation (`spawn`, `kill_process_tree`,
//! `child_processes_of`) runs without the registry lock, so a slow process-tree
//! scan never blocks listing or writing to other terminals.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::api::{ProcessTree, Sessions};
use crate::contract::{
    CreateTerminalRequest, EventSink, RunningTerminalInfo, ShellInfo, TerminalError,
    TerminalFilter, TerminalId, TerminalInfo, TerminalResult, TerminalSize, TerminalSnapshot,
    TerminalStatus, WorkspaceFilter,
};
use crate::process_tree::SystemProcessTree;
use crate::pty::{self, PtySession};

/// Maximum number of characters kept in a terminal title.
const TITLE_MAX_CHARS: usize = 100;

/// Registry of interactive terminals of one `Terminals` instance.
#[derive(Clone)]
pub struct SessionRegistry {
    state: Arc<RegistryState>,
}

/// Shared state of the registry.
struct RegistryState {
    entries: RwLock<HashMap<TerminalId, Arc<TerminalEntry>>>,
    /// Shells detected once when the module is created.
    shells: Vec<ShellInfo>,
    on_event: EventSink,
    process_tree: SystemProcessTree,
    /// Registration order, so `list` keeps the order terminals were opened in.
    next_seq: AtomicU64,
}

/// One registered terminal: immutable metadata plus its replaceable PTY.
struct TerminalEntry {
    seq: u64,
    id: TerminalId,
    project_id: String,
    workspace_id: Option<String>,
    /// Shell used to create and restart the PTY.
    shell: ShellInfo,
    /// Optional command run in that shell; a restart runs it again.
    command: Option<String>,
    cwd: PathBuf,
    title: Mutex<String>,
    /// `None` only while a restart moves the session between two PTYs.
    session: Mutex<Option<PtySession>>,
    /// Serializes `restart` and `close`, which both own the PTY transition.
    lifecycle: AsyncMutex<()>,
}

impl SessionRegistry {
    /// Creates an empty registry with the detected shells and the event sink.
    pub fn new(
        shells: Vec<ShellInfo>,
        on_event: EventSink,
        process_tree: SystemProcessTree,
    ) -> Self {
        Self {
            state: Arc::new(RegistryState {
                entries: RwLock::new(HashMap::new()),
                shells,
                on_event,
                process_tree,
                next_seq: AtomicU64::new(0),
            }),
        }
    }

    fn entry(&self, id: &TerminalId) -> TerminalResult<Arc<TerminalEntry>> {
        lock_read(&self.state.entries)
            .get(id)
            .cloned()
            .ok_or_else(|| not_found(id))
    }

    fn is_registered(&self, entry: &Arc<TerminalEntry>) -> bool {
        lock_read(&self.state.entries)
            .get(&entry.id)
            .is_some_and(|current| Arc::ptr_eq(current, entry))
    }

    /// Closes every given entry in parallel, without the registry lock.
    ///
    /// An entry is removed from the registry only after its PTY has been
    /// stopped. If the operating system refuses to stop a process, the entry
    /// stays registered, so a repeated close can try again.
    async fn close_entries(&self, entries: Vec<Arc<TerminalEntry>>) -> TerminalResult<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let process_tree = self.state.process_tree;
        let mut tasks = JoinSet::new();
        for entry in entries {
            tasks.spawn(async move {
                let result = close_entry(&process_tree, &entry).await;
                (entry, result)
            });
        }

        let mut first_error = None;
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok((entry, Ok(()))) => {
                    lock_write(&self.state.entries).remove(&entry.id);
                }
                Ok((_entry, Err(error))) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(TerminalError::Io {
                            message: error.to_string(),
                        });
                    }
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

/// Stops the PTY of `entry` under its lifecycle lock. The session is only
/// cloned, so a failed stop leaves the terminal usable for a retry.
async fn close_entry(
    process_tree: &SystemProcessTree,
    entry: &Arc<TerminalEntry>,
) -> TerminalResult<()> {
    let _lifecycle = entry.lifecycle.lock().await;
    let session = lock_mutex(&entry.session).clone();
    match session {
        Some(session) => kill_session(process_tree, session).await,
        None => Ok(()),
    }
}

impl Sessions for SessionRegistry {
    fn create(&self, request: CreateTerminalRequest) -> TerminalResult<TerminalInfo> {
        let shell =
            select_shell(&self.state.shells, request.shell.as_deref()).ok_or_else(|| {
                TerminalError::InvalidInput {
                    message: "Не найдено ни одной оболочки".to_owned(),
                }
            })?;
        let size = TerminalSize {
            cols: request.cols.unwrap_or(pty::DEFAULT_COLS),
            rows: request.rows.unwrap_or(pty::DEFAULT_ROWS),
        };
        let id = new_terminal_id();
        let command = request
            .command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(str::to_owned);
        let base_title = initial_title(request.title.as_deref(), &shell.name);

        // Spawning is the slow part; the registry lock is taken only to reserve
        // the title and store the finished entry.
        let session = PtySession::spawn(
            id.clone(),
            &shell,
            command.as_deref(),
            &request.cwd,
            size,
            &request.env,
            Arc::clone(&self.state.on_event),
        )?;

        let mut entries = lock_write(&self.state.entries);
        let taken = entries
            .values()
            .filter(|entry| entry.project_id == request.project_id)
            .map(|entry| entry.title())
            .collect::<HashSet<_>>();
        let seq = self.state.next_seq.fetch_add(1, Ordering::Relaxed);
        let entry = Arc::new(TerminalEntry {
            seq,
            id: id.clone(),
            project_id: request.project_id,
            workspace_id: request.workspace_id,
            shell,
            command,
            cwd: request.cwd,
            title: Mutex::new(next_title(&taken, &base_title)),
            session: Mutex::new(Some(session)),
            lifecycle: AsyncMutex::new(()),
        });
        let info = entry.info();
        entries.insert(id, entry);
        Ok(info)
    }

    fn list(&self, filter: TerminalFilter) -> Vec<TerminalInfo> {
        let mut infos = {
            let entries = lock_read(&self.state.entries);
            entries
                .values()
                .filter(|entry| {
                    matches_filter(&entry.project_id, entry.workspace_id.as_deref(), &filter)
                })
                .map(|entry| (entry.seq, entry.info()))
                .collect::<Vec<_>>()
        };
        infos.sort_by_key(|(seq, _)| *seq);
        infos.into_iter().map(|(_, info)| info).collect()
    }

    fn get(&self, id: &TerminalId) -> Option<TerminalInfo> {
        lock_read(&self.state.entries)
            .get(id)
            .map(|entry| entry.info())
    }

    fn rename(&self, id: &TerminalId, title: String) -> TerminalResult<TerminalInfo> {
        let entry = self.entry(id)?;
        let next = {
            let current = lock_mutex(&entry.title);
            normalize_title(&current, &title)
        };
        *lock_mutex(&entry.title) = next;
        Ok(entry.info())
    }

    fn snapshot(&self, id: &TerminalId) -> TerminalResult<TerminalSnapshot> {
        let entry = self.entry(id)?;
        let result = match lock_mutex(&entry.session).as_ref() {
            Some(session) => session.snapshot(),
            None => Ok(TerminalSnapshot {
                buffer: String::new(),
                exit_code: None,
                instance_id: None,
                last_seq: 0,
            }),
        };
        result
    }

    fn write(&self, id: &TerminalId, data: &str) -> TerminalResult<()> {
        let entry = self.entry(id)?;
        let result = match lock_mutex(&entry.session).as_ref() {
            Some(session) => session.write(data),
            None => Ok(()),
        };
        result
    }

    fn resize(&self, id: &TerminalId, size: TerminalSize) -> TerminalResult<()> {
        let entry = self.entry(id)?;
        let result = match lock_mutex(&entry.session).as_ref() {
            Some(session) => session.resize(size),
            None => pty::validate_size(size),
        };
        result
    }

    fn clear_buffer(&self, id: &TerminalId) -> TerminalResult<TerminalInfo> {
        let entry = self.entry(id)?;
        if let Some(session) = lock_mutex(&entry.session).as_ref() {
            session.clear_buffer()?;
        }
        Ok(entry.info())
    }

    async fn restart(
        &self,
        id: &TerminalId,
        env: HashMap<String, String>,
    ) -> TerminalResult<TerminalInfo> {
        let entry = self.entry(id)?;
        let _lifecycle = entry.lifecycle.lock().await;
        if !self.is_registered(&entry) {
            return Err(not_found(id));
        }

        let old = lock_mutex(&entry.session).take();
        if let Some(session) = old {
            kill_session(&self.state.process_tree, session).await?;
        }

        // The buffer and exit code belong to the old PTY, so the new session
        // starts with an empty buffer and without an exit code.
        let session = PtySession::spawn(
            entry.id.clone(),
            &entry.shell,
            entry.command.as_deref(),
            &entry.cwd,
            pty::DEFAULT_SIZE,
            &env,
            Arc::clone(&self.state.on_event),
        )?;
        *lock_mutex(&entry.session) = Some(session);
        Ok(entry.info())
    }

    async fn close(&self, id: &TerminalId) -> TerminalResult<()> {
        let Some(entry) = lock_read(&self.state.entries).get(id).cloned() else {
            return Ok(());
        };
        close_entry(&self.state.process_tree, &entry).await?;
        lock_write(&self.state.entries).remove(id);
        Ok(())
    }

    async fn close_workspace(&self, workspace_id: &str) -> TerminalResult<()> {
        let entries = lock_read(&self.state.entries)
            .values()
            .filter(|entry| entry.workspace_id.as_deref() == Some(workspace_id))
            .cloned()
            .collect::<Vec<_>>();
        self.close_entries(entries).await
    }

    async fn shutdown(&self) -> TerminalResult<()> {
        let entries = lock_read(&self.state.entries)
            .values()
            .cloned()
            .collect::<Vec<_>>();
        self.close_entries(entries).await
    }

    async fn running_in_project(
        &self,
        project_id: &str,
    ) -> TerminalResult<Vec<RunningTerminalInfo>> {
        let live = {
            let entries = lock_read(&self.state.entries);
            entries
                .values()
                .filter(|entry| entry.project_id == project_id)
                .filter_map(|entry| {
                    let session = lock_mutex(&entry.session);
                    let session = session.as_ref()?;
                    if session.exit_code().is_some() {
                        return None;
                    }
                    Some((Arc::clone(entry), session.pid()?))
                })
                .collect::<Vec<_>>()
        };

        let pids = live.iter().map(|(_, pid)| *pid).collect::<Vec<_>>();
        let children = self.state.process_tree.child_processes_of(&pids).await?;
        Ok(live
            .into_iter()
            .filter_map(|(entry, pid)| {
                let processes = children.get(&pid).cloned().unwrap_or_default();
                if processes.is_empty() {
                    return None;
                }
                Some(RunningTerminalInfo {
                    id: entry.id.clone(),
                    title: entry.title(),
                    workspace_id: entry.workspace_id.clone(),
                    processes,
                })
            })
            .collect())
    }

    async fn viewing_warnings(
        &self,
        project_id: &str,
        workspace_id: Option<&str>,
    ) -> TerminalResult<Vec<RunningTerminalInfo>> {
        let running = self.running_in_project(project_id).await?;
        Ok(warnings_from(running, workspace_id))
    }
}

impl TerminalEntry {
    fn title(&self) -> String {
        lock_mutex(&self.title).clone()
    }

    fn info(&self) -> TerminalInfo {
        let title = self.title();
        let (status, exit_code) = match lock_mutex(&self.session).as_ref() {
            Some(session) => match session.exit_code() {
                Some(exit_code) => (TerminalStatus::Exited, Some(exit_code)),
                None => (TerminalStatus::Running, None),
            },
            None => (TerminalStatus::Exited, None),
        };
        TerminalInfo {
            id: self.id.clone(),
            project_id: self.project_id.clone(),
            workspace_id: self.workspace_id.clone(),
            title,
            shell: self.shell.id.clone(),
            cwd: self.cwd.clone(),
            status,
            exit_code,
        }
    }
}

/// Stops the PTY process tree and then the shell process itself.
async fn kill_session(process_tree: &SystemProcessTree, session: PtySession) -> TerminalResult<()> {
    if session.exit_code().is_none() {
        if let Some(pid) = session.pid() {
            process_tree.kill_process_tree(pid).await?;
        }
        session.kill();
    }
    Ok(())
}

fn not_found(id: &TerminalId) -> TerminalError {
    TerminalError::NotFound { id: id.0.clone() }
}

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Terminal identifier in the `shell-<uuid>` format.
fn new_terminal_id() -> TerminalId {
    TerminalId(format!("shell-{}", Uuid::new_v4()))
}

/// Shell from the detected list: the requested one, or the default (first).
fn select_shell(shells: &[ShellInfo], requested: Option<&str>) -> Option<ShellInfo> {
    requested
        .and_then(|id| shells.iter().find(|shell| shell.id == id).cloned())
        .or_else(|| shells.first().cloned())
}

/// Next tab title for `name`: `pwsh`, `pwsh 2`, … reusing the lowest free
/// number within the project.
fn next_title(taken: &HashSet<String>, name: &str) -> String {
    if !taken.contains(name) {
        return name.to_owned();
    }
    let mut number = 2;
    loop {
        let candidate = format!("{name} {number}");
        if !taken.contains(&candidate) {
            return candidate;
        }
        number += 1;
    }
}

/// Initial title of a new terminal: the requested title when non-blank (trimmed
/// and limited by characters), otherwise the shell name.
fn initial_title(requested: Option<&str>, shell_name: &str) -> String {
    requested
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(|title| title.chars().take(TITLE_MAX_CHARS).collect())
        .unwrap_or_else(|| shell_name.to_owned())
}

/// New title: trims spaces, keeps the current title for a blank request and
/// limits the result to [`TITLE_MAX_CHARS`] characters (not bytes).
fn normalize_title(current: &str, requested: &str) -> String {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return current.to_owned();
    }
    trimmed.chars().take(TITLE_MAX_CHARS).collect()
}

/// Whether a terminal belongs to the filtered project and workspace.
fn matches_filter(project_id: &str, workspace_id: Option<&str>, filter: &TerminalFilter) -> bool {
    if let Some(project) = filter.project_id.as_deref() {
        if project != project_id {
            return false;
        }
    }
    match &filter.workspace {
        WorkspaceFilter::Any => true,
        WorkspaceFilter::RootOnly => workspace_id.is_none(),
        WorkspaceFilter::Workspace(id) => workspace_id == Some(id.as_str()),
    }
}

/// Terminals with running processes outside the viewed workspace. Empty
/// process lists never produce a warning.
fn warnings_from(
    running: Vec<RunningTerminalInfo>,
    workspace_id: Option<&str>,
) -> Vec<RunningTerminalInfo> {
    running
        .into_iter()
        .filter(|terminal| terminal.workspace_id.as_deref() != workspace_id)
        .filter(|terminal| !terminal.processes.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::ChildProcessInfo;

    fn shell(id: &str, name: &str) -> ShellInfo {
        ShellInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            label: name.to_owned(),
            command: format!("{id}.exe"),
            args: Vec::new(),
        }
    }

    fn taken(titles: &[&str]) -> HashSet<String> {
        titles.iter().map(|title| (*title).to_owned()).collect()
    }

    fn running(id: &str, workspace_id: Option<&str>, processes: &[u32]) -> RunningTerminalInfo {
        RunningTerminalInfo {
            id: TerminalId(id.to_owned()),
            title: id.to_owned(),
            workspace_id: workspace_id.map(str::to_owned),
            processes: processes
                .iter()
                .map(|pid| ChildProcessInfo {
                    pid: *pid,
                    name: "process".to_owned(),
                })
                .collect(),
        }
    }

    #[test]
    fn starts_with_the_shell_name() {
        assert_eq!(next_title(&taken(&[]), "pwsh"), "pwsh");
        assert_eq!(next_title(&taken(&["bash"]), "pwsh"), "pwsh");
    }

    #[test]
    fn numbers_new_tabs_and_reuses_the_lowest_free_number() {
        assert_eq!(next_title(&taken(&["pwsh"]), "pwsh"), "pwsh 2");
        assert_eq!(
            next_title(&taken(&["pwsh", "pwsh 2", "pwsh 4"]), "pwsh"),
            "pwsh 3"
        );
        assert_eq!(
            next_title(&taken(&["pwsh", "pwsh 2", "pwsh 3"]), "pwsh"),
            "pwsh 4"
        );
    }

    #[test]
    fn reuses_a_number_freed_by_a_removed_or_renamed_tab() {
        // "pwsh 2" was closed, "pwsh 3" is still open.
        assert_eq!(next_title(&taken(&["pwsh", "pwsh 3"]), "pwsh"), "pwsh 2");
        // "pwsh" was renamed, so the bare name is free again.
        assert_eq!(next_title(&taken(&["Мой терминал"]), "pwsh"), "pwsh");
    }

    #[test]
    fn trims_a_requested_title() {
        assert_eq!(normalize_title("pwsh", "  Мой терминал  "), "Мой терминал");
    }

    #[test]
    fn chooses_the_initial_title_from_the_request_or_shell_name() {
        assert_eq!(initial_title(Some("  dev  "), "pwsh"), "dev");
        assert_eq!(initial_title(Some("   "), "pwsh"), "pwsh");
        assert_eq!(initial_title(None, "bash"), "bash");
        assert_eq!(
            initial_title(Some(&"я".repeat(150)), "pwsh")
                .chars()
                .count(),
            TITLE_MAX_CHARS
        );
    }

    #[test]
    fn keeps_the_previous_title_when_the_request_is_blank() {
        assert_eq!(normalize_title("pwsh", ""), "pwsh");
        assert_eq!(normalize_title("pwsh", "   \t "), "pwsh");
    }

    #[test]
    fn limits_the_title_by_characters_not_bytes() {
        let long = "я".repeat(TITLE_MAX_CHARS + 50);
        let title = normalize_title("pwsh", &long);
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS);
        assert!(title.chars().all(|character| character == 'я'));

        let short = "🚀".repeat(TITLE_MAX_CHARS);
        assert_eq!(
            normalize_title("pwsh", &short).chars().count(),
            TITLE_MAX_CHARS
        );
    }

    #[test]
    fn filters_by_project_and_workspace() {
        let any = TerminalFilter {
            project_id: Some("project-1".to_owned()),
            workspace: WorkspaceFilter::Any,
        };
        assert!(matches_filter("project-1", None, &any));
        assert!(matches_filter("project-1", Some("ws-1"), &any));
        assert!(!matches_filter("project-2", Some("ws-1"), &any));

        let root = TerminalFilter {
            project_id: None,
            workspace: WorkspaceFilter::RootOnly,
        };
        assert!(matches_filter("project-1", None, &root));
        assert!(!matches_filter("project-1", Some("ws-1"), &root));

        let workspace = TerminalFilter {
            project_id: None,
            workspace: WorkspaceFilter::Workspace("ws-1".to_owned()),
        };
        assert!(matches_filter("project-1", Some("ws-1"), &workspace));
        assert!(!matches_filter("project-1", Some("ws-2"), &workspace));
        assert!(!matches_filter("project-1", None, &workspace));
    }

    #[test]
    fn warnings_skip_the_viewed_workspace_and_empty_process_lists() {
        let running = vec![
            running("shell-root", None, &[10]),
            running("shell-ws-1", Some("ws-1"), &[11]),
            running("shell-ws-2", Some("ws-2"), &[12]),
            running("shell-ws-2-idle", Some("ws-2"), &[]),
        ];

        let from_root = warnings_from(running.clone(), None);
        let ids = from_root
            .iter()
            .map(|terminal| terminal.id.0.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["shell-ws-1", "shell-ws-2"]);

        let from_ws_1 = warnings_from(running.clone(), Some("ws-1"));
        let ids = from_ws_1
            .iter()
            .map(|terminal| terminal.id.0.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["shell-root", "shell-ws-2"]);

        let from_ws_2 = warnings_from(running, Some("ws-2"));
        let ids = from_ws_2
            .iter()
            .map(|terminal| terminal.id.0.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["shell-root", "shell-ws-1"]);
    }

    #[test]
    fn selects_the_requested_shell_or_the_first_one() {
        let shells = vec![shell("pwsh", "pwsh"), shell("cmd", "cmd")];

        assert_eq!(
            select_shell(&shells, None).map(|shell| shell.id),
            Some("pwsh".to_owned())
        );
        assert_eq!(
            select_shell(&shells, Some("missing")).map(|shell| shell.id),
            Some("pwsh".to_owned())
        );
        assert_eq!(
            select_shell(&shells, Some("cmd")).map(|shell| shell.id),
            Some("cmd".to_owned())
        );
        assert!(select_shell(&[], None).is_none());
    }

    #[test]
    fn generates_unique_shell_prefixed_identifiers() {
        let first = new_terminal_id();
        let second = new_terminal_id();
        assert_ne!(first, second);
        assert!(first.0.starts_with("shell-"));
        let uuid = first.0.strip_prefix("shell-").expect("shell prefix");
        assert!(Uuid::parse_str(uuid).is_ok());
    }
}
