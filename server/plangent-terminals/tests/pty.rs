//! Real PTY checks for the `pty` section.
//!
//! The unit tests in `src/pty.rs` cover decoding, the ring buffer and input
//! validation. These tests only verify that a real shell runs in a real PTY:
//! output reaches the event sink, input, resizing and exit work, and a missing
//! executable is reported as `SpawnFailed`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use plangent_terminals::pty::{PtySession, DEFAULT_SIZE};
use plangent_terminals::{
    EventSink, ShellInfo, TerminalError, TerminalEvent, TerminalId, TerminalSize,
};

const TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Collects the events of the session from the reader thread.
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

    fn data(&self) -> String {
        self.events
            .lock()
            .expect("lock terminal events")
            .iter()
            .filter_map(|event| match event {
                TerminalEvent::Data { data, .. } => Some(data.as_str()),
                TerminalEvent::Exit { .. } => None,
            })
            .collect()
    }

    fn exit_code(&self) -> Option<i32> {
        self.events
            .lock()
            .expect("lock terminal events")
            .iter()
            .find_map(|event| match event {
                TerminalEvent::Exit { exit_code, .. } => Some(*exit_code),
                TerminalEvent::Data { .. } => None,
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
/// the shell. A real terminal (xterm.js in the client) answers that request, so
/// the test plays the terminal role.
#[cfg(windows)]
fn answer_cursor_position_request(session: &PtySession, recorder: &Recorder) {
    wait_for("the cursor position request", || {
        recorder.data().contains("\x1b[6n").then_some(())
    });
    session
        .write("\x1b[1;1R")
        .expect("answer the cursor position request");
}

fn shell() -> ShellInfo {
    if cfg!(windows) {
        ShellInfo {
            id: "cmd".to_owned(),
            name: "cmd".to_owned(),
            label: "Command Prompt".to_owned(),
            command: "cmd.exe".to_owned(),
            args: Vec::new(),
        }
    } else {
        ShellInfo {
            id: "default".to_owned(),
            name: "sh".to_owned(),
            label: "sh".to_owned(),
            command: "/bin/sh".to_owned(),
            args: Vec::new(),
        }
    }
}

#[test]
fn runs_a_real_shell_with_data_resize_and_exit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let recorder = Arc::new(Recorder::default());
    let session = PtySession::spawn(
        TerminalId("shell-pty-test".to_owned()),
        &shell(),
        None,
        dir.path(),
        DEFAULT_SIZE,
        &HashMap::new(),
        recorder.sink(),
    )
    .expect("spawn the pty");

    assert!(session.pid().is_some(), "the pty reports the shell pid");
    assert_eq!(session.exit_code(), None);

    #[cfg(windows)]
    answer_cursor_position_request(&session, &recorder);

    session
        .write("echo plangent-pty\r\n")
        .expect("write a command");
    wait_for("the shell output", || {
        recorder.data().contains("plangent-pty").then_some(())
    });
    assert!(session
        .snapshot()
        .expect("snapshot the output")
        .buffer
        .contains("plangent-pty"));

    session
        .resize(TerminalSize {
            cols: 100,
            rows: 40,
        })
        .expect("resize the pty");

    session.write("exit 3\r\n").expect("write the exit command");
    let exit_code = wait_for("the exit event", || recorder.exit_code());
    assert_eq!(exit_code, 3);
    assert_eq!(session.exit_code(), Some(3));

    session
        .write("ignored after exit")
        .expect("writing after exit is ignored");
    assert!(session
        .snapshot()
        .expect("snapshot the output")
        .buffer
        .contains("plangent-pty"));
}

/// A command that prints a marker and immediately leaves the shell: the last
/// output must be published before the exit event, and the finished snapshot
/// must already contain it.
#[test]
fn publishes_the_output_of_a_command_that_exits_immediately_before_the_exit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let recorder = Arc::new(Recorder::default());
    let session = PtySession::spawn(
        TerminalId("shell-pty-order".to_owned()),
        &shell(),
        None,
        dir.path(),
        DEFAULT_SIZE,
        &HashMap::new(),
        recorder.sink(),
    )
    .expect("spawn the pty");

    #[cfg(windows)]
    answer_cursor_position_request(&session, &recorder);

    // The shell assembles the marker, so the echoed command line never contains
    // it: only the output of the command does.
    #[cfg(windows)]
    let command = "echo plangent-^order-marker\r\nexit\r\n";
    #[cfg(not(windows))]
    let command = "printf 'plangent-%s-marker\\n' order\r\nexit\r\n";
    session.write(command).expect("write a command that exits");

    let exit_code = wait_for("the exit event", || recorder.exit_code());
    assert_eq!(exit_code, 0);

    let events = recorder.events.lock().expect("lock terminal events");
    let exit_index = events
        .iter()
        .position(|event| matches!(event, TerminalEvent::Exit { .. }))
        .expect("the exit event is recorded");
    let data_before_exit = events[..exit_index]
        .iter()
        .filter_map(|event| match event {
            TerminalEvent::Data { data, .. } => Some(data.as_str()),
            TerminalEvent::Exit { .. } => None,
        })
        .collect::<String>();
    assert!(
        data_before_exit.contains("plangent-order-marker"),
        "the command output must be published before the exit: {data_before_exit:?}"
    );
    drop(events);
    assert!(session
        .snapshot()
        .expect("snapshot the finished session")
        .buffer
        .contains("plangent-order-marker"));
}

#[test]
fn runs_an_initial_command_and_propagates_its_exit_code() {
    let dir = tempfile::tempdir().expect("temp dir");
    let recorder = Arc::new(Recorder::default());
    #[cfg(windows)]
    let command = "echo plangent-initial-marker & exit /b 7";
    #[cfg(not(windows))]
    let command = "printf '%s\\n' plangent-initial-marker; exit 7";
    let session = PtySession::spawn(
        TerminalId("shell-pty-command".to_owned()),
        &shell(),
        Some(command),
        dir.path(),
        DEFAULT_SIZE,
        &HashMap::new(),
        recorder.sink(),
    )
    .expect("spawn the pty with a command");

    #[cfg(windows)]
    answer_cursor_position_request(&session, &recorder);

    let exit_code = wait_for("the command exit event", || recorder.exit_code());
    assert_eq!(exit_code, 7);
    assert!(
        recorder.data().contains("plangent-initial-marker"),
        "the initial command output must reach the terminal: {:?}",
        recorder.data()
    );
}

#[test]
fn fails_to_spawn_a_missing_command() {
    let dir = tempfile::tempdir().expect("temp dir");
    let recorder = Arc::new(Recorder::default());
    let missing = ShellInfo {
        id: "missing".to_owned(),
        name: "missing".to_owned(),
        label: "Missing".to_owned(),
        command: "plangent-missing-shell-xyz".to_owned(),
        args: Vec::new(),
    };

    let error = match PtySession::spawn(
        TerminalId("shell-missing".to_owned()),
        &missing,
        None,
        dir.path(),
        DEFAULT_SIZE,
        &HashMap::new(),
        recorder.sink(),
    ) {
        Ok(_) => panic!("spawning a missing command must fail"),
        Err(error) => error,
    };

    match error {
        TerminalError::SpawnFailed { command, .. } => {
            assert_eq!(command, "plangent-missing-shell-xyz")
        }
        other => panic!("unexpected error: {other:?}"),
    }
}
