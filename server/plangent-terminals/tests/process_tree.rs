//! Real operating system checks for the process-tree section.
//!
//! The unit tests in `src/process_tree.rs` cover the pure tree traversal. These
//! tests only verify that `sysinfo` sees a real process tree and that the tree
//! can be stopped.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use plangent_terminals::{ChildProcessInfo, ProcessTree, SystemProcessTree};
#[cfg(unix)]
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

const START_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Starts a shell that in turn starts another shell and a long-lived command,
/// so the root has at least one child and one grandchild.
fn spawn_process_tree() -> Child {
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "cmd.exe /C ping -n 60 127.0.0.1"]);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", "sh -c 'sleep 60; true' & wait"]);
        command
    };

    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn a process tree")
}

async fn descendants(tree: &SystemProcessTree, pid: u32) -> Vec<ChildProcessInfo> {
    tree.child_processes_of(&[pid])
        .await
        .expect("read the process table")
        .remove(&pid)
        .unwrap_or_default()
}

async fn wait_for_descendants(tree: &SystemProcessTree, pid: u32) -> Vec<ChildProcessInfo> {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        let found = descendants(tree, pid).await;
        if !found.is_empty() {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "process {pid} spawned no descendants in time"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

async fn wait_for_exit(child: &mut Child) {
    let deadline = Instant::now() + EXIT_TIMEOUT;
    loop {
        if child.try_wait().expect("check the child").is_some() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("process tree did not exit after kill_process_tree");
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[tokio::test]
async fn finds_and_kills_a_real_process_tree() {
    let tree = SystemProcessTree::new();
    let mut child = spawn_process_tree();
    let pid = child.id();

    let found = wait_for_descendants(&tree, pid).await;
    assert!(found.iter().all(|process| process.pid != pid));
    assert!(found.iter().all(|process| !process.name.is_empty()));

    tree.kill_process_tree(pid)
        .await
        .expect("kill the process tree");
    wait_for_exit(&mut child).await;

    tree.kill_process_tree(pid)
        .await
        .expect("killing an exited process is idempotent");
}

#[tokio::test]
async fn ignores_an_empty_pid_list_and_a_missing_process() {
    let tree = SystemProcessTree::new();

    assert!(tree
        .child_processes_of(&[])
        .await
        .expect("read an empty query")
        .is_empty());
    tree.kill_process_tree(u32::MAX)
        .await
        .expect("killing a missing process is safe");
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    let mut system = System::new().expect("process system");
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    system.process(Pid::from_u32(pid)).is_some()
}

/// Long-running commands are started with `detached: true`, so the child leads
/// its own process group. The group survives its leader: once the leader exits,
/// its processes are re-parented and a PPID snapshot no longer sees them, but
/// they still hold the command's stdout/stderr. Stopping the terminal must stop
/// the group as well.
#[cfg(unix)]
#[tokio::test]
async fn stops_the_process_group_after_its_leader_exits() {
    use std::os::unix::process::CommandExt;

    let dir = tempfile::tempdir().expect("temp dir");
    let pid_file = dir.path().join("child.pid");
    let mut leader = Command::new("sh")
        .args([
            "-c",
            &format!("sleep 60 & echo $! > {}; exit 0", pid_file.display()),
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn a process-group leader");
    let leader_pid = leader.id();
    assert!(
        leader.wait().expect("wait for the leader").success(),
        "the leader must start its child and exit"
    );
    let child_pid = std::fs::read_to_string(&pid_file)
        .expect("the child pid is written")
        .trim()
        .parse::<u32>()
        .expect("parse the child pid");
    assert!(process_exists(child_pid), "the group member must be alive");

    let tree = SystemProcessTree::new();
    // The leader is gone, so its child is re-parented: the PPID snapshot alone
    // finds nothing, and only the process group still ties it to the command.
    let deadline = Instant::now() + START_TIMEOUT;
    while !descendants(&tree, leader_pid).await.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the re-parented process is still visible through its PPID"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    tree.kill_process_tree(leader_pid)
        .await
        .expect("stop the process group");

    let deadline = Instant::now() + EXIT_TIMEOUT;
    while process_exists(child_pid) {
        assert!(
            Instant::now() < deadline,
            "process {child_pid} survived the group stop"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}
