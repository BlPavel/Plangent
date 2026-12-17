//! Real PTY checks for the session registry and the `Terminals` facade.
//!
//! The unit tests in `src/sessions.rs` cover the pure registry rules. These
//! tests only verify the lifecycle against real shells: retain semantics after
//! exit, restart in place, closing by id and workspace, shutdown, and the
//! running-process report used by the workspace warnings.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use plangent_terminals::{
    CreateTerminalRequest, EventSink, Sessions, Shells, TerminalEvent, TerminalFilter, TerminalId,
    TerminalInfo, TerminalStatus, Terminals, WorkspaceFilter,
};

const TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Collects the events of every session of one `Terminals` instance.
#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<TerminalEvent>>,
}

impl Recorder {
    fn sink(self: &Arc<Self>) -> EventSink {
        let recorder = Arc::clone(self);
        Arc::new(move |event| {
            recorder
                .events
                .lock()
                .expect("lock terminal events")
                .push(event);
        })
    }

    fn data(&self, id: &TerminalId) -> String {
        self.events
            .lock()
            .expect("lock terminal events")
            .iter()
            .filter_map(|event| match event {
                TerminalEvent::Data {
                    session_id, data, ..
                } if session_id == id => Some(data.as_str()),
                _ => None,
            })
            .collect()
    }

    fn exit_code(&self, id: &TerminalId) -> Option<i32> {
        self.events
            .lock()
            .expect("lock terminal events")
            .iter()
            .find_map(|event| match event {
                TerminalEvent::Exit {
                    session_id,
                    exit_code,
                    ..
                } if session_id == id => Some(*exit_code),
                _ => None,
            })
    }
}

fn wait_for<T>(description: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Windows ConPTY asks the terminal for the cursor position before it starts
/// the shell; a real terminal (xterm.js) answers, so the test plays that role.
/// `answered` is the number of requests already answered for this terminal; a
/// restarted PTY sends a new one.
#[cfg(windows)]
fn answer_cursor_position_request(
    sessions: &impl Sessions,
    id: &TerminalId,
    recorder: &Recorder,
    answered: usize,
) {
    wait_for("the cursor position request", || {
        (recorder.data(id).matches("\x1b[6n").count() > answered).then_some(())
    });
    sessions
        .write(id, "\x1b[1;1R")
        .expect("answer the cursor position request");
}

#[cfg(not(windows))]
fn answer_cursor_position_request(
    _sessions: &impl Sessions,
    _id: &TerminalId,
    _recorder: &Recorder,
    _answered: usize,
) {
}

fn preferred_shell() -> Option<String> {
    if cfg!(windows) {
        Some("cmd".to_owned())
    } else {
        Some("default".to_owned())
    }
}

fn request(project_id: &str, workspace_id: Option<&str>, cwd: &Path) -> CreateTerminalRequest {
    CreateTerminalRequest {
        project_id: project_id.to_owned(),
        workspace_id: workspace_id.map(str::to_owned),
        cwd: cwd.to_path_buf(),
        shell: preferred_shell(),
        command: None,
        title: None,
        env: HashMap::new(),
        cols: None,
        rows: None,
    }
}

/// A command understood by the first detected shell that prints a marker and
/// exits with code 7.
fn initial_command_for(shell_id: &str, shell_name: &str) -> &'static str {
    let id = shell_id.to_ascii_lowercase();
    let name = shell_name.to_ascii_lowercase();
    if id == "pwsh" || id == "powershell" || name.contains("pwsh") || name.contains("powershell") {
        "Write-Output 'plangent-command-marker'; exit 7"
    } else if id == "cmd" || name.contains("cmd") {
        "echo plangent-command-marker & exit /b 7"
    } else {
        "printf '%s\\n' plangent-command-marker; exit 7"
    }
}

fn ids(list: Vec<TerminalInfo>) -> Vec<TerminalId> {
    list.into_iter().map(|info| info.id).collect()
}

/// A command that keeps a child process alive for the duration of the test.
fn long_running_command() -> &'static str {
    if cfg!(windows) {
        "ping -n 60 127.0.0.1\r\n"
    } else {
        "sleep 60 &\r\n"
    }
}

/// Substring of the long-running child process name, so the test ignores
/// transient login-shell startup helpers (such as macOS `path_helper`).
fn long_running_process_name() -> &'static str {
    if cfg!(windows) {
        "ping"
    } else {
        "sleep"
    }
}

#[tokio::test]
async fn numbers_titles_renames_filters_and_closes() {
    let recorder = Arc::new(Recorder::default());
    let terminals = Terminals::new(recorder.sink());
    let sessions = terminals.sessions();
    let dir = tempfile::tempdir().expect("temp dir");

    let first = sessions
        .create(request("project-1", None, dir.path()))
        .expect("create the first terminal");
    let second = sessions
        .create(request("project-1", None, dir.path()))
        .expect("create the second terminal");
    let workspace = sessions
        .create(request("project-2", Some("workspace-1"), dir.path()))
        .expect("create the workspace terminal");
    let root = sessions
        .create(request("project-2", None, dir.path()))
        .expect("create the root terminal");

    assert!(first.id.0.starts_with("shell-"));
    assert_eq!(first.status, TerminalStatus::Running);
    assert_eq!(first.exit_code, None);
    assert!(!first.title.is_empty());
    // Numbering is per project, and a workspace terminal starts from the bare
    // shell name in its own project.
    assert_eq!(second.title, format!("{} 2", first.title));
    assert_eq!(workspace.title, first.title);

    let renamed = sessions
        .rename(&first.id, "  Мой терминал  ".to_owned())
        .expect("rename the terminal");
    assert_eq!(renamed.title, "Мой терминал");
    let renamed = sessions
        .rename(&first.id, "я".repeat(150))
        .expect("rename with a long title");
    assert_eq!(renamed.title.chars().count(), 100);
    let kept = sessions
        .rename(&first.id, "   ".to_owned())
        .expect("rename with a blank title");
    assert_eq!(kept.title, renamed.title);

    let project_1 = sessions.list(TerminalFilter {
        project_id: Some("project-1".to_owned()),
        ..Default::default()
    });
    assert_eq!(project_1.len(), 2);
    let project_2 = sessions.list(TerminalFilter {
        project_id: Some("project-2".to_owned()),
        workspace: WorkspaceFilter::RootOnly,
    });
    assert_eq!(ids(project_2), vec![root.id.clone()]);
    let project_2_workspace = sessions.list(TerminalFilter {
        project_id: Some("project-2".to_owned()),
        workspace: WorkspaceFilter::Workspace("workspace-1".to_owned()),
    });
    assert_eq!(ids(project_2_workspace), vec![workspace.id.clone()]);

    // `close` is idempotent and safe for an unknown identifier.
    sessions
        .close(&second.id)
        .await
        .expect("close the terminal");
    sessions
        .close(&second.id)
        .await
        .expect("close the terminal again");
    sessions
        .close(&TerminalId("shell-missing".to_owned()))
        .await
        .expect("close an unknown terminal");
    assert!(sessions.get(&second.id).is_none());

    // A workspace takes its own terminals only.
    sessions
        .close_workspace("workspace-1")
        .await
        .expect("close the workspace");
    assert!(sessions.get(&workspace.id).is_none());
    assert!(sessions.get(&root.id).is_some());
    assert!(sessions.get(&first.id).is_some());

    sessions.shutdown().await.expect("shut the terminals down");
    assert!(sessions.list(TerminalFilter::default()).is_empty());
}

#[tokio::test]
async fn runs_an_initial_command_and_restarts_it() {
    let recorder = Arc::new(Recorder::default());
    let terminals = Terminals::new(recorder.sink());
    let sessions = terminals.sessions();
    let dir = tempfile::tempdir().expect("temp dir");
    let shell = terminals
        .shells()
        .list()
        .into_iter()
        .next()
        .expect("a default shell");
    let command = initial_command_for(&shell.id, &shell.name);
    let mut create = CreateTerminalRequest {
        project_id: "project-command".to_owned(),
        workspace_id: None,
        cwd: dir.path().to_path_buf(),
        shell: None,
        command: Some(command.to_owned()),
        title: Some("dev".to_owned()),
        env: HashMap::new(),
        cols: None,
        rows: None,
    };

    let terminal = sessions
        .create(create.clone())
        .expect("create the command terminal");
    assert_eq!(terminal.title, "dev");
    answer_cursor_position_request(&sessions, &terminal.id, &recorder, 0);
    wait_for("the initial command output", || {
        recorder
            .data(&terminal.id)
            .contains("plangent-command-marker")
            .then_some(())
    });
    wait_for("the initial command exit", || {
        recorder.exit_code(&terminal.id)
    });
    assert_eq!(recorder.exit_code(&terminal.id), Some(7));
    assert_eq!(
        sessions.get(&terminal.id).expect("terminal").status,
        TerminalStatus::Exited
    );

    create.title = Some("dev".to_owned());
    let second = sessions
        .create(create)
        .expect("create another command terminal");
    assert_eq!(second.title, "dev 2");
    assert!(sessions.close(&second.id).await.is_ok());

    sessions
        .restart(&terminal.id, HashMap::new())
        .await
        .expect("restart the command terminal");
    assert_eq!(sessions.get(&terminal.id).expect("terminal").title, "dev");
    answer_cursor_position_request(&sessions, &terminal.id, &recorder, 1);
    wait_for("the command to run again after restart", || {
        (recorder
            .data(&terminal.id)
            .matches("plangent-command-marker")
            .count()
            >= 2)
            .then_some(())
    });
    sessions.shutdown().await.expect("shut the terminals down");
}

#[tokio::test]
async fn keeps_an_exited_shell_and_its_buffer() {
    let recorder = Arc::new(Recorder::default());
    let terminals = Terminals::new(recorder.sink());
    let sessions = terminals.sessions();
    let dir = tempfile::tempdir().expect("temp dir");

    let terminal = sessions
        .create(request("project-1", None, dir.path()))
        .expect("create the terminal");
    answer_cursor_position_request(&sessions, &terminal.id, &recorder, 0);

    sessions
        .write(&terminal.id, "echo plangent-session-marker\r\n")
        .expect("write a command");
    wait_for("the shell output", || {
        recorder
            .data(&terminal.id)
            .contains("plangent-session-marker")
            .then_some(())
    });

    sessions
        .write(&terminal.id, "exit 7\r\n")
        .expect("write the exit command");
    let exit_code = wait_for("the exit event", || recorder.exit_code(&terminal.id));
    assert_eq!(exit_code, 7);

    let info = wait_for("the exited status", || {
        let info = sessions.get(&terminal.id)?;
        (info.status == TerminalStatus::Exited).then_some(info)
    });
    assert_eq!(info.exit_code, Some(7));
    // The exited terminal is retained with its buffer for a new subscriber.
    let snapshot = sessions
        .snapshot(&terminal.id)
        .expect("snapshot the exited terminal");
    assert!(snapshot.buffer.contains("plangent-session-marker"));
    assert_eq!(snapshot.exit_code, Some(7));

    sessions
        .close(&terminal.id)
        .await
        .expect("close the terminal");
}

#[tokio::test]
async fn restarts_a_terminal_in_place() {
    let recorder = Arc::new(Recorder::default());
    let terminals = Terminals::new(recorder.sink());
    let sessions = terminals.sessions();
    let dir = tempfile::tempdir().expect("temp dir");

    let terminal = sessions
        .create(request("project-1", None, dir.path()))
        .expect("create the terminal");
    answer_cursor_position_request(&sessions, &terminal.id, &recorder, 0);
    sessions
        .write(&terminal.id, "echo plangent-restart-first\r\n")
        .expect("write a command");
    wait_for("the shell output", || {
        recorder
            .data(&terminal.id)
            .contains("plangent-restart-first")
            .then_some(())
    });

    let restarted = sessions
        .restart(&terminal.id, HashMap::new())
        .await
        .expect("restart the terminal");
    assert_eq!(restarted.id, terminal.id);
    assert_eq!(restarted.title, terminal.title);
    assert_eq!(restarted.shell, terminal.shell);
    assert_eq!(restarted.cwd, terminal.cwd);
    assert_eq!(restarted.status, TerminalStatus::Running);
    assert_eq!(restarted.exit_code, None);
    // The buffer and exit code belong to the old PTY.
    assert!(!sessions
        .snapshot(&terminal.id)
        .expect("snapshot after restart")
        .buffer
        .contains("plangent-restart-first"));

    answer_cursor_position_request(&sessions, &terminal.id, &recorder, 1);
    sessions
        .write(&terminal.id, "echo plangent-restart-second\r\n")
        .expect("write a command in the restarted shell");
    wait_for("the restarted shell output", || {
        recorder
            .data(&terminal.id)
            .contains("plangent-restart-second")
            .then_some(())
    });

    // Restarting an exited terminal also brings it back to life.
    sessions
        .write(&terminal.id, "exit 0\r\n")
        .expect("write the exit command");
    wait_for("the exit event", || recorder.exit_code(&terminal.id));
    let restarted = sessions
        .restart(&terminal.id, HashMap::new())
        .await
        .expect("restart the exited terminal");
    assert_eq!(restarted.status, TerminalStatus::Running);
    assert_eq!(restarted.exit_code, None);
    assert!(!sessions
        .snapshot(&terminal.id)
        .expect("snapshot after the second restart")
        .buffer
        .contains("plangent-restart-second"));

    sessions
        .close(&terminal.id)
        .await
        .expect("close the terminal");
}

#[tokio::test]
async fn reports_running_processes_and_viewing_warnings() {
    let recorder = Arc::new(Recorder::default());
    let terminals = Terminals::new(recorder.sink());
    let sessions = terminals.sessions();
    let dir = tempfile::tempdir().expect("temp dir");

    let target = sessions
        .create(request("project-1", Some("workspace-1"), dir.path()))
        .expect("create the target terminal");
    let other = sessions
        .create(request("project-1", Some("workspace-2"), dir.path()))
        .expect("create the other terminal");

    answer_cursor_position_request(&sessions, &target.id, &recorder, 0);
    sessions
        .write(&target.id, long_running_command())
        .expect("start a process in the target terminal");
    answer_cursor_position_request(&sessions, &other.id, &recorder, 0);
    sessions
        .write(&other.id, long_running_command())
        .expect("start a process in the other terminal");

    let expected = long_running_process_name();
    let deadline = Instant::now() + TIMEOUT;
    let running = loop {
        let running = sessions
            .running_in_project("project-1")
            .await
            .expect("read the running terminals");
        let both_ready = running.len() == 2
            && running.iter().all(|terminal| {
                terminal
                    .processes
                    .iter()
                    .any(|process| process.name.to_ascii_lowercase().contains(expected))
            });
        if both_ready {
            break running;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the running processes ({expected}), got {} terminals",
            running.len()
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    };

    let mut running = running
        .into_iter()
        .map(|terminal| (terminal.id.clone(), terminal))
        .collect::<HashMap<_, _>>();
    let target_running = running.remove(&target.id).expect("target terminal");
    assert_eq!(target_running.workspace_id.as_deref(), Some("workspace-1"));
    assert!(!target_running.processes.is_empty());
    assert!(target_running
        .processes
        .iter()
        .all(|process| !process.name.is_empty()));
    let other_running = running.remove(&other.id).expect("other terminal");
    assert_eq!(other_running.workspace_id.as_deref(), Some("workspace-2"));

    // A warning lists terminals with processes in other workspaces only.
    let warnings = sessions
        .viewing_warnings("project-1", Some("workspace-1"))
        .await
        .expect("read the viewing warnings");
    let ids = warnings
        .iter()
        .map(|terminal| terminal.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec![other.id.clone()]);
    assert_eq!(
        sessions
            .viewing_warnings("project-1", Some("workspace-2"))
            .await
            .expect("read the other viewing warnings")
            .iter()
            .map(|terminal| terminal.id.clone())
            .collect::<Vec<_>>(),
        vec![target.id.clone()]
    );
    assert_eq!(
        sessions
            .viewing_warnings("project-1", None)
            .await
            .expect("read the root viewing warnings")
            .len(),
        2
    );

    sessions.shutdown().await.expect("shut the terminals down");
}
