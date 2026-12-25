//! Cross-platform process launching helpers shared by the ACP transport, CLI
//! installation and subscription limits readers.
//!
//! Commands are resolved against the supplied environment (`PATH` and
//! `PATHEXT` on Windows), never through a shell, so arbitrary arguments cannot
//! be interpreted as shell syntax. `.cmd`/`.bat` shims are started through the
//! standard library batch-file support with escaped arguments.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use plangent_terminals::{ProcessTree, SystemProcessTree};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStderr, Command};
use tokio::task::JoinHandle;

use crate::models::{AgentsError, AgentsResult};

/// Returns the last path component without a Windows script/executable suffix
/// (`cmd`, `exe`, `bat`) in lowercase.
pub fn executable_name(command: &str) -> String {
    let trimmed = command.trim();
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    for suffix in [".cmd", ".exe", ".bat"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            return stripped.to_string();
        }
    }
    base
}

/// Looks up an environment variable by exact name and then case-insensitively.
pub fn env_value<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    if let Some(value) = env.get(key) {
        return Some(value.as_str());
    }
    env.iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
        .map(|(_, value)| value.as_str())
}

/// Path list from `PATH`/`Path`.
pub fn env_path(env: &BTreeMap<String, String>) -> String {
    env_value(env, "PATH").unwrap_or("").to_string()
}

fn path_extensions(env: &BTreeMap<String, String>) -> Vec<String> {
    if !cfg!(windows) {
        return vec![String::new()];
    }
    let raw = env_value(env, "PATHEXT")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(".COM;.EXE;.BAT;.CMD");
    default_extensions(raw)
}

fn default_extensions(raw: &str) -> Vec<String> {
    raw.split(';')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

fn executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

fn windows_candidates(base: &Path, extensions: &[String]) -> Vec<PathBuf> {
    let text = base.to_string_lossy().to_ascii_lowercase();
    if extensions
        .iter()
        .any(|extension| !extension.is_empty() && text.ends_with(&extension.to_ascii_lowercase()))
    {
        return vec![base.to_path_buf()];
    }
    // Real executable extensions first: npm also installs an extensionless shell
    // shim for Git Bash next to the `.cmd`/`.ps1` wrappers, and Windows cannot
    // execute that shim directly (os error 193). Keep the bare path as a
    // last-resort fallback for extensionless executables.
    let mut candidates = Vec::new();
    for extension in extensions {
        if extension.is_empty() {
            continue;
        }
        let mut joined = base.as_os_str().to_os_string();
        joined.push(extension);
        candidates.push(PathBuf::from(joined));
    }
    candidates.push(base.to_path_buf());
    candidates
}

/// Resolves a command exactly like process spawning does: an explicit path or a
/// `PATH` lookup with platform extensions.
pub fn find_executable(command: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if command.trim().is_empty() {
        return None;
    }
    let extensions = path_extensions(env);
    let check = |base: &Path| -> Option<PathBuf> {
        if cfg!(windows) {
            windows_candidates(base, &extensions)
                .into_iter()
                .find(|candidate| executable_file(candidate))
        } else if executable_file(base) {
            Some(base.to_path_buf())
        } else {
            None
        }
    };
    if command.contains('/') || command.contains('\\') || Path::new(command).is_absolute() {
        return check(Path::new(command));
    }
    let path = env_path(env);
    for folder in std::env::split_paths(&path) {
        if folder.as_os_str().is_empty() {
            continue;
        }
        if let Some(found) = check(&folder.join(command)) {
            return Some(found);
        }
    }
    None
}

/// Whether a command can be launched from the supplied environment.
pub fn is_command_available(command: &str, env: &BTreeMap<String, String>) -> bool {
    find_executable(command, env).is_some()
}

/// Builds a `Command` with a cleared inherited environment and the exact
/// supplied map, resolving batch shims through the platform path lookup.
pub fn build_command(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: Option<&Path>,
) -> Command {
    let target = find_executable(program, env).unwrap_or_else(|| PathBuf::from(program));
    let mut command = Command::new(target);
    command.args(args);
    command.env_clear();
    command.envs(env);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    // Match the former Node launcher's `windowsHide: true`. The packaged app
    // has no console, so a console child without this flag gets its own terminal
    // window, and closing that window terminates the agent process.
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Spawns a piped child process.
pub fn spawn_piped(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: Option<&Path>,
) -> AgentsResult<Child> {
    let mut command = build_command(program, args, env, cwd);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.spawn().map_err(|error| {
        AgentsError::acp(format!("Failed to start ACP adapter «{program}»: {error}"))
    })
}

fn keep_tail(text: &mut String, limit: usize) {
    if text.len() <= limit {
        return;
    }
    let mut start = text.len() - limit;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text.drain(..start);
}

/// Spawns a background task that drains stderr and keeps only the last `limit`
/// bytes of decoded text for diagnostics.
pub fn spawn_stderr_collector(
    mut stderr: ChildStderr,
    limit: usize,
) -> (Arc<Mutex<String>>, JoinHandle<()>) {
    let buffer = Arc::new(Mutex::new(String::new()));
    let target = Arc::clone(&buffer);
    let handle = tokio::spawn(async move {
        let mut chunk = [0_u8; 2048];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&chunk[..read]);
                    let mut guard = target.lock().expect("stderr buffer mutex");
                    guard.push_str(&text);
                    keep_tail(&mut guard, limit);
                }
            }
        }
    });
    (buffer, handle)
}

/// Reads the collected stderr snapshot.
pub fn stderr_snapshot(buffer: &Arc<Mutex<String>>) -> String {
    buffer.lock().expect("stderr buffer mutex").clone()
}

/// Stops a running child process through the OS process tree, then makes sure
/// the OS process is gone and reaped.
pub async fn terminate_process(pid: u32, child: &mut Child) -> AgentsResult<()> {
    let first = SystemProcessTree::new().kill_process_tree(pid).await;
    let _ = child.kill().await;
    let _ = child.wait().await;
    // An already-terminated root can stay in the process table until its child
    // handle is reaped, so a failed first pass is re-checked after `wait()`.
    let termination = match first {
        Ok(()) => Ok(()),
        Err(_) => SystemProcessTree::new().kill_process_tree(pid).await,
    };
    termination.map_err(|error| AgentsError::internal(error.to_string()))
}

/// Keeps only the last `limit` characters of a diagnostic string.
pub fn tail_chars(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    text.chars().skip(count - limit).collect()
}

/// Captured result of a short-lived CLI command.
#[derive(Debug, Clone)]
pub struct CapturedOutput {
    /// Exit code when the process exited normally.
    pub code: Option<i32>,
    /// Decoded stdout.
    pub stdout: String,
    /// Decoded stderr.
    pub stderr: String,
}

/// Runs a command without a shell, captures stdout/stderr and kills it on
/// timeout.
pub async fn run_captured(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: Option<&Path>,
    timeout_duration: std::time::Duration,
    timeout_message: &str,
) -> Result<CapturedOutput, String> {
    let mut command = build_command(program, args, env, cwd);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "stdout is not piped".to_string())?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| "stderr is not piped".to_string())?;
    let stdout_task = tokio::spawn(async move {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer).await;
        buffer
    });
    let stderr_task = tokio::spawn(async move {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer).await;
        buffer
    });
    let status = match tokio::time::timeout(timeout_duration, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(error.to_string());
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(timeout_message.to_string());
        }
    };
    let stdout = stdout_task.await.unwrap_or_default();
    let stderr = stderr_task.await.unwrap_or_default();
    Ok(CapturedOutput {
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// Same as [`spawn_piped`], but with an explicit null stdin (used by one-shot
/// CLI queries that only write JSON to stdout).
pub fn spawn_with_null_stdin(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: Option<&Path>,
) -> AgentsResult<Child> {
    let mut command = build_command(program, args, env, cwd);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
        .spawn()
        .map_err(|error| AgentsError::internal(format!("CLI «{program}» не запустился: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_candidates_try_pathext_before_extensionless_shim() {
        let extensions: Vec<String> = [".COM", ".EXE", ".BAT", ".CMD"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let candidates = windows_candidates(Path::new("C:\\tools\\opencode"), &extensions);
        assert_eq!(
            candidates,
            vec![
                PathBuf::from("C:\\tools\\opencode.COM"),
                PathBuf::from("C:\\tools\\opencode.EXE"),
                PathBuf::from("C:\\tools\\opencode.BAT"),
                PathBuf::from("C:\\tools\\opencode.CMD"),
                PathBuf::from("C:\\tools\\opencode"),
            ]
        );
    }

    #[test]
    fn windows_candidates_keep_explicit_extension() {
        let extensions: Vec<String> = [".COM", ".CMD"].into_iter().map(str::to_string).collect();
        let candidates = windows_candidates(Path::new("C:\\tools\\opencode.cmd"), &extensions);
        assert_eq!(candidates, vec![PathBuf::from("C:\\tools\\opencode.cmd")]);
    }

    #[cfg(windows)]
    #[test]
    fn find_executable_skips_extensionless_npm_shim() {
        let dir = tempfile::tempdir().expect("tempdir");
        let shim = dir.path().join("opencode");
        let script = dir.path().join("opencode.cmd");
        std::fs::write(&shim, "#!/bin/sh\n").expect("write shim");
        std::fs::write(&script, "@echo off\r\n").expect("write cmd");
        let mut env = BTreeMap::new();
        env.insert(
            "PATH".to_string(),
            dir.path().to_string_lossy().into_owned(),
        );
        env.insert("PATHEXT".to_string(), ".COM;.EXE;.BAT;.CMD".to_string());
        let found = find_executable("opencode", &env).expect("resolved");
        assert_eq!(found.parent(), Some(dir.path()));
        assert!(found
            .file_name()
            .expect("file name")
            .to_string_lossy()
            .eq_ignore_ascii_case("opencode.cmd"));
    }
}
