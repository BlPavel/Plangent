//! Traversal and termination of the operating system process tree.
//!
//! Every operation takes one snapshot of the process table through `sysinfo`
//! and runs inside [`tokio::task::spawn_blocking`]. The module never starts
//! `powershell.exe`, `taskkill.exe` or `ps`: on Windows processes are stopped
//! through the Win32 `TerminateProcess` API and on Unix through the `kill` and
//! `killpg` system calls, and a table scan never blocks the async runtime.

use std::collections::{HashMap, HashSet, VecDeque};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::api::ProcessTree;
use crate::contract::{ChildProcessInfo, TerminalError, TerminalResult};

/// One row of a process table snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcessRow {
    pid: u32,
    parent: Option<u32>,
    name: String,
}

/// Process-tree operations backed by `sysinfo`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemProcessTree;

impl SystemProcessTree {
    /// Creates the process-tree section of the terminals module.
    pub fn new() -> Self {
        Self
    }
}

impl ProcessTree for SystemProcessTree {
    async fn child_processes_of(
        &self,
        pids: &[u32],
    ) -> TerminalResult<HashMap<u32, Vec<ChildProcessInfo>>> {
        if pids.is_empty() {
            return Ok(HashMap::new());
        }
        let pids = pids.to_vec();
        tokio::task::spawn_blocking(move || {
            let rows = process_rows()?;
            Ok(children_by_root(&rows, &pids))
        })
        .await
        .map_err(join_error)?
    }

    async fn kill_process_tree(&self, pid: u32) -> TerminalResult<()> {
        tokio::task::spawn_blocking(move || kill_process_tree_blocking(pid))
            .await
            .map_err(join_error)?
    }
}

fn join_error(error: tokio::task::JoinError) -> TerminalError {
    TerminalError::Io {
        message: error.to_string(),
    }
}

/// Outcome of a stop attempt: the targets whose stop was not confirmed and the
/// first error the platform reported.
struct StopOutcome {
    unconfirmed: Vec<u32>,
    error: Option<TerminalError>,
}

/// Stops the descendants of `pid` and then the process itself.
///
/// The operation succeeds when every target is gone afterwards: a process that
/// has already exited is not a failure, but a live process the operating system
/// refused to stop is, so the caller can retry closing the workspace.
fn kill_process_tree_blocking(pid: u32) -> TerminalResult<()> {
    // Processes started with `detached: true` lead their own process group.
    // The group outlives its leader: once the leader exits, its children are
    // re-parented and a snapshot of PPID links no longer finds them, but they
    // still belong to the group and may hold the command's stdout/stderr.
    stop_process_group(pid);
    let targets = kill_order(&process_rows()?, pid);
    let outcome = stop_targets(pid, &targets);
    if outcome.unconfirmed.is_empty() {
        return Ok(());
    }
    // A refused stop may only mean that the process exited between the
    // snapshot and the call, so only processes still in a fresh table are
    // reported as failures.
    let survivors = surviving(&process_rows()?, &outcome.unconfirmed);
    if survivors.is_empty() {
        return Ok(());
    }
    Err(outcome.error.unwrap_or_else(|| TerminalError::Io {
        message: format!(
            "Не удалось завершить процессы: {}",
            survivors
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }))
}

/// Whole group first, best effort: a PID that does not lead a group has none.
#[cfg(unix)]
fn stop_process_group(pid: u32) {
    use nix::sys::signal::{killpg, Signal};
    use nix::unistd::Pid;

    let Ok(pid) = i32::try_from(pid) else {
        return;
    };
    let _ = killpg(Pid::from_raw(pid), Signal::SIGTERM);
}

/// Windows has no process groups in this sense; the tree snapshot covers it.
#[cfg(not(unix))]
fn stop_process_group(_pid: u32) {}

/// Stops the targets one by one, descendants first.
#[cfg(unix)]
fn stop_targets(_pid: u32, targets: &[u32]) -> StopOutcome {
    use nix::sys::signal::{kill, Signal};
    use nix::unistd::Pid;

    let mut unconfirmed = Vec::new();
    let mut error = None;
    // Deepest first, so a parent cannot spawn a replacement after its child is
    // gone. A process that has already exited is not a failure.
    for &target in targets {
        let Ok(raw) = i32::try_from(target) else {
            continue;
        };
        match kill(Pid::from_raw(raw), Signal::SIGKILL) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => {}
            Err(errno) => {
                unconfirmed.push(target);
                error.get_or_insert(TerminalError::Io {
                    message: format!("Не удалось завершить процесс {target}: {errno}"),
                });
            }
        }
    }
    StopOutcome { unconfirmed, error }
}

/// Windows terminates the whole tree through `TerminateProcess`; `sysinfo`
/// would start `taskkill.exe` once per PID instead.
///
/// `kill_tree` treats access denied as an already-finished process, so every
/// such target is checked against a fresh process table instead of trusting it.
#[cfg(windows)]
fn stop_targets(pid: u32, targets: &[u32]) -> StopOutcome {
    match kill_tree::blocking::kill_tree(pid) {
        Ok(outputs) => StopOutcome {
            unconfirmed: outputs
                .iter()
                .filter_map(|output| match output {
                    kill_tree::Output::MaybeAlreadyTerminated { process_id, .. } => {
                        Some(*process_id)
                    }
                    kill_tree::Output::Killed { .. } => None,
                })
                .collect(),
            error: None,
        },
        Err(error) => StopOutcome {
            unconfirmed: targets.to_vec(),
            error: Some(TerminalError::Io {
                message: format!("Не удалось завершить дерево процессов {pid}: {error}"),
            }),
        },
    }
}

fn snapshot_system() -> TerminalResult<System> {
    let mut system = System::new().map_err(|error| TerminalError::Io {
        message: error.to_string(),
    })?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    Ok(system)
}

fn process_rows() -> TerminalResult<Vec<ProcessRow>> {
    Ok(process_rows_from(&snapshot_system()?))
}

fn process_rows_from(system: &System) -> Vec<ProcessRow> {
    let mut rows = system
        .processes()
        .values()
        .map(|process| ProcessRow {
            pid: process.pid().as_u32(),
            parent: process.parent().map(Pid::as_u32),
            name: process.name().to_string_lossy().into_owned(),
        })
        .collect::<Vec<_>>();
    rows.sort_unstable_by_key(|row| row.pid);
    rows
}

/// Children of every requested PID from one snapshot. A PID that is absent from
/// the table still gets an entry with an empty list.
fn children_by_root(rows: &[ProcessRow], roots: &[u32]) -> HashMap<u32, Vec<ChildProcessInfo>> {
    let names = rows
        .iter()
        .map(|row| (row.pid, row.name.as_str()))
        .collect::<HashMap<_, _>>();
    roots
        .iter()
        .copied()
        .map(|root| {
            let children = descendant_pids(rows, root)
                .into_iter()
                .filter_map(|pid| {
                    names.get(&pid).map(|name| ChildProcessInfo {
                        pid,
                        name: (*name).to_owned(),
                    })
                })
                .collect();
            (root, children)
        })
        .collect()
}

/// Descendant PIDs of `root`, parents before children, without `root` itself.
/// The visited set stops cycles in a corrupt or racing process table.
fn descendant_pids(rows: &[ProcessRow], root: u32) -> Vec<u32> {
    let mut children_by_parent = HashMap::<u32, Vec<u32>>::new();
    for row in rows {
        if let Some(parent) = row.parent {
            children_by_parent.entry(parent).or_default().push(row.pid);
        }
    }
    for children in children_by_parent.values_mut() {
        children.sort_unstable();
    }

    let mut visited = HashSet::from([root]);
    let mut queue = VecDeque::from([root]);
    let mut descendants = Vec::new();
    while let Some(parent) = queue.pop_front() {
        let Some(children) = children_by_parent.get(&parent) else {
            continue;
        };
        for &child in children {
            if visited.insert(child) {
                descendants.push(child);
                queue.push_back(child);
            }
        }
    }
    descendants
}

/// Termination order: every descendant before its parent, `root` last.
fn kill_order(rows: &[ProcessRow], root: u32) -> Vec<u32> {
    let mut order = descendant_pids(rows, root);
    order.reverse();
    order.push(root);
    order
}

/// Targets of `pids` that are still present in `rows`. A process missing from
/// the table has exited, which is the desired outcome of a stop request.
fn surviving(rows: &[ProcessRow], pids: &[u32]) -> Vec<u32> {
    let present = rows.iter().map(|row| row.pid).collect::<HashSet<_>>();
    pids.iter()
        .copied()
        .filter(|pid| present.contains(pid))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, parent: Option<u32>, name: &str) -> ProcessRow {
        ProcessRow {
            pid,
            parent,
            name: name.to_owned(),
        }
    }

    fn pids(groups: &HashMap<u32, Vec<ChildProcessInfo>>, root: u32) -> Vec<u32> {
        groups
            .get(&root)
            .map(|children| children.iter().map(|child| child.pid).collect())
            .unwrap_or_default()
    }

    #[test]
    fn empty_pid_list_produces_no_groups() {
        let rows = vec![row(1, None, "root")];
        assert!(children_by_root(&rows, &[]).is_empty());
    }

    #[test]
    fn finds_direct_children_and_grandchildren() {
        let rows = vec![
            row(1, None, "root"),
            row(2, Some(1), "child-a"),
            row(3, Some(1), "child-b"),
            row(4, Some(2), "grandchild"),
        ];

        let groups = children_by_root(&rows, &[1]);
        assert_eq!(pids(&groups, 1), [2, 3, 4]);

        let names = groups[&1]
            .iter()
            .map(|child| child.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["child-a", "child-b", "grandchild"]);
    }

    #[test]
    fn groups_independent_branches_separately() {
        let rows = vec![
            row(1, None, "root"),
            row(2, Some(1), "branch-a"),
            row(10, None, "other-root"),
            row(11, Some(10), "branch-b"),
            row(12, Some(11), "branch-b-child"),
        ];

        let groups = children_by_root(&rows, &[1, 10]);
        assert_eq!(pids(&groups, 1), [2]);
        assert_eq!(pids(&groups, 10), [11, 12]);
    }

    #[test]
    fn finds_children_of_a_missing_parent() {
        let rows = vec![row(7, Some(99), "orphan")];
        let groups = children_by_root(&rows, &[99]);
        assert_eq!(pids(&groups, 99), [7]);
        assert_eq!(groups[&99][0].name, "orphan");
    }

    #[test]
    fn returns_an_empty_entry_for_an_unknown_pid() {
        let rows = vec![row(1, None, "root")];
        let groups = children_by_root(&rows, &[42]);
        assert_eq!(pids(&groups, 42), Vec::<u32>::new());
    }

    #[test]
    fn protects_against_cycles() {
        let rows = vec![
            row(1, Some(2), "a"),
            row(2, Some(1), "b"),
            row(3, Some(3), "self-parent"),
        ];

        assert_eq!(descendant_pids(&rows, 1), [2]);
        assert!(descendant_pids(&rows, 3).is_empty());
    }

    #[test]
    fn kill_order_puts_every_descendant_before_its_parent() {
        let rows = vec![
            row(1, None, "root"),
            row(2, Some(1), "child-a"),
            row(3, Some(2), "grandchild"),
            row(4, Some(1), "child-b"),
        ];

        let order = kill_order(&rows, 1);
        assert_eq!(order.last(), Some(&1));
        assert_eq!(order.iter().filter(|&&pid| pid == 1).count(), 1);

        let position = |pid: u32| {
            order
                .iter()
                .position(|&value| value == pid)
                .expect("pid is in the order")
        };
        assert!(position(3) < position(2));
        assert!(position(2) < position(1));
        assert!(position(4) < position(1));
    }

    #[test]
    fn kill_order_of_an_unknown_pid_is_the_pid_itself() {
        assert_eq!(kill_order(&[], 42), [42]);
    }

    #[test]
    fn surviving_lists_only_processes_still_in_the_table() {
        let rows = vec![row(1, None, "root"), row(3, Some(1), "child")];

        assert_eq!(surviving(&rows, &[1, 2, 3]), [1, 3]);
        assert!(surviving(&rows, &[2, 4]).is_empty());
        assert!(surviving(&rows, &[]).is_empty());
    }
}
