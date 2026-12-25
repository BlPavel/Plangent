//! Execution of one shell command with streaming log capture, timeout and
//! cancellation.
//!
//! The process runs through the platform shell (`cmd.exe /D /S /C` on Windows,
//! `/bin/sh -c` elsewhere). Stdout and stderr are streamed into the command's
//! temporary log up to the byte cap. On timeout or cancellation the process
//! tree is stopped through [`plangent_terminals::SystemProcessTree`].

use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use plangent_terminals::{ProcessTree, SystemProcessTree};

use crate::models::{
    CommandCancellation, CommandRequest, CommandResult, CommandsError, CommandsResult,
};
use crate::runner::logs::LogSink;
use crate::runner::output_trim::trim_output;

const DEFAULT_MAX_CHARS: usize = 12000;

fn lock_sink(sink: &Arc<Mutex<LogSink>>) -> MutexGuard<'_, LogSink> {
    sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn build_shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        let mut process = Command::new(shell);
        process.arg("/D").arg("/S").arg("/C");
        {
            use std::os::windows::process::CommandExt;
            let standard = process.as_std_mut();
            standard.raw_arg(format!("\"{command}\""));
            // CREATE_NO_WINDOW: match Node's `windowsHide: true`.
            standard.creation_flags(0x0800_0000);
        }
        process
    }
    #[cfg(not(windows))]
    {
        let mut process = Command::new("/bin/sh");
        process.arg("-c").arg(command);
        process
    }
}

async fn pump<R>(mut reader: R, sink: Arc<Mutex<LogSink>>) -> io::Result<()>
where
    R: AsyncRead + Unpin,
{
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        let mut guard = lock_sink(&sink);
        guard.write_chunk(&buffer[..read])?;
    }
}

fn exit_details(status: &ExitStatus) -> (Option<i32>, Option<String>) {
    if let Some(code) = status.code() {
        return (Some(code), None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return (None, Some(signal_name(signal)));
        }
    }
    (None, None)
}

#[cfg(unix)]
fn signal_name(signal: i32) -> String {
    match signal {
        1 => "SIGHUP".to_string(),
        2 => "SIGINT".to_string(),
        3 => "SIGQUIT".to_string(),
        6 => "SIGABRT".to_string(),
        9 => "SIGKILL".to_string(),
        13 => "SIGPIPE".to_string(),
        15 => "SIGTERM".to_string(),
        other => format!("SIG{other}"),
    }
}

struct FinishStatus {
    exit_code: Option<i32>,
    signal: Option<String>,
    timed_out: bool,
    cancelled: bool,
}

fn finalize_result(
    request: &CommandRequest,
    id: &str,
    log_path: &Path,
    started: Instant,
    status: FinishStatus,
) -> CommandsResult<CommandResult> {
    let bytes = std::fs::read(log_path)?;
    let raw = String::from_utf8_lossy(&bytes);
    let max_chars = request.max_chars.unwrap_or(DEFAULT_MAX_CHARS);
    let marker = |omitted_lines: usize| {
        format!(
            "[… {omitted_lines} lines omitted; read them with command_output id={id} (grep or from/count)]"
        )
    };
    let trimmed = trim_output(&raw, max_chars, marker);
    Ok(CommandResult {
        id: id.to_string(),
        exit_code: status.exit_code,
        signal: status.signal,
        timed_out: status.timed_out,
        cancelled: status.cancelled,
        queue_timed_out: false,
        waited_ms: 0,
        ran_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        output: trimmed.text,
        omitted_lines: trimmed.omitted_lines,
    })
}

async fn kill_tree(process_tree: &SystemProcessTree, pid: u32) -> CommandsResult<()> {
    process_tree
        .kill_process_tree(pid)
        .await
        .map_err(|error| CommandsError::Io {
            message: error.to_string(),
        })
}

/// Runs one command request into an already allocated log file.
pub async fn execute(
    request: &CommandRequest,
    id: &str,
    log_path: &Path,
    process_tree: &SystemProcessTree,
    cancel: Arc<dyn CommandCancellation>,
) -> CommandsResult<CommandResult> {
    let started = Instant::now();
    let sink = Arc::new(Mutex::new(LogSink::open(log_path)?));

    let mut command = build_shell_command(&request.command);
    command
        .current_dir(&request.cwd)
        .envs(&request.env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            {
                let mut guard = lock_sink(&sink);
                let _ = guard.write_chunk(format!("\n{error}").as_bytes());
            }
            drop(sink);
            return finalize_result(
                request,
                id,
                log_path,
                started,
                FinishStatus {
                    exit_code: Some(127),
                    signal: None,
                    timed_out: false,
                    cancelled: false,
                },
            );
        }
    };
    let pid = child.id().unwrap_or(0);
    let mut pumps = tokio::task::JoinSet::new();
    if let Some(stdout) = child.stdout.take() {
        let sink = Arc::clone(&sink);
        pumps.spawn(async move {
            let _ = pump(stdout, sink).await;
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let sink = Arc::clone(&sink);
        pumps.spawn(async move {
            let _ = pump(stderr, sink).await;
        });
    }

    let mut timed_out = false;
    let mut cancelled = false;
    let mut timeout_done = false;
    let mut cancel_done = false;
    let mut kill_error: Option<CommandsError> = None;
    let timeout = tokio::time::sleep(Duration::from_millis(request.timeout_ms));
    tokio::pin!(timeout);
    let cancel_future = cancel.cancelled();
    tokio::pin!(cancel_future);

    let wait_result: io::Result<ExitStatus> = loop {
        let outcome = tokio::select! {
            biased;
            result = child.wait() => Some(result),
            _ = &mut cancel_future, if !cancel_done => {
                cancel_done = true;
                cancelled = true;
                if let Err(error) = kill_tree(process_tree, pid).await {
                    let _ = child.kill().await;
                    kill_error = Some(error);
                }
                None
            }
            _ = &mut timeout, if !timeout_done => {
                timeout_done = true;
                timed_out = true;
                if let Err(error) = kill_tree(process_tree, pid).await {
                    let _ = child.kill().await;
                    kill_error = Some(error);
                }
                None
            }
        };
        if let Some(result) = outcome {
            break result;
        }
    };

    // The shell may exit while a descendant still keeps stdout/stderr open.
    // Drain buffered output, but only until the same deadline or cancellation
    // stops the command; then drop the readers so the result returns and the
    // heavy slot is released.
    loop {
        if pumps.is_empty() {
            break;
        }
        tokio::select! {
            biased;
            _ = &mut cancel_future, if !cancel_done => {
                cancelled = true;
                if let Err(error) = kill_tree(process_tree, pid).await {
                    let _ = child.kill().await;
                    kill_error = Some(error);
                }
                pumps.abort_all();
                break;
            }
            _ = &mut timeout, if !timeout_done => {
                timed_out = true;
                if let Err(error) = kill_tree(process_tree, pid).await {
                    let _ = child.kill().await;
                    kill_error = Some(error);
                }
                pumps.abort_all();
                break;
            }
            joined = pumps.join_next() => {
                if joined.is_none() {
                    break;
                }
            }
        }
    }
    while pumps.join_next().await.is_some() {}
    drop(sink);

    if let Some(error) = kill_error {
        return Err(error);
    }

    let (exit_code, signal) = match wait_result {
        Ok(status) => exit_details(&status),
        Err(error) => {
            let _ = std::fs::OpenOptions::new()
                .append(true)
                .open(log_path)
                .and_then(|mut file| {
                    use std::io::Write;
                    file.write_all(format!("\n{error}").as_bytes())
                });
            (Some(127), None)
        }
    };
    finalize_result(
        request,
        id,
        log_path,
        started,
        FinishStatus {
            exit_code,
            signal,
            timed_out,
            cancelled,
        },
    )
}
