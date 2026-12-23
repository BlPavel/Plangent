//! Execution of the Git CLI: streams, redaction, timeouts and cancellation.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use regex::Regex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStderr, ChildStdout, Command};

use crate::contract::{GitContext, GitError, GitOutput, GitResult, ProgressSink};

/// Commands that run the repository's hooks. `--literal-pathspecs` is exported
/// to hooks as `GIT_LITERAL_PATHSPECS` and breaks their own globs.
const HOOK_COMMANDS: &[&str] = &[
    "commit", "push", "switch", "checkout", "merge", "pull", "rebase", "clone",
];

/// Only these talk to the remote: elsewhere "Permission denied" is a locked
/// file, not a login.
const NETWORK_COMMANDS: &[&str] = &["fetch", "pull", "push", "clone", "ls-remote"];

/// Standard output retained for callers that return repository data.
const MAX_STDOUT_BYTES: usize = 64 * 1024 * 1024;

const READ_CHUNK: usize = 16 * 1024;

/// A process invocation independent of Git-specific argument rewriting.
pub(crate) struct ProcessSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub stdin: Option<Vec<u8>>,
    pub env: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
    pub hide_window: bool,
}

/// Runs a Git command in `root`.
///
/// `args` are Git arguments without the program and without the global
/// `-c core.quotepath=off` / `--literal-pathspecs` switches, which this function
/// adds. `stdin` is forwarded to Git and then closed.
pub(crate) async fn run_git<S: AsRef<std::ffi::OsStr>>(
    root: &Path,
    args: &[S],
    stdin: Option<&[u8]>,
    context: &GitContext,
) -> GitResult<GitOutput> {
    run_git_full(root, args, stdin, context, &[], &[], true).await
}

/// Runs a writing Git command with extra environment variables, for example a
/// non-interactive editor while continuing a conflicted operation.
pub(crate) async fn run_git_with_env<S: AsRef<OsStr>>(
    root: &Path,
    args: &[S],
    stdin: Option<&[u8]>,
    context: &GitContext,
    env: &[(&str, &str)],
) -> GitResult<GitOutput> {
    let extra: Vec<(OsString, OsString)> = env
        .iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect();
    run_git_full(root, args, stdin, context, &[], &extra, true).await
}

/// Runs a read-only Git command. Optional index locks are disabled so a read
/// never refreshes or rewrites the developer's index.
pub(crate) async fn run_git_read<S: AsRef<std::ffi::OsStr>>(
    root: &Path,
    args: &[S],
    stdin: Option<&[u8]>,
    context: &GitContext,
) -> GitResult<GitOutput> {
    run_git_full(
        root,
        args,
        stdin,
        context,
        &["--no-optional-locks"],
        &[],
        true,
    )
    .await
}

/// Runs a read-only Git command and returns its output even when Git exits with
/// a non-zero code. Callers classify the code themselves, for example when a
/// diff exits with 1 after finding differences.
pub(crate) async fn run_git_read_output<S: AsRef<std::ffi::OsStr>>(
    root: &Path,
    args: &[S],
    stdin: Option<&[u8]>,
    context: &GitContext,
) -> GitResult<GitOutput> {
    run_git_full(
        root,
        args,
        stdin,
        context,
        &["--no-optional-locks"],
        &[],
        false,
    )
    .await
}

/// Read-only Git command with extra environment variables.
pub(crate) async fn run_git_read_with_env<S: AsRef<std::ffi::OsStr>>(
    root: &Path,
    args: &[S],
    stdin: Option<&[u8]>,
    context: &GitContext,
    env: &[(OsString, OsString)],
) -> GitResult<GitOutput> {
    run_git_full(
        root,
        args,
        stdin,
        context,
        &["--no-optional-locks"],
        env,
        true,
    )
    .await
}

async fn run_git_full<S: AsRef<std::ffi::OsStr>>(
    root: &Path,
    args: &[S],
    stdin: Option<&[u8]>,
    context: &GitContext,
    leading_options: &[&str],
    extra_env: &[(OsString, OsString)],
    require_success: bool,
) -> GitResult<GitOutput> {
    let subcommand = args
        .first()
        .and_then(|argument| argument.as_ref().to_str())
        .unwrap_or_default();
    let hooks = HOOK_COMMANDS.contains(&subcommand);

    let mut full: Vec<OsString> = Vec::with_capacity(args.len() + leading_options.len() + 2);
    full.push(OsString::from("-c"));
    full.push(OsString::from("core.quotepath=off"));
    full.extend(leading_options.iter().map(OsString::from));
    if !hooks {
        full.push(OsString::from("--literal-pathspecs"));
    }
    full.extend(args.iter().map(|argument| argument.as_ref().to_os_string()));

    let mut env = vec![
        (OsString::from("GIT_TERMINAL_PROMPT"), OsString::from("0")),
        (OsString::from("GIT_PAGER"), OsString::from("cat")),
        (OsString::from("GCM_INTERACTIVE"), OsString::from("never")),
    ];
    env.extend(extra_env.iter().cloned());

    let spec = ProcessSpec {
        program: OsString::from("git"),
        args: full,
        cwd: root.to_path_buf(),
        stdin: stdin.map(|bytes| bytes.to_vec()),
        env,
        env_remove: if hooks {
            vec![OsString::from("GIT_LITERAL_PATHSPECS")]
        } else {
            Vec::new()
        },
        hide_window: true,
    };

    let output = run_process(spec, context).await?;
    if !require_success || output.success() {
        Ok(output)
    } else {
        Err(classify_failure(subcommand, &output.output, output.code))
    }
}

/// Buffers shared with the stream reader, so a command whose child exited but
/// whose pipe is still held by another process still returns what it produced.
struct SharedOutput {
    stdout: Vec<u8>,
    stdout_truncated: bool,
    tail: OutputTail,
}

impl SharedOutput {
    fn new(output_limit: usize) -> Self {
        Self {
            stdout: Vec::new(),
            stdout_truncated: false,
            tail: OutputTail::new(output_limit),
        }
    }

    fn push_stdout(&mut self, bytes: &[u8]) {
        if self.stdout.len() >= MAX_STDOUT_BYTES {
            self.stdout_truncated = true;
            return;
        }
        let room = MAX_STDOUT_BYTES - self.stdout.len();
        if bytes.len() <= room {
            self.stdout.extend_from_slice(bytes);
        } else {
            self.stdout.extend_from_slice(&bytes[..room]);
            self.stdout_truncated = true;
        }
    }

    fn snapshot(&self) -> OutputBuffers {
        OutputBuffers {
            stdout: self.stdout.clone(),
            stdout_truncated: self.stdout_truncated,
            output: self.tail.text.clone(),
            output_truncated: self.tail.truncated,
        }
    }
}

/// Reads both output streams until EOF, publishing redacted chunks as progress
/// and keeping the collected buffers in the shared state.
async fn read_streams(
    mut stdout: ChildStdout,
    mut stderr: ChildStderr,
    context: GitContext,
    shared: Arc<Mutex<SharedOutput>>,
) -> GitResult<()> {
    let progress = context.progress().cloned();
    let mut stdout_text = Utf8Stream::new();
    let mut stderr_text = Utf8Stream::new();
    let mut stdout_redactor = StreamingRedactor::new();
    let mut stderr_redactor = StreamingRedactor::new();
    let mut stdout_chunk = vec![0u8; READ_CHUNK];
    let mut stderr_chunk = vec![0u8; READ_CHUNK];
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut read_error: Option<std::io::Error> = None;

    while stdout_open || stderr_open {
        tokio::select! {
            read = stdout.read(&mut stdout_chunk), if stdout_open => {
                match read {
                    Ok(0) => {
                        stdout_open = false;
                        let text = stdout_text.finish();
                        let mut last = stdout_redactor.push(&text);
                        last.push_str(&stdout_redactor.finish());
                        publish(&last, progress.as_ref(), &shared);
                    }
                    Ok(count) => {
                        {
                            let mut output = shared.lock().expect("output buffers");
                            output.push_stdout(&stdout_chunk[..count]);
                        }
                        let text = stdout_text.push(&stdout_chunk[..count]);
                        let redacted = stdout_redactor.push(&text);
                        publish(&redacted, progress.as_ref(), &shared);
                    }
                    Err(error) => {
                        stdout_open = false;
                        if read_error.is_none() {
                            read_error = Some(error);
                        }
                        let text = stdout_text.finish();
                        let mut last = stdout_redactor.push(&text);
                        last.push_str(&stdout_redactor.finish());
                        publish(&last, progress.as_ref(), &shared);
                    }
                }
            }
            read = stderr.read(&mut stderr_chunk), if stderr_open => {
                match read {
                    Ok(0) => {
                        stderr_open = false;
                        let text = stderr_text.finish();
                        let mut last = stderr_redactor.push(&text);
                        last.push_str(&stderr_redactor.finish());
                        publish(&last, progress.as_ref(), &shared);
                    }
                    Ok(count) => {
                        let text = stderr_text.push(&stderr_chunk[..count]);
                        let redacted = stderr_redactor.push(&text);
                        publish(&redacted, progress.as_ref(), &shared);
                    }
                    Err(error) => {
                        stderr_open = false;
                        if read_error.is_none() {
                            read_error = Some(error);
                        }
                        let text = stderr_text.finish();
                        let mut last = stderr_redactor.push(&text);
                        last.push_str(&stderr_redactor.finish());
                        publish(&last, progress.as_ref(), &shared);
                    }
                }
            }
        }
    }
    match read_error {
        Some(error) => Err(GitError::Io {
            message: format!("Git output read failed: {error}"),
        }),
        None => Ok(()),
    }
}

fn publish(redacted: &str, progress: Option<&ProgressSink>, shared: &Arc<Mutex<SharedOutput>>) {
    if redacted.is_empty() {
        return;
    }
    {
        let mut output = shared.lock().expect("output buffers");
        output.tail.push(redacted);
    }
    if let Some(progress) = progress {
        progress(redacted);
    }
}

/// Runs one process, collecting raw standard output and a redacted diagnostic
/// tail. Cancellation and timeout terminate the process tree and wait for it
/// before this future resolves, so the caller's lock is released only after the
/// children are gone.
pub(crate) async fn run_process(spec: ProcessSpec, context: &GitContext) -> GitResult<GitOutput> {
    context.check_cancelled()?;
    let output_limit = context.output_limit();

    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (name, value) in &spec.env {
        command.env(name, value);
    }
    for name in &spec.env_remove {
        command.env_remove(name);
    }
    #[cfg(windows)]
    {
        if spec.hide_window {
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
    }

    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            GitError::GitUnavailable {
                message: format!("{}: {error}", spec.program.to_string_lossy()),
            }
        } else {
            GitError::Io {
                message: error.to_string(),
            }
        }
    })?;
    let pid = child.id();

    let stdout = child.stdout.take().ok_or_else(|| GitError::Io {
        message: "Git standard output is unavailable".into(),
    })?;
    let stderr = child.stderr.take().ok_or_else(|| GitError::Io {
        message: "Git standard error is unavailable".into(),
    })?;

    let stdin_task = match spec.stdin {
        Some(input) => {
            let mut stdin = child.stdin.take().ok_or_else(|| GitError::Io {
                message: "Git standard input is unavailable".into(),
            })?;
            Some(tokio::spawn(async move {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
            }))
        }
        None => {
            // Dropping the handle closes the pipe, so Git never waits for input.
            drop(child.stdin.take());
            None
        }
    };

    let shared = Arc::new(Mutex::new(SharedOutput::new(output_limit)));
    // Drive the pipe reader inline instead of in a spawned task. When the
    // runtime is busy with hundreds of concurrent Git calls, a separate reader
    // task can be scheduled too late; the grace period below would expire
    // before it reads the child's output, returning an empty stdout for a
    // successful command. Polling the reader here guarantees available output
    // is collected before the grace period is checked.
    let mut reader = Box::pin(read_streams(
        stdout,
        stderr,
        context.clone(),
        Arc::clone(&shared),
    ));
    let mut reader_done = false;
    let mut reader_result: Option<GitResult<()>> = None;

    let timeout = context.timeout();
    let timer = async move {
        match timeout {
            Some(duration) => tokio::time::sleep(duration).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(timer);

    let mut termination: Option<GitError> = None;
    let mut wait_result: Option<std::io::Result<ExitStatus>> = None;

    while wait_result.is_none() && termination.is_none() {
        tokio::select! {
            result = child.wait() => {
                wait_result = Some(result);
            }
            result = &mut reader, if !reader_done => {
                reader_done = true;
                reader_result = Some(result);
            }
            _ = context.cancelled() => {
                termination = Some(GitError::cancelled());
            }
            _ = &mut timer => {
                termination = Some(GitError::Timeout { output: String::new() });
            }
        }
    }

    if let Some(error) = termination {
        if let Some(pid) = pid {
            terminate_process_tree(pid).await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
        if !reader_done {
            let _ = tokio::time::timeout(Duration::from_secs(2), &mut reader).await;
        }

        if let Some(task) = stdin_task {
            let _ = task.await;
        }
        let buffers = shared.lock().expect("output buffers").snapshot();
        return Err(error.with_output(buffers.output));
    }

    if !reader_done {
        // Another process may hold the write end of a pipe. The child itself
        // is done, so its produced output is collected up to a bounded grace
        // period.
        match tokio::time::timeout(Duration::from_secs(2), &mut reader).await {
            Ok(result) => reader_result = Some(result),
            Err(_) => {}
        }
    }

    if let Some(task) = stdin_task {
        let _ = task.await;
    }

    if let Some(Err(error)) = reader_result {
        return Err(error);
    }

    let buffers = shared.lock().expect("output buffers").snapshot();

    let status = match wait_result {
        Some(Ok(status)) => status,
        Some(Err(error)) => {
            return Err(GitError::Io {
                message: error.to_string(),
            })
        }
        None => {
            return Err(GitError::Io {
                message: "Git process was not reaped".into(),
            })
        }
    };

    Ok(GitOutput {
        code: status.code(),
        stdout: buffers.stdout,
        stdout_truncated: buffers.stdout_truncated,
        output: buffers.output,
        output_truncated: buffers.output_truncated,
    })
}

struct OutputBuffers {
    stdout: Vec<u8>,
    stdout_truncated: bool,
    output: String,
    output_truncated: bool,
}

/// Terminates the process and every descendant, then returns. Callers await it
/// before releasing a Git lock.
pub(crate) async fn terminate_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        terminate_windows_tree(pid).await;
    }
    #[cfg(unix)]
    {
        let mut descendants = vec![pid];
        if let Ok(output) = Command::new("ps")
            .args(["-eo", "pid=,ppid="])
            .output()
            .await
        {
            let rows: Vec<(u32, u32)> = String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
                })
                .collect();
            let mut previous = 0;
            while previous != descendants.len() {
                previous = descendants.len();
                for (child, parent) in &rows {
                    if descendants.contains(parent) && !descendants.contains(child) {
                        descendants.push(*child);
                    }
                }
            }
        }
        // Stop the command itself first. A hook's shell continues after its
        // sleeping child is killed and can let Git finish the write before a
        // deepest-first kill reaches Git; the child tree is killed right after.
        if let Some((root_process, children)) = descendants.split_first() {
            for child in std::iter::once(root_process).chain(children.iter().rev()) {
                let _ = Command::new("kill")
                    .args(["-9", &child.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await;
            }
        }
    }
}

/// Kills the native Windows tree and then the MSYS children whose native parent
/// is outside that tree. Git hooks are MSYS processes (`sh`, `sleep`) and
/// `taskkill /T` alone can leave them holding the output pipes.
#[cfg(windows)]
async fn terminate_windows_tree(pid: u32) {
    use std::collections::HashSet;

    struct Row {
        pid: u32,
        parent: u32,
        native: u32,
    }

    let rows: Vec<Row> = match tokio::process::Command::new("git")
        .args(["--exec-path"])
        .output()
        .await
    {
        Ok(exec_path) => {
            let exec_path = String::from_utf8_lossy(&exec_path.stdout).trim().to_owned();
            let ps = PathBuf::from(exec_path).join("../../../usr/bin/ps.exe");
            match tokio::process::Command::new(ps).arg("-W").output().await {
                Ok(output) => String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter_map(|line| {
                        let mut fields = line.split_whitespace();
                        Some(Row {
                            pid: fields.next()?.parse().ok()?,
                            parent: fields.next()?.parse().ok()?,
                            native: fields.nth(1)?.parse().ok()?,
                        })
                    })
                    .collect(),
                Err(_) => Vec::new(),
            }
        }
        Err(_) => Vec::new(),
    };

    let direct = tokio::process::Command::new("taskkill.exe")
        .args(["/pid", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .await;
    let mut killed: HashSet<u32> = HashSet::from([pid]);
    if let Ok(output) = direct {
        for token in String::from_utf8_lossy(&output.stdout)
            .split(|character: char| !character.is_ascii_digit())
        {
            if let Ok(value) = token.parse() {
                killed.insert(value);
            }
        }
    }

    let mut logical: HashSet<u32> = rows
        .iter()
        .filter(|row| killed.contains(&row.native))
        .map(|row| row.pid)
        .collect();
    logical.insert(pid);
    let mut previous = logical.len();
    loop {
        for row in &rows {
            if logical.contains(&row.parent) {
                logical.insert(row.pid);
            }
        }
        if logical.len() == previous {
            break;
        }
        previous = logical.len();
    }

    for row in rows {
        if logical.contains(&row.pid) && !killed.contains(&row.native) {
            let _ = tokio::process::Command::new("taskkill.exe")
                .args(["/pid", &row.native.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .status()
                .await;
        }
    }
}

pub(crate) fn classify_failure(subcommand: &str, output: &str, code: Option<i32>) -> GitError {
    let lower = output.to_lowercase();
    if NETWORK_COMMANDS.contains(&subcommand) && is_authentication_failure(&lower) {
        return GitError::Authentication {
            output: output.to_owned(),
        };
    }
    if subcommand == "pull" && is_divergence(&lower) {
        return GitError::Diverged {
            output: output.to_owned(),
        };
    }
    if HOOK_COMMANDS.contains(&subcommand) && is_hook_rejection(&lower) {
        return GitError::HookRejected {
            output: output.to_owned(),
        };
    }
    if is_conflict(&lower) {
        return GitError::Conflict {
            output: output.to_owned(),
        };
    }
    GitError::Failed {
        code,
        output: output.to_owned(),
    }
}

fn is_authentication_failure(lower: &str) -> bool {
    [
        "authentication failed",
        "could not read username",
        "permission denied",
        "access denied",
        "http basic: access denied",
        "terminal prompts disabled",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_divergence(lower: &str) -> bool {
    lower.contains("diverg")
        || lower.contains("fast-forward")
        || lower.contains("not possible to fast-forward")
}

fn is_hook_rejection(lower: &str) -> bool {
    lower.contains("hook")
        && ["declined", "failed", "exited with code", "rejected"]
            .iter()
            .any(|needle| lower.contains(needle))
}

fn is_conflict(lower: &str) -> bool {
    lower.contains("conflict (")
        || lower.contains("automatic merge failed")
        || lower.contains("needs merge")
        || lower.contains("resolve all conflicts manually")
}

/// Replaces credentials in HTTP(S) URLs of Git output: `https://user:pass@host`
/// becomes `https://***@host`.
pub(crate) fn redact_git_output(text: &str) -> String {
    static CREDENTIALS: OnceLock<Regex> = OnceLock::new();
    let regex = CREDENTIALS.get_or_init(|| {
        Regex::new(r"(?i)(https?://)[^\s/@]+(?::[^\s/@]*)?@").expect("valid redaction regex")
    });
    regex.replace_all(text, "${1}***@").into_owned()
}

/// Decodes a byte stream incrementally, keeping incomplete UTF-8 sequences for
/// the next chunk.
struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut decoded = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    decoded.push_str(text);
                    self.pending.clear();
                    break;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        let text = std::str::from_utf8(&self.pending[..valid])
                            .expect("valid prefix")
                            .to_owned();
                        decoded.push_str(&text);
                        self.pending.drain(..valid);
                    }
                    match error.error_len() {
                        None => break,
                        Some(invalid) => {
                            decoded.push('\u{FFFD}');
                            self.pending.drain(..invalid);
                        }
                    }
                }
            }
        }
        decoded
    }

    fn finish(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        text
    }
}

/// Redacts credentials while keeping a trailing fragment that a later chunk
/// could turn into a credentials URL. This keeps the stream free of secrets even
/// when Git writes a URL in several chunks.
struct StreamingRedactor {
    pending: String,
}

/// Proper prefixes of `http://` and `https://`. A token ending with one of them
/// may become a scheme, so the prefix is held until the next chunk.
const SCHEME_PREFIXES: &[&str] = &[
    "http:/", "https:/", "http:", "https:", "http", "https", "htt", "ht", "h",
];

impl StreamingRedactor {
    fn new() -> Self {
        Self {
            pending: String::new(),
        }
    }

    fn push(&mut self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        self.pending.push_str(text);
        let safe = self.safe_len();
        let tail = self.pending.split_off(safe);
        let head = std::mem::replace(&mut self.pending, tail);
        redact_git_output(&head)
    }

    fn finish(&mut self) -> String {
        let text = std::mem::take(&mut self.pending);
        redact_git_output(&text)
    }

    /// Last byte index of `pending` that is guaranteed not to take part in a
    /// credentials URL completed by a future chunk.
    fn safe_len(&self) -> usize {
        let text = &self.pending;
        let token_start = text
            .char_indices()
            .rev()
            .find(|(_, character)| character.is_whitespace())
            .map(|(index, character)| index + character.len_utf8())
            .unwrap_or(0);
        let token = &text[token_start..];
        let mut hold = text.len();

        for prefix in SCHEME_PREFIXES {
            let start = token.len().saturating_sub(prefix.len());
            if token.len() >= prefix.len()
                && token.is_char_boundary(start)
                && token[start..].eq_ignore_ascii_case(prefix)
            {
                hold = hold.min(text.len() - prefix.len());
            }
        }

        // An URL that has no whitespace, `/` or `@` after its scheme may still
        // receive `user:password@` in the next chunk.
        let lower = text.to_ascii_lowercase();
        for scheme in ["https://", "http://"] {
            let mut from = 0;
            while let Some(relative) = lower[from..].find(scheme) {
                let index = from + relative;
                let after = &text[index + scheme.len()..];
                if !after.chars().any(|character| {
                    character.is_whitespace() || character == '/' || character == '@'
                }) {
                    hold = hold.min(index);
                }
                from = index + 1;
            }
        }

        hold
    }
}

/// Keeps the last `limit` bytes of a stream at a character boundary.
struct OutputTail {
    text: String,
    limit: usize,
    truncated: bool,
}

impl OutputTail {
    fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            limit: limit.max(1),
            truncated: false,
        }
    }

    fn push(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.text.push_str(chunk);
        if self.text.len() > self.limit {
            let mut cut = self.text.len() - self.limit;
            while cut < self.text.len() && !self.text.is_char_boundary(cut) {
                cut += 1;
            }
            self.text.drain(..cut);
            self.truncated = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tempfile::TempDir;

    fn context() -> GitContext {
        GitContext::new().with_timeout(Duration::from_secs(30))
    }

    async fn init_repo(directory: &Path) {
        run_git(directory, &["init", "-q"], None, &context())
            .await
            .expect("git init");
        run_git(
            directory,
            &["config", "user.email", "test@example.com"],
            None,
            &context(),
        )
        .await
        .expect("git config user.email");
        run_git(
            directory,
            &["config", "user.name", "Plangent Test"],
            None,
            &context(),
        )
        .await
        .expect("git config user.name");
    }

    #[test]
    fn classifies_typed_failures() {
        assert!(matches!(
            classify_failure(
                "fetch",
                "fatal: Authentication failed for 'https://host/repo'",
                Some(128)
            ),
            GitError::Authentication { .. }
        ));
        assert!(matches!(
            classify_failure(
                "pull",
                "fatal: Not possible to fast-forward, aborting.",
                Some(128)
            ),
            GitError::Diverged { .. }
        ));
        assert!(matches!(
            classify_failure(
                "commit",
                "husky - pre-commit hook exited with code 1",
                Some(1)
            ),
            GitError::HookRejected { .. }
        ));
        assert!(matches!(
            classify_failure(
                "merge",
                "CONFLICT (content): Merge conflict in file.txt",
                Some(1)
            ),
            GitError::Conflict { .. }
        ));
        assert!(matches!(
            classify_failure("status", "fatal: not a git repository", Some(128)),
            GitError::Failed {
                code: Some(128),
                ..
            }
        ));
        // Authentication is only meaningful for commands that talk to a remote.
        assert!(matches!(
            classify_failure("status", "permission denied", Some(1)),
            GitError::Failed { .. }
        ));
    }

    #[test]
    fn redacts_credentials_in_place() {
        assert_eq!(
            redact_git_output("fatal: https://user:secret@example.com/repo.git failed"),
            "fatal: https://***@example.com/repo.git failed"
        );
        assert_eq!(
            redact_git_output("HTTP://user@host/path"),
            "HTTP://***@host/path"
        );
        assert_eq!(
            redact_git_output("https://example.com/user@path"),
            "https://example.com/user@path"
        );
    }

    #[test]
    fn streams_credentials_split_between_chunks() {
        let mut redactor = StreamingRedactor::new();
        assert_eq!(redactor.push("clone https://user:pa"), "clone ");
        assert_eq!(
            redactor.push("ss@example.com/repo.git done"),
            "https://***@example.com/repo.git done"
        );
        assert_eq!(redactor.finish(), "");
    }

    #[test]
    fn streams_scheme_split_between_chunks() {
        let mut redactor = StreamingRedactor::new();
        assert_eq!(redactor.push("see ht"), "see ");
        assert_eq!(
            redactor.push("tps://user:pass@host/x"),
            "https://***@host/x"
        );
    }

    #[test]
    fn streaming_redactor_keeps_multibyte_tokens_intact() {
        let mut redactor = StreamingRedactor::new();
        let mut output = redactor.push("путь файл\nhttps://user:secret@host/путь");
        output.push_str(&redactor.finish());
        assert!(!output.contains("secret"), "{output:?}");
        assert!(output.contains("https://***@host/путь"), "{output:?}");
        assert!(output.contains("путь файл"), "{output:?}");
    }

    #[test]
    fn streams_regular_urls_after_terminator() {
        let mut redactor = StreamingRedactor::new();
        assert_eq!(redactor.push("https://exa"), "");
        // The trailing `h` is held: it may still start a scheme that a later
        // chunk turns into a credentials URL.
        assert_eq!(redactor.push("mple.com/path"), "https://example.com/pat");
        assert_eq!(redactor.finish(), "h");
    }

    #[test]
    fn keeps_incomplete_utf8_until_next_chunk() {
        let mut stream = Utf8Stream::new();
        let text = "привет";
        let bytes = text.as_bytes();
        assert_eq!(stream.push(&bytes[..1]), "");
        assert_eq!(stream.push(&bytes[1..3]), "п");
        assert_eq!(stream.push(&bytes[3..]), "ривет");
        assert_eq!(stream.finish(), "");
    }

    #[test]
    fn output_tail_keeps_last_bytes_at_char_boundary() {
        let mut tail = OutputTail::new(8);
        tail.push("0123456789");
        assert!(tail.truncated);
        assert!(tail.text.len() <= 8);
        assert!(tail.text.ends_with("89") || tail.text.ends_with("789"));
        tail.push("абвгд");
        assert!(tail.text.len() <= 8);
    }

    #[tokio::test]
    async fn forwards_stdin_to_the_command() {
        let directory = TempDir::new().expect("temp directory");
        let output = run_git(
            directory.path(),
            &["hash-object", "--stdin"],
            Some(b"hello\n"),
            &context(),
        )
        .await
        .expect("git hash-object");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    #[tokio::test]
    async fn rejects_cancelled_operation_before_spawn() {
        let directory = TempDir::new().expect("temp directory");
        let context = GitContext::new();
        context.cancel();
        let error = run_git(
            directory.path(),
            &["hash-object", "--stdin"],
            Some(b"hello"),
            &context,
        )
        .await
        .expect_err("cancelled operation");
        assert!(matches!(error, GitError::Cancelled { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn reports_failure_then_succeeds() {
        let directory = TempDir::new().expect("temp directory");
        let error = run_git(
            directory.path(),
            &["rev-parse", "--verify", "definitely-not-a-ref"],
            None,
            &context(),
        )
        .await
        .expect_err("missing ref");
        assert!(matches!(error, GitError::Failed { .. }), "{error:?}");
        let output = run_git(
            directory.path(),
            &["hash-object", "--stdin"],
            Some(b"hello\n"),
            &context(),
        )
        .await
        .expect("follow-up command");
        assert!(output.success());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn repeated_commands_finish() {
        let directory = TempDir::new().expect("temp directory");
        init_repo(directory.path()).await;
        for _ in 0..300 {
            run_git(
                directory.path(),
                &["rev-parse", "--show-toplevel"],
                None,
                &context(),
            )
            .await
            .expect("rev-parse");
        }
    }

    #[tokio::test]
    async fn limits_stored_output_but_delivers_progress() {
        let directory = TempDir::new().expect("temp directory");
        // A controlled config produces enough output without `git help -a`
        // discovering every installed Git command on a busy Windows runner.
        let config = directory.path().join("output.config");
        std::fs::write(
            &config,
            format!("[test]\nvalue = {}\n", "output".repeat(1024)),
        )
        .expect("output config");
        let received = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&received);
        let context = GitContext::new()
            .with_timeout(Duration::from_secs(30))
            .with_output_limit(256)
            .with_progress(move |chunk| {
                seen.fetch_add(chunk.len(), Ordering::SeqCst);
            });
        let output = run_git(
            directory.path(),
            &[
                OsString::from("config"),
                OsString::from("--file"),
                config.into_os_string(),
                OsString::from("--list"),
            ],
            None,
            &context,
        )
        .await
        .expect("git config output");
        assert!(output.output.len() <= 256);
        assert!(output.output_truncated);
        assert!(received.load(Ordering::SeqCst) > 256);
    }

    #[cfg(windows)]
    fn credential_writer() -> ProcessSpec {
        ProcessSpec {
            program: OsString::from("cmd.exe"),
            args: vec![
                OsString::from("/d"),
                OsString::from("/s"),
                OsString::from("/c"),
                OsString::from("echo https://user:secret@example.com/repo.git& exit /b 1"),
            ],
            cwd: std::env::current_dir().expect("current directory"),
            stdin: None,
            env: Vec::new(),
            env_remove: Vec::new(),
            hide_window: true,
        }
    }

    #[cfg(unix)]
    fn credential_writer() -> ProcessSpec {
        ProcessSpec {
            program: OsString::from("sh"),
            args: vec![
                OsString::from("-c"),
                OsString::from("echo 'https://user:secret@example.com/repo.git'; exit 1"),
            ],
            cwd: std::env::current_dir().expect("current directory"),
            stdin: None,
            env: Vec::new(),
            env_remove: Vec::new(),
            hide_window: false,
        }
    }

    #[cfg(windows)]
    fn dangling_holder_writer() -> ProcessSpec {
        ProcessSpec {
            program: OsString::from("cmd.exe"),
            args: vec![
                OsString::from("/d"),
                OsString::from("/s"),
                OsString::from("/c"),
                OsString::from("start /b ping -n 5 127.0.0.1 >nul & echo done"),
            ],
            cwd: std::env::current_dir().expect("current directory"),
            stdin: None,
            env: Vec::new(),
            env_remove: Vec::new(),
            hide_window: true,
        }
    }

    #[cfg(unix)]
    fn dangling_holder_writer() -> ProcessSpec {
        ProcessSpec {
            program: OsString::from("sh"),
            args: vec![OsString::from("-c"), OsString::from("sleep 5 & echo done")],
            cwd: std::env::current_dir().expect("current directory"),
            stdin: None,
            env: Vec::new(),
            env_remove: Vec::new(),
            hide_window: false,
        }
    }

    /// A background process can inherit the output pipe and keep it open after
    /// the direct child exited. The command's own output must still be returned.
    #[tokio::test]
    async fn returns_output_when_a_child_keeps_the_pipe_open() {
        let context = GitContext::new().with_timeout(Duration::from_secs(30));
        let output = run_process(dangling_holder_writer(), &context)
            .await
            .expect("process output");
        assert!(output.success(), "{output:?}");
        assert!(output.output.contains("done"), "{:?}", output.output);
    }

    #[tokio::test]
    async fn removes_credentials_from_progress_and_failure() {
        let progress = Arc::new(std::sync::Mutex::new(String::new()));
        let collected = Arc::clone(&progress);
        let context = GitContext::new()
            .with_timeout(Duration::from_secs(30))
            .with_progress(move |chunk| {
                collected.lock().expect("progress lock").push_str(chunk);
            });
        let output = run_process(credential_writer(), &context)
            .await
            .expect("process output");
        assert_eq!(output.code, Some(1));
        assert!(!output.output.contains("secret"), "{:?}", output.output);
        assert_eq!(output.output.trim(), "https://***@example.com/repo.git");
        let progress = progress.lock().expect("progress lock").clone();
        assert!(!progress.contains("secret"), "{progress:?}");
        assert!(progress.contains("https://***@example.com/repo.git"));
    }

    #[tokio::test]
    async fn timeout_terminates_child_processes_and_releases_the_call() {
        let directory = TempDir::new().expect("temp directory");
        init_repo(directory.path()).await;

        let hook_path = directory
            .path()
            .join(".git")
            .join("hooks")
            .join("pre-commit");
        std::fs::create_dir_all(hook_path.parent().expect("hooks directory"))
            .expect("hooks directory");
        std::fs::write(&hook_path, "#!/bin/sh\nsleep 30\n").expect("pre-commit hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&hook_path)
                .expect("hook metadata")
                .permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&hook_path, permissions).expect("hook permissions");
        }

        let timeout_context = GitContext::new().with_timeout(Duration::from_millis(900));
        let started = std::time::Instant::now();
        let error = run_git(
            directory.path(),
            &["commit", "--allow-empty", "-m", "timeout"],
            None,
            &timeout_context,
        )
        .await
        .expect_err("hanging hook");
        assert!(matches!(error, GitError::Timeout { .. }), "{error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timeout was not enforced: {:?}",
            started.elapsed()
        );

        let _ = std::fs::remove_file(directory.path().join(".git").join("index.lock"));
        let output = run_git(
            directory.path(),
            &["status", "--porcelain"],
            None,
            &context(),
        )
        .await
        .expect("executor works after a timeout");
        assert!(output.success());
    }
}
