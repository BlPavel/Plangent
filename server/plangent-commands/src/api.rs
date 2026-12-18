//! Public facade of the commands module.
//!
//! [`Commands`] owns the in-memory resources shared between sessions of one
//! process: the heavy-slot queue and the temporary log registry. It also holds
//! the process-tree terminator used for timeouts and cancellation.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::models::{
    CommandLogQuery, CommandLogSlice, CommandRequest, CommandResult, CommandsResult,
    EvaluateFsRequest, EvaluatePermissionRequest, EvaluationDecision, LaunchCommand,
    ProcessTreeTerminator, SlotStatus,
};
use crate::policy;
use crate::runner::executor::execute;
use crate::runner::logs::LogStore;
use crate::runner::slots::{auto_slot_limit, SlotLease, SlotQueue, SlotWaitError};

/// Public facade of the `plangent-commands` crate.
pub struct Commands {
    slots: Arc<SlotQueue>,
    logs: Mutex<LogStore>,
    terminator: Arc<dyn ProcessTreeTerminator>,
}

impl Commands {
    /// Creates the facade with an empty slot queue and log store.
    pub fn new(terminator: Arc<dyn ProcessTreeTerminator>) -> Self {
        Self {
            slots: Arc::new(SlotQueue::new()),
            logs: Mutex::new(LogStore::new()),
            terminator,
        }
    }

    #[cfg(test)]
    fn with_log_dir(terminator: Arc<dyn ProcessTreeTerminator>, dir: std::path::PathBuf) -> Self {
        Self {
            slots: Arc::new(SlotQueue::new()),
            logs: Mutex::new(LogStore::with_dir(dir)),
            terminator,
        }
    }

    fn lock_logs(&self) -> MutexGuard<'_, LogStore> {
        self.logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Automatic heavy slot limit for the current machine (`max(2, cores / 4)`).
    pub fn auto_slot_limit() -> usize {
        auto_slot_limit()
    }

    /// Returns the project launch commands found in `root` (the main project
    /// folder or a task workspace working folder).
    ///
    /// Does not use the shared `Commands` state and requires no database.
    /// Performs a bounded synchronous BFS (`MAX_DEPTH = 2`,
    /// `MAX_DIRECTORIES = 60`, `MAX_COMMANDS = 120`), skips unreadable
    /// directories and malformed manifests, and returns an empty vector when
    /// `root` does not exist.
    pub fn list_launch_commands(root: &std::path::Path) -> Vec<LaunchCommand> {
        crate::launch::list_launch_commands(root)
    }

    /// Uses the caller's collation locale for mise file-task precedence.
    pub fn list_launch_commands_with_locale(
        root: &std::path::Path,
        locale: Option<&str>,
    ) -> Vec<LaunchCommand> {
        crate::launch::list_launch_commands_with_locale(root, locale)
    }

    /// Evaluates an ACP/MCP permission call with the session policy and rules.
    pub fn evaluate_permission(
        req: &EvaluatePermissionRequest,
    ) -> CommandsResult<EvaluationDecision> {
        policy::evaluate_permission(req)
    }

    /// Evaluates an ACP filesystem operation (`fs/read_text_file`,
    /// `fs/write_text_file`).
    pub fn evaluate_fs_operation(req: &EvaluateFsRequest) -> CommandsResult<EvaluationDecision> {
        policy::evaluate_fs_operation(req)
    }

    /// Checks whether `command` is a plain read-only shell command.
    pub fn is_plain_read_command(command: &str) -> bool {
        policy::is_plain_read_command(command)
    }

    /// Returns the target path of a plain shell file write command.
    pub fn plain_file_write_path(command: &str) -> Option<String> {
        policy::plain_file_write_path(command)
    }

    /// Runs a shell command with heavy-slot queueing, timeout, cancellation
    /// and output trimming.
    pub async fn run_command(
        &self,
        request: CommandRequest,
        cancel: Arc<dyn crate::models::CommandCancellation>,
    ) -> CommandsResult<CommandResult> {
        let handle = self.lock_logs().create_log(&request.owner)?;
        let base = CommandResult {
            id: handle.id.clone(),
            exit_code: None,
            signal: None,
            timed_out: false,
            cancelled: false,
            queue_timed_out: false,
            waited_ms: 0,
            ran_ms: 0,
            output: String::new(),
            omitted_lines: 0,
        };

        let lease: Option<SlotLease> = if request.heavy {
            match self
                .slots
                .acquire(
                    &request.owner,
                    &request.command,
                    request.slot_limit,
                    request.queue_timeout_ms,
                    cancel.as_ref(),
                )
                .await
            {
                Ok(lease) => Some(lease),
                Err(SlotWaitError::QueueTimeout { waited_ms }) => {
                    return Ok(CommandResult {
                        queue_timed_out: true,
                        waited_ms,
                        ..base
                    });
                }
                Err(SlotWaitError::Cancelled) => {
                    return Ok(CommandResult {
                        cancelled: true,
                        ..base
                    });
                }
            }
        } else {
            None
        };

        if cancel.is_cancelled() {
            if let Some(lease) = lease {
                lease.release();
            }
            return Ok(CommandResult {
                cancelled: true,
                ..base
            });
        }

        let waited_ms = lease.as_ref().map(SlotLease::waited_ms).unwrap_or(0);
        let outcome = execute(
            &request,
            &handle.id,
            &handle.path,
            self.terminator.as_ref(),
            Arc::clone(&cancel),
        )
        .await;
        if let Some(lease) = lease {
            lease.release();
        }
        let mut result = outcome?;
        result.waited_ms = waited_ms;
        Ok(result)
    }

    /// Reads a slice of a finished command's full log for its owner.
    pub fn read_command_log(&self, query: &CommandLogQuery) -> CommandsResult<CommandLogSlice> {
        self.lock_logs().read_log(query)
    }

    /// Current snapshot of the heavy slot queue.
    pub fn slot_status(&self, slot_limit: usize) -> SlotStatus {
        self.slots.status(slot_limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::future::Future;
    use std::path::Path;
    use std::pin::Pin;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use tokio::sync::watch;

    use crate::models::{CommandCancellation, CommandsError, ProcessTreeTerminator};

    struct TestTerminator {
        killed: Mutex<Vec<u32>>,
    }

    impl TestTerminator {
        fn new() -> Self {
            Self {
                killed: Mutex::new(Vec::new()),
            }
        }

        fn killed_count(&self) -> usize {
            self.killed.lock().unwrap().len()
        }
    }

    #[cfg(windows)]
    async fn os_kill_tree(pid: u32) {
        let pid = pid.to_string();
        let _ = tokio::process::Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }

    #[cfg(unix)]
    async fn os_kill_tree(pid: u32) {
        let group = format!("-{pid}");
        let _ = tokio::process::Command::new("kill")
            .args(["-KILL", &group])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }

    #[cfg(not(any(windows, unix)))]
    async fn os_kill_tree(_pid: u32) {}

    impl ProcessTreeTerminator for TestTerminator {
        fn kill_process_tree(
            &self,
            pid: u32,
        ) -> Pin<Box<dyn Future<Output = CommandsResult<()>> + Send + '_>> {
            self.killed.lock().unwrap().push(pid);
            Box::pin(async move {
                os_kill_tree(pid).await;
                Ok(())
            })
        }
    }

    struct TestCancellation {
        cancelled: AtomicBool,
        sender: watch::Sender<bool>,
    }

    impl TestCancellation {
        fn new() -> Self {
            let (sender, _) = watch::channel(false);
            Self {
                cancelled: AtomicBool::new(false),
                sender,
            }
        }

        fn cancel(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
            self.sender.send_replace(true);
        }
    }

    impl CommandCancellation for TestCancellation {
        fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::SeqCst)
        }

        fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            let mut receiver = self.sender.subscribe();
            Box::pin(async move {
                let _ = receiver.wait_for(|value| *value).await;
            })
        }
    }

    fn node_command(code: &str) -> String {
        format!("node -e \"{}\"", code.replace('"', "\\\""))
    }

    fn base_request(owner: &str, command: String, heavy: bool) -> CommandRequest {
        CommandRequest {
            owner: owner.to_string(),
            command,
            cwd: std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .to_string(),
            env: HashMap::new(),
            heavy,
            timeout_ms: 20_000,
            queue_timeout_ms: None,
            max_chars: None,
            slot_limit: 1,
        }
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        for _ in 0..500 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition was not met in time");
    }

    fn log_query(owner: &str, command_id: &str) -> CommandLogQuery {
        CommandLogQuery {
            owner: owner.to_string(),
            command_id: command_id.to_string(),
            grep: None,
            from: None,
            count: None,
            max_chars: None,
        }
    }

    #[tokio::test]
    async fn reports_exit_code_and_output_and_frees_slot() {
        let log_dir = tempfile::tempdir().unwrap();
        let terminator = Arc::new(TestTerminator::new());
        let commands = Commands::with_log_dir(terminator, log_dir.path().to_path_buf());
        assert!(Commands::auto_slot_limit() >= 2);
        assert!(Commands::is_plain_read_command("cat README.md"));
        assert_eq!(
            Commands::plain_file_write_path("Set-Content -LiteralPath '/tmp/a' -Value 'x'"),
            Some("/tmp/a".to_string())
        );

        let ok = commands
            .run_command(
                base_request("s1", node_command("console.log(1+1)"), true),
                Arc::new(TestCancellation::new()),
            )
            .await
            .unwrap();
        assert_eq!(ok.exit_code, Some(0));
        assert_eq!(ok.output.trim(), "2");
        assert!(!ok.timed_out);
        assert!(!ok.cancelled);
        assert!(!ok.queue_timed_out);
        assert_eq!(ok.waited_ms, 0);
        assert!(commands.slot_status(1).running.is_empty());

        let failed = commands
            .run_command(
                base_request(
                    "s1",
                    node_command("console.error('boom'); process.exit(3)"),
                    true,
                ),
                Arc::new(TestCancellation::new()),
            )
            .await
            .unwrap();
        assert_eq!(failed.exit_code, Some(3));
        assert!(failed.output.contains("boom"));
        assert!(commands.slot_status(1).running.is_empty());
    }

    #[tokio::test]
    async fn long_output_is_trimmed_and_log_stays_readable_by_its_owner() {
        let log_dir = tempfile::tempdir().unwrap();
        let commands = Commands::with_log_dir(
            Arc::new(TestTerminator::new()),
            log_dir.path().to_path_buf(),
        );
        let mut request = base_request(
            "s1",
            node_command(
                "let i=0; while (i - 3000) { console.log('row ' + i); i++; } console.log('summary: 7 failed')",
            ),
            true,
        );
        request.max_chars = Some(500);
        let result = commands
            .run_command(request, Arc::new(TestCancellation::new()))
            .await
            .unwrap();
        assert!(result.omitted_lines > 0);
        assert!(result.output.chars().count() < 700);
        assert!(result.output.contains("summary: 7 failed"));
        assert!(result
            .output
            .contains(&format!("command_output id={}", result.id)));

        let mut grep = log_query("s1", &result.id);
        grep.grep = Some("^row 2999$".to_string());
        let slice = commands.read_command_log(&grep).unwrap();
        assert_eq!(slice.text.trim(), "3000: row 2999");

        let mut range = log_query("s1", &result.id);
        range.from = Some(2);
        range.count = Some(2);
        let slice = commands.read_command_log(&range).unwrap();
        assert_eq!(slice.text, "row 1\nrow 2\n");

        let other = commands
            .read_command_log(&log_query("s2", &result.id))
            .unwrap_err();
        assert!(matches!(other, CommandsError::NotFound { .. }));
        assert_eq!(other.code(), "not_found");
    }

    #[tokio::test]
    async fn heavy_command_waits_for_slot_while_light_command_starts_immediately() {
        let log_dir = tempfile::tempdir().unwrap();
        let commands = Arc::new(Commands::with_log_dir(
            Arc::new(TestTerminator::new()),
            log_dir.path().to_path_buf(),
        ));
        let long = tokio::spawn({
            let commands = Arc::clone(&commands);
            async move {
                commands
                    .run_command(
                        base_request("s1", node_command("setTimeout(function(){}, 800)"), true),
                        Arc::new(TestCancellation::new()),
                    )
                    .await
            }
        });
        wait_until(|| commands.slot_status(1).running.len() == 1).await;

        let light = commands
            .run_command(
                base_request("s2", node_command("console.log('quick')"), false),
                Arc::new(TestCancellation::new()),
            )
            .await
            .unwrap();
        assert_eq!(light.output.trim(), "quick");
        assert_eq!(light.waited_ms, 0);

        let queued = commands
            .run_command(
                base_request("s3", node_command("console.log('late')"), true),
                Arc::new(TestCancellation::new()),
            )
            .await
            .unwrap();
        assert_eq!(queued.output.trim(), "late");
        assert!(queued.waited_ms > 200, "waited {}", queued.waited_ms);

        let long_result = long.await.unwrap().unwrap();
        assert_eq!(long_result.exit_code, Some(0));
        assert!(commands.slot_status(1).running.is_empty());
    }

    #[tokio::test]
    async fn queue_timeout_run_timeout_and_cancellation_are_distinct() {
        let log_dir = tempfile::tempdir().unwrap();
        let terminator = Arc::new(TestTerminator::new());
        let commands = Arc::new(Commands::with_log_dir(
            Arc::clone(&terminator) as Arc<dyn ProcessTreeTerminator>,
            log_dir.path().to_path_buf(),
        ));

        let holder = tokio::spawn({
            let commands = Arc::clone(&commands);
            async move {
                commands
                    .run_command(
                        base_request("s1", node_command("setTimeout(function(){}, 700)"), true),
                        Arc::new(TestCancellation::new()),
                    )
                    .await
            }
        });
        wait_until(|| commands.slot_status(1).running.len() == 1).await;
        let mut gave_up_request = base_request("s2", node_command("console.log(1)"), true);
        gave_up_request.queue_timeout_ms = Some(100);
        let gave_up = commands
            .run_command(gave_up_request, Arc::new(TestCancellation::new()))
            .await
            .unwrap();
        assert!(gave_up.queue_timed_out);
        assert_eq!(gave_up.exit_code, None);
        assert!(!gave_up.timed_out);
        assert!(!gave_up.cancelled);
        assert!(gave_up.waited_ms > 0);
        assert!(!gave_up.id.is_empty());
        assert_eq!(holder.await.unwrap().unwrap().exit_code, Some(0));

        let mut slow_request =
            base_request("s1", node_command("setTimeout(function(){}, 20000)"), true);
        slow_request.timeout_ms = 300;
        let slow = commands
            .run_command(slow_request, Arc::new(TestCancellation::new()))
            .await
            .unwrap();
        assert!(slow.timed_out);
        assert!(!slow.cancelled);
        assert!(!slow.queue_timed_out);
        assert!(terminator.killed_count() >= 1);
        assert!(commands.slot_status(1).running.is_empty());

        let before_cancel = terminator.killed_count();
        let cancellation = Arc::new(TestCancellation::new());
        let running = tokio::spawn({
            let commands = Arc::clone(&commands);
            let cancellation = Arc::clone(&cancellation);
            async move {
                commands
                    .run_command(
                        base_request("s1", node_command("setTimeout(function(){}, 20000)"), true),
                        cancellation,
                    )
                    .await
            }
        });
        wait_until(|| commands.slot_status(1).running.len() == 1).await;
        cancellation.cancel();
        let stopped = running.await.unwrap().unwrap();
        assert!(stopped.cancelled);
        assert!(!stopped.timed_out);
        assert!(terminator.killed_count() > before_cancel);
        assert!(commands.slot_status(1).running.is_empty());

        let after = commands
            .run_command(
                base_request("s1", node_command("console.log('after')"), true),
                Arc::new(TestCancellation::new()),
            )
            .await
            .unwrap();
        assert_eq!(after.output.trim(), "after");
    }

    #[tokio::test]
    async fn cancelling_a_queued_command_removes_it_and_frees_the_slot() {
        let log_dir = tempfile::tempdir().unwrap();
        let commands = Arc::new(Commands::with_log_dir(
            Arc::new(TestTerminator::new()),
            log_dir.path().to_path_buf(),
        ));
        let holder = tokio::spawn({
            let commands = Arc::clone(&commands);
            async move {
                commands
                    .run_command(
                        base_request("s1", node_command("setTimeout(function(){}, 600)"), true),
                        Arc::new(TestCancellation::new()),
                    )
                    .await
            }
        });
        wait_until(|| commands.slot_status(1).running.len() == 1).await;

        let cancellation = Arc::new(TestCancellation::new());
        let waiting = tokio::spawn({
            let commands = Arc::clone(&commands);
            let cancellation = Arc::clone(&cancellation);
            async move {
                commands
                    .run_command(
                        base_request("s2", node_command("console.log('never')"), true),
                        cancellation,
                    )
                    .await
            }
        });
        wait_until(|| commands.slot_status(1).waiting.len() == 1).await;
        cancellation.cancel();
        let stopped = waiting.await.unwrap().unwrap();
        assert!(stopped.cancelled);
        assert!(!stopped.queue_timed_out);
        assert_eq!(stopped.exit_code, None);
        assert!(commands.slot_status(1).waiting.is_empty());

        assert_eq!(holder.await.unwrap().unwrap().exit_code, Some(0));
        assert!(commands.slot_status(1).running.is_empty());
    }

    #[tokio::test]
    async fn spawn_error_reports_127_and_does_not_leak_the_slot() {
        let log_dir = tempfile::tempdir().unwrap();
        let commands = Commands::with_log_dir(
            Arc::new(TestTerminator::new()),
            log_dir.path().to_path_buf(),
        );
        let directory = tempfile::tempdir().unwrap();
        let mut request = base_request("s1", node_command("console.log(1)"), true);
        request.cwd = directory
            .path()
            .join("missing-folder")
            .to_string_lossy()
            .to_string();
        let result = commands
            .run_command(request, Arc::new(TestCancellation::new()))
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(127));
        assert!(!result.output.trim().is_empty());
        assert!(!result.timed_out);
        assert!(!result.cancelled);
        assert!(commands.slot_status(1).running.is_empty());

        let ok = commands
            .run_command(
                base_request("s1", node_command("console.log('slot-free')"), true),
                Arc::new(TestCancellation::new()),
            )
            .await
            .unwrap();
        assert_eq!(ok.output.trim(), "slot-free");
    }

    #[tokio::test]
    async fn command_uses_cwd_and_env() {
        let log_dir = tempfile::tempdir().unwrap();
        let commands = Commands::with_log_dir(
            Arc::new(TestTerminator::new()),
            log_dir.path().to_path_buf(),
        );
        let directory = tempfile::tempdir().unwrap();
        let mut request = base_request(
            "s1",
            node_command("console.log(process.env.PLANGENT_TEST_ENV); console.log(process.cwd())"),
            false,
        );
        request.cwd = directory.path().to_string_lossy().to_string();
        request
            .env
            .insert("PLANGENT_TEST_ENV".to_string(), "ok-value".to_string());
        let result = commands
            .run_command(request, Arc::new(TestCancellation::new()))
            .await
            .unwrap();
        assert_eq!(result.exit_code, Some(0));
        let lines: Vec<&str> = result.output.lines().collect();
        assert!(lines.iter().any(|line| line.trim() == "ok-value"));
        let reported_cwd = lines
            .iter()
            .map(|line| line.trim())
            .find(|line| Path::new(line).is_absolute())
            .expect("cwd line");
        assert!(
            plangent_utils::paths::same_path(Path::new(reported_cwd), directory.path()),
            "{reported_cwd} vs {}",
            directory.path().display()
        );
    }

    #[test]
    fn list_launch_commands_delegates_to_launch_discovery() {
        let directory = tempfile::tempdir().unwrap();
        assert!(Commands::list_launch_commands(&directory.path().join("missing")).is_empty());
        std::fs::write(
            directory.path().join("package.json"),
            r#"{"scripts":{"dev":"vite"}}"#,
        )
        .unwrap();
        let commands = Commands::list_launch_commands(directory.path());
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].id, "package.json:.:dev");
        assert_eq!(commands[0].name, "dev");
        assert_eq!(commands[0].command, "npm run dev");
        assert_eq!(commands[0].source, "package.json");
        assert_eq!(commands[0].cwd, None);
        assert_eq!(commands[0].description.as_deref(), Some("vite"));
    }
}
