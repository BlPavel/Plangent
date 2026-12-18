//! Shell command parsing ported from `core/agents/sessions/permissions.ts`.
//!
//! The parser recognizes plain read-only commands, plain Git commands, plain
//! shell file writes, read-only Git invocations and extracts path tokens from
//! plain read commands and arbitrary shell commands.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::models::ToolCallContext;

/// Decision of the shell Git inspector for a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellGitDecision {
    /// Only safe read-only Git invocations were found.
    Allow,
    /// A mutating, unknown or unsafe Git invocation was found.
    Deny,
    /// No Git invocation was found.
    None,
}

const SHELL_COMMAND_KEYS: [&str; 4] = ["command", "CommandLine", "commandLine", "cmd"];
const BENIGN_SHELL_META_KEYS: [&str; 29] = [
    "command",
    "CommandLine",
    "commandLine",
    "cmd",
    "cwd",
    "Cwd",
    "workdir",
    "working_dir",
    "workingDir",
    "WorkingDir",
    "working_directory",
    "workingDirectory",
    "WorkingDirectory",
    "directory",
    "Directory",
    "WaitMsBeforeAsync",
    "NotificationTimeoutSeconds",
    "IsDaemon",
    "toolSummary",
    "description",
    "timeout",
    "timeout_ms",
    "timeoutMs",
    "yield_time_ms",
    "max_output_tokens",
    "run_in_background",
    "is_background",
    "isBackground",
    "parsed_cmd",
];

static GIT_EXECUTABLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[/\\])git(?:\.exe)?$").unwrap());
static GIT_OPTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:--(?:git-dir|work-tree|namespace)=|--literal-pathspecs$|--no-pager$|--no-optional-locks$)")
        .unwrap()
});
static GIT_OUTPUT_FLAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:--output(?:=|$)|--ext-diff$|--textconv$|--filters$)").unwrap()
});
static GREP_PAGER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-O|^--open-files-in-pager(?:=|$)").unwrap());
static SHELL_WRAPPER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)^(?:"[^"]*[\\/])?(?:(?:powershell|pwsh)(?:\.exe)?"?(?:\s+-\w+(?:\s+(?:Bypass|Unrestricted|RemoteSigned|Default|None|Text|Hidden|Minimized|Maximized|Normal))?)*\s+-c(?:ommand)?|(?:bash|sh|zsh)(?:\.exe)?"?\s+-(?:l?c|cl)|cmd(?:\.exe)?"?\s+/c)\s+([\s\S]+)$"#,
    )
    .unwrap()
});
static QUOTED_WHOLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^(?:"[^"]*"|'[^']*')$"#).unwrap());
static READ_UTILITY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:cat|type|head|tail|ls|dir|tree|pwd|wc|rg|grep|findstr|get-content|gc|get-childitem|gci|select-string|sls|get-item|test-path|get-location)$")
        .unwrap()
});
static READ_PIPE_FILTER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:select-object|select|sort-object|sort|measure-object|measure|format-table|ft|format-list|fl|format-wide|fw|out-string|group-object|group|convertto-json|head|tail|uniq|wc|findstr|grep|rg|select-string|sls)$")
        .unwrap()
});
static FIRST_REJECT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(?i:--pre(?:-glob)?(?:=|$)|--follow$|-wait$)|-f$)").unwrap());
static PIPE_REJECT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?i:--pre(?:-glob)?(?:=|$)|--follow$|-wait$|--output(?:=|$))|-f$|-o$)")
        .unwrap()
});
static PLAIN_GIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^git(?:\.exe)?$").unwrap());
static SET_CONTENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:Set|Add)-Content +\-LiteralPath +'([^']+)' +\-Value +'[^']*'(?: +\-Encoding +utf8)?$")
        .unwrap()
});
static NEW_ITEM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^New-Item +\-Path +'([^']+)' +\-ItemType +File(?: +\-Value +'[^']*')?$")
        .unwrap()
});

/// Extracts the shell command payload from adapter-specific raw input shapes
/// (for example Claude `command` or Antigravity `CommandLine`).
pub fn shell_command_input(raw_input: &Value) -> Option<String> {
    let record = raw_input.as_object()?;
    for key in SHELL_COMMAND_KEYS {
        let Some(value) = record.get(key) else {
            continue;
        };
        match value {
            Value::String(text) => return Some(text.clone()),
            Value::Array(parts) if parts.iter().all(Value::is_string) => {
                let joined = parts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                return Some(joined);
            }
            _ => return None,
        }
    }
    None
}

/// Whether raw input has only shell metadata keys and no executable extras.
pub fn has_only_safe_shell_keys(raw_input: &Value) -> bool {
    let Some(record) = raw_input.as_object() else {
        return false;
    };
    record
        .keys()
        .all(|key| BENIGN_SHELL_META_KEYS.contains(&key.as_str()))
}

fn collect_strings(value: &Value, output: &mut Vec<String>) {
    match value {
        Value::String(text) => output.push(text.clone()),
        Value::Array(items) => {
            for item in items {
                collect_strings(item, output);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_strings(item, output);
            }
        }
        _ => {}
    }
}

fn is_git_executable(token: &str) -> bool {
    GIT_EXECUTABLE_RE.is_match(token)
}

struct GitSegmentToken {
    text: String,
    quoted: bool,
}

/// Splits a shell string into command segments on unquoted shell separators
/// (`;`, `|`, `&`, `\n`, `(`, `)`), preserving quoted arguments as single
/// tokens so paths with spaces and pipe filters stay separated cleanly.
fn split_git_segments(text: &str) -> Vec<Vec<GitSegmentToken>> {
    let mut segments: Vec<Vec<GitSegmentToken>> = Vec::new();
    let mut current_segment: Vec<GitSegmentToken> = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut was_quoted = false;
    let mut quote: Option<char> = None;

    let flush_token = |segment: &mut Vec<GitSegmentToken>,
                       current: &mut String,
                       has_token: &mut bool,
                       was_quoted: &mut bool| {
        if *has_token {
            segment.push(GitSegmentToken {
                text: std::mem::take(current),
                quoted: *was_quoted,
            });
            *has_token = false;
            *was_quoted = false;
        }
    };

    for ch in text.chars() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else if ch == '\n' {
                quote = None;
                flush_token(
                    &mut current_segment,
                    &mut current,
                    &mut has_token,
                    &mut was_quoted,
                );
                if !current_segment.is_empty() {
                    segments.push(std::mem::take(&mut current_segment));
                }
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                has_token = true;
                was_quoted = true;
            }
            ' ' | '\t' | '\r' => {
                flush_token(
                    &mut current_segment,
                    &mut current,
                    &mut has_token,
                    &mut was_quoted,
                );
            }
            ';' | '|' | '&' | '(' | ')' | '\n' => {
                flush_token(
                    &mut current_segment,
                    &mut current,
                    &mut has_token,
                    &mut was_quoted,
                );
                if !current_segment.is_empty() {
                    segments.push(std::mem::take(&mut current_segment));
                }
            }
            _ => {
                current.push(ch);
                has_token = true;
            }
        }
    }
    flush_token(
        &mut current_segment,
        &mut current,
        &mut has_token,
        &mut was_quoted,
    );
    if !current_segment.is_empty() {
        segments.push(current_segment);
    }
    segments
}

fn is_safe_git_tag_args(args: &[&str]) -> bool {
    let mut list_mode = false;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if arg == "--" {
            return list_mode;
        }
        if matches!(arg, "-l" | "--list") {
            list_mode = true;
            index += 1;
            continue;
        }
        if matches!(
            arg,
            "-n" | "--no-color"
                | "--color"
                | "--merged"
                | "--no-merged"
                | "--contains"
                | "--no-contains"
                | "--points-at"
                | "--column"
                | "--no-column"
                | "-i"
                | "--ignore-case"
                | "--omit-empty"
        ) {
            index += 1;
            continue;
        }
        if arg
            .strip_prefix("-n")
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit()))
        {
            index += 1;
            continue;
        }
        if arg.starts_with("--sort=")
            || arg.starts_with("--format=")
            || arg.starts_with("--color=")
            || arg.starts_with("--column=")
            || arg.starts_with("--merged=")
            || arg.starts_with("--no-merged=")
            || arg.starts_with("--contains=")
            || arg.starts_with("--no-contains=")
            || arg.starts_with("--points-at=")
        {
            index += 1;
            continue;
        }
        if matches!(
            arg,
            "--sort"
                | "--format"
                | "--merged"
                | "--no-merged"
                | "--contains"
                | "--no-contains"
                | "--points-at"
        ) {
            if index + 1 >= args.len() {
                return false;
            }
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            return false;
        }
        if !list_mode {
            return false;
        }
        index += 1;
    }
    true
}

fn is_safe_git_branch_args(args: &[&str]) -> bool {
    let mut list_mode = false;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if arg == "--" {
            return list_mode;
        }
        if arg == "--list" {
            list_mode = true;
            index += 1;
            continue;
        }
        if matches!(
            arg,
            "-a" | "-r"
                | "-v"
                | "-vv"
                | "--all"
                | "--remotes"
                | "--verbose"
                | "--show-current"
                | "--no-color"
                | "--color"
                | "--merged"
                | "--no-merged"
                | "--contains"
                | "--no-contains"
                | "--points-at"
                | "-i"
                | "--ignore-case"
                | "--abbrev"
                | "--no-abbrev"
                | "--column"
                | "--no-column"
        ) {
            index += 1;
            continue;
        }
        if arg.starts_with("--sort=")
            || arg.starts_with("--format=")
            || arg.starts_with("--color=")
            || arg.starts_with("--abbrev=")
            || arg.starts_with("--column=")
            || arg.starts_with("--merged=")
            || arg.starts_with("--no-merged=")
            || arg.starts_with("--contains=")
            || arg.starts_with("--no-contains=")
            || arg.starts_with("--points-at=")
        {
            index += 1;
            continue;
        }
        if matches!(
            arg,
            "--sort"
                | "--format"
                | "--merged"
                | "--no-merged"
                | "--contains"
                | "--no-contains"
                | "--points-at"
        ) {
            if index + 1 >= args.len() {
                return false;
            }
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            return false;
        }
        if !list_mode {
            return false;
        }
        index += 1;
    }
    true
}

fn is_safe_git_remote_args(args: &[&str]) -> bool {
    if args.iter().all(|arg| matches!(*arg, "-v" | "--verbose")) {
        return true;
    }
    match args {
        ["show", name] if is_remote_name(name) => true,
        ["show", "-n", name] if is_remote_name(name) => true,
        ["get-url", name] if is_remote_name(name) => true,
        ["get-url", flag, name] if matches!(*flag, "--all" | "--push") && is_remote_name(name) => {
            true
        }
        _ => false,
    }
}

fn is_safe_git_stash_args(args: &[&str]) -> bool {
    let Some(first) = args.first().copied() else {
        return false;
    };
    matches!(first, "list" | "show")
}

fn is_safe_git_worktree_args(args: &[&str]) -> bool {
    let Some(first) = args.first().copied() else {
        return false;
    };
    first == "list"
        && args[1..]
            .iter()
            .all(|arg| matches!(*arg, "--porcelain" | "-v" | "--verbose" | "-z"))
}

fn is_safe_git_reflog_args(args: &[&str]) -> bool {
    match args.first().copied() {
        None => true,
        Some("show") => true,
        Some(other) if other.starts_with('-') => true,
        _ => false,
    }
}

fn is_safe_git_config_args(args: &[&str]) -> bool {
    let mut saw_read_action = false;
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if matches!(
            arg,
            "--local"
                | "--global"
                | "--system"
                | "--worktree"
                | "--show-origin"
                | "--show-scope"
                | "--name-only"
                | "--null"
                | "-z"
                | "--includes"
                | "--no-includes"
        ) {
            index += 1;
            continue;
        }
        if matches!(arg, "-l" | "--list") {
            saw_read_action = true;
            index += 1;
            continue;
        }
        if matches!(arg, "--get" | "--get-all" | "--get-regexp") {
            if index + 1 >= args.len() || args[index + 1].starts_with('-') {
                return false;
            }
            saw_read_action = true;
            index += 2;
            continue;
        }
        return false;
    }
    saw_read_action
}

fn inspect_git_in_text(text: &str, found: &mut bool, depth: u8) -> bool {
    if depth > 4 {
        return false;
    }
    // A verified plain read utility (e.g. `rg -n 'Команда Git отклонена' src`)
    // cannot invoke git; do not inspect its search patterns as git commands.
    if is_plain_read_command(text) {
        return true;
    }
    let read_only_commands = [
        "status",
        "diff",
        "log",
        "show",
        "blame",
        "grep",
        "rev-parse",
        "rev-list",
        "ls-files",
        "ls-tree",
        "cat-file",
        "merge-base",
        "describe",
        "shortlog",
        "name-rev",
        "for-each-ref",
        "show-ref",
    ];
    for segment in split_git_segments(text) {
        for index in 0..segment.len() {
            if is_git_executable(&segment[index].text) {
                *found = true;
                let mut next = index + 1;
                while segment
                    .get(next)
                    .is_some_and(|token| token.text.starts_with('-'))
                {
                    let option = &segment[next].text;
                    next += 1;
                    if ["-C", "--git-dir", "--work-tree", "--namespace"].contains(&option.as_str())
                    {
                        next += 1;
                    } else if !GIT_OPTION_RE.is_match(option) {
                        return false;
                    }
                }
                let command = segment
                    .get(next)
                    .map(|token| token.text.as_str())
                    .unwrap_or("");
                let rest = if next + 1 < segment.len() {
                    &segment[next + 1..]
                } else {
                    &[][..]
                };
                let args: Vec<&str> = rest.iter().map(|token| token.text.as_str()).collect();
                if !read_only_commands.contains(&command) {
                    let safe = match command {
                        "branch" => is_safe_git_branch_args(&args),
                        "tag" => is_safe_git_tag_args(&args),
                        "remote" => is_safe_git_remote_args(&args),
                        "stash" => is_safe_git_stash_args(&args),
                        "worktree" => is_safe_git_worktree_args(&args),
                        "reflog" => is_safe_git_reflog_args(&args),
                        "config" => is_safe_git_config_args(&args),
                        _ => false,
                    };
                    if !safe {
                        return false;
                    }
                }
                if args.iter().any(|token| GIT_OUTPUT_FLAG_RE.is_match(token)) {
                    return false;
                }
                if command == "grep" && args.iter().any(|token| GREP_PAGER_RE.is_match(token)) {
                    return false;
                }
                // Guard against nested command substitution inside git arguments,
                // while ignoring literal patterns like `git grep 'git commit'`.
                for token in rest {
                    if (token.text.contains("$(") || token.text.contains('`'))
                        && !inspect_git_in_text(&token.text, found, depth + 1)
                    {
                        return false;
                    }
                }
                break;
            }
            if segment[index].quoted
                && segment[index].text.chars().any(char::is_whitespace)
                && !inspect_git_in_text(&segment[index].text, found, depth + 1)
            {
                return false;
            }
        }
    }
    true
}

fn shell_git_decision_strings(strings: &[String]) -> ShellGitDecision {
    let mut found = false;
    for text in strings {
        if !inspect_git_in_text(text, &mut found, 0) {
            return ShellGitDecision::Deny;
        }
    }
    if found {
        ShellGitDecision::Allow
    } else {
        ShellGitDecision::None
    }
}

fn is_remote_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphanumeric() || first == '_' || first == '.') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
}

/// Shell input only: edited prose and diffs are not executable commands.
/// Unknown Git subcommands, including aliases, are refused conservatively.
/// When an explicit shell command field is present (`command`, `CommandLine`,
/// etc.), display metadata (`title`, `toolSummary`, `description`) is excluded
/// so prose like "Recent git history" is not parsed as a shell Git invocation.
pub fn shell_git_decision(tool: &ToolCallContext) -> ShellGitDecision {
    let kind = tool.kind.as_deref().unwrap_or("other");
    if kind != "execute" && kind != "other" {
        return ShellGitDecision::None;
    }
    let mut strings = Vec::new();
    if let Some(command) =
        shell_command_input(&tool.raw_input).filter(|command| !command.trim().is_empty())
    {
        strings.push(command);
        if let Some(record) = tool.raw_input.as_object() {
            for (key, value) in record {
                if !BENIGN_SHELL_META_KEYS.contains(&key.as_str()) {
                    collect_strings(value, &mut strings);
                }
            }
        }
    } else {
        if let Some(title) = &tool.title {
            strings.push(title.clone());
        }
        collect_strings(&tool.raw_input, &mut strings);
    }
    shell_git_decision_strings(&strings)
}

/// Runs the shell Git inspection over one literal command string.
pub fn shell_git_decision_for_command(command: &str) -> ShellGitDecision {
    shell_git_decision_strings(&[command.to_string()])
}

fn is_plain_read_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || ch == '_'
        || matches!(
            ch,
            '.' | ',' | ':' | '@' | '=' | '+' | '*' | '?' | '[' | ']' | '\\' | '/' | '-'
        )
}

fn is_powershell_literal_switch(current: &str) -> bool {
    let Some(rest) = current.strip_prefix('-') else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(':') else {
        return false;
    };
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Whether `chars[index]` (`%`) begins a Windows `cmd.exe` environment or batch
/// variable expansion (`%VAR%` or `%~...`), as opposed to a Git format
/// specifier such as `%h` or `%ad`.
fn is_cmd_percent_expansion(chars: &[char], index: usize) -> bool {
    let Some(&next) = chars.get(index + 1) else {
        return false;
    };
    if next == '~' {
        return true;
    }
    let mut cursor = index + 1;
    while cursor < chars.len() && (chars[cursor].is_ascii_alphanumeric() || chars[cursor] == '_') {
        cursor += 1;
    }
    cursor > index + 1 && chars.get(cursor) == Some(&'%')
}

fn unwrap_shell_wrapper(command: &str) -> String {
    let text = command.trim();
    if let Some(captures) = SHELL_WRAPPER_RE.captures(text) {
        if let Some(wrapped) = captures.get(1).map(|m| m.as_str().trim()) {
            return if QUOTED_WHOLE_RE.is_match(wrapped) {
                wrapped[1..wrapped.len() - 1].to_string()
            } else {
                wrapped.to_string()
            };
        }
    }
    text.to_string()
}

/// Splits a command string into raw unquoted pipeline stages on `|`.
/// Rejects control characters, backticks, unclosed quotes and empty stages.
fn split_plain_pipeline_raw(text: &str) -> Option<Vec<String>> {
    let mut stages = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in text.chars() {
        if ch.is_ascii_control() || ch == '`' {
            return None;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            current.push(ch);
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            '|' => {
                let stage = current.trim().to_string();
                if stage.is_empty() {
                    return None;
                }
                stages.push(stage);
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if quote.is_some() {
        return None;
    }
    let last = current.trim().to_string();
    if last.is_empty() {
        return None;
    }
    stages.push(last);
    Some(stages)
}

/// Parses a PowerShell literal array `@('a', 'b')` starting at `@` (index points
/// to `@`, next char is `(`). Returns `(comma_joined_value, next_index)`.
fn parse_powershell_literal_array(chars: &[char], start: usize) -> Option<(String, usize)> {
    if chars.get(start) != Some(&'@') || chars.get(start + 1) != Some(&'(') {
        return None;
    }
    let mut index = start + 2;
    let mut items: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut has_item = false;
    let mut quote: Option<char> = None;
    while index < chars.len() {
        let ch = chars[index];
        if let Some(active) = quote {
            if ch == active {
                quote = None;
                index += 1;
                continue;
            }
            if ch == ','
                || (active == '"'
                    && (ch == '$' || (ch == '%' && is_cmd_percent_expansion(chars, index))))
            {
                return None;
            }
            current.push(ch);
            index += 1;
            continue;
        }
        match ch {
            ')' => {
                if has_item {
                    items.push(std::mem::take(&mut current));
                }
                if items.is_empty() {
                    return None;
                }
                return Some((items.join(","), index + 1));
            }
            ',' => {
                if !has_item {
                    return None;
                }
                items.push(std::mem::take(&mut current));
                has_item = false;
                index += 1;
            }
            ' ' | '\t' => {
                index += 1;
            }
            '"' | '\'' => {
                quote = Some(ch);
                has_item = true;
                index += 1;
            }
            _ => {
                if !is_plain_read_char(ch) || ch == ',' {
                    return None;
                }
                current.push(ch);
                has_item = true;
                index += 1;
            }
        }
    }
    None
}

fn parse_plain_read_stage_tokens(stage_text: &str) -> Option<Vec<String>> {
    parse_plain_read_stage_tokens_inner(stage_text, false)
}

/// Tokenizes one plain read-only stage while rejecting unquoted shell
/// operators, redirection and variable/command expansion.
fn parse_plain_read_stage_tokens_inner(
    stage_text: &str,
    allow_standalone_ps_literals: bool,
) -> Option<Vec<String>> {
    let text = stage_text.trim();
    if text.is_empty() {
        return None;
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut has_token = false;
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    let push_token = |tokens: &mut Vec<String>, current: &mut String, has_token: &mut bool| {
        if !*has_token {
            return;
        }
        tokens.push(std::mem::take(current));
        *has_token = false;
    };
    while index < chars.len() {
        let ch = chars[index];
        let code = ch as u32;
        if code < 0x20 || ch == '\u{7f}' || ch == '`' {
            return None;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
                index += 1;
                continue;
            }
            if active == '"' {
                // Allow a trailing regex end-of-line anchor `"foo$"` while
                // rejecting any variable or subexpression expansion.
                let is_end_anchor = ch == '$' && chars.get(index + 1) == Some(&'"');
                if (ch == '$' && !is_end_anchor)
                    || (ch == '%' && is_cmd_percent_expansion(&chars, index))
                {
                    return None;
                }
            }
            current.push(ch);
            index += 1;
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                has_token = true;
                index += 1;
            }
            ' ' | '\t' => {
                push_token(&mut tokens, &mut current, &mut has_token);
                index += 1;
            }
            '@' if current.is_empty() && chars.get(index + 1) == Some(&'(') => {
                let (joined, next) = parse_powershell_literal_array(&chars, index)?;
                current.push_str(&joined);
                has_token = true;
                index = next;
            }
            '$' => {
                let remaining: String = chars[index..].iter().collect();
                let candidates: &[&str] = if allow_standalone_ps_literals {
                    &["$true", "$false", "$null"]
                } else {
                    &["$true", "$false"]
                };
                let literal = candidates.iter().copied().find(|literal| {
                    let Some(prefix) = remaining.get(..literal.len()) else {
                        return false;
                    };
                    if !prefix.eq_ignore_ascii_case(literal) {
                        return false;
                    }
                    remaining[literal.len()..]
                        .chars()
                        .next()
                        .is_none_or(|next| next.is_whitespace() || next == '|')
                });
                let literal = literal?;
                if !((allow_standalone_ps_literals && current.is_empty())
                    || is_powershell_literal_switch(&current))
                {
                    return None;
                }
                let matched: String = chars[index..index + literal.len()].iter().collect();
                current.push_str(&matched);
                has_token = true;
                index += literal.len();
            }
            '~' | '^' => {
                // Allow Git revision suffixes (`HEAD~1`, `HEAD^`) without allowing
                // leading tilde home expansion (`~/...`).
                if current.is_empty() {
                    return None;
                }
                current.push(ch);
                has_token = true;
                index += 1;
            }
            '%' => {
                if is_cmd_percent_expansion(&chars, index) {
                    return None;
                }
                current.push(ch);
                has_token = true;
                index += 1;
            }
            '{' if current.ends_with('@') => {
                // Allow Git reflog/upstream syntax like `stash@{0}` or `@{u}`
                // without permitting PowerShell script blocks.
                let mut end = index + 1;
                while end < chars.len()
                    && (chars[end].is_ascii_alphanumeric() || matches!(chars[end], '_' | '-' | '.'))
                {
                    end += 1;
                }
                if end == index + 1 || chars.get(end) != Some(&'}') {
                    return None;
                }
                for &part in &chars[index..=end] {
                    current.push(part);
                }
                has_token = true;
                index = end + 1;
            }
            _ => {
                if !is_plain_read_char(ch) {
                    return None;
                }
                current.push(ch);
                has_token = true;
                index += 1;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    push_token(&mut tokens, &mut current, &mut has_token);
    if tokens.is_empty() {
        return None;
    }
    Some(tokens)
}

fn is_safe_powershell_ident(ident: &str) -> bool {
    let mut chars = ident.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_safe_pipeline_property_expr(token: &str) -> bool {
    let token = token.strip_prefix('!').unwrap_or(token);
    if token.eq_ignore_ascii_case("$_") || token.eq_ignore_ascii_case("$psitem") {
        return true;
    }
    let Some(rest) = pipeline_property(token) else {
        return false;
    };
    let parts: Vec<&str> = rest.split('.').collect();
    !parts.is_empty() && parts.len() <= 2 && parts.iter().all(|part| is_safe_powershell_ident(part))
}

fn pipeline_property(token: &str) -> Option<&str> {
    let (variable, property) = token.split_once('.')?;
    (variable == "$_" || variable.eq_ignore_ascii_case("$psitem")).then_some(property)
}

fn is_safe_where_operator(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "-eq"
            | "-ne"
            | "-ieq"
            | "-ine"
            | "-ceq"
            | "-cne"
            | "-gt"
            | "-ge"
            | "-lt"
            | "-le"
            | "-igt"
            | "-ige"
            | "-ilt"
            | "-ile"
            | "-like"
            | "-notlike"
            | "-ilike"
            | "-inotlike"
            | "-clike"
            | "-cnotlike"
            | "-match"
            | "-notmatch"
            | "-imatch"
            | "-inotmatch"
            | "-cmatch"
            | "-cnotmatch"
            | "-contains"
            | "-notcontains"
            | "-in"
            | "-notin"
            | "-and"
            | "-or"
            | "-xor"
            | "-not"
            | "!"
    )
}

fn is_safe_number_literal(token: &str) -> bool {
    let body = token.strip_prefix('-').unwrap_or(token);
    !body.is_empty() && body.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
}

/// Validates a strictly pure PowerShell `Where-Object { ... }` predicate body
/// (only `$_`/`$PSItem` property reads, pure comparison/boolean operators and
/// quoted/numeric/boolean literals; never method calls, commands or variables).
fn is_safe_where_scriptblock(body: &str) -> bool {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return false;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut tokens: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut was_quoted = false;
    let mut quote: Option<char> = None;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let code = ch as u32;
        if code < 0x20 || ch == '\u{7f}' || ch == '`' {
            return false;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
                index += 1;
                continue;
            }
            if active == '"' {
                let is_end_anchor = ch == '$' && chars.get(index + 1) == Some(&'"');
                if (ch == '$' && !is_end_anchor)
                    || (ch == '%' && is_cmd_percent_expansion(&chars, index))
                {
                    return false;
                }
            }
            current.push(ch);
            index += 1;
            continue;
        }
        match ch {
            '"' | '\'' => {
                if has_token && !was_quoted {
                    return false;
                }
                quote = Some(ch);
                has_token = true;
                was_quoted = true;
                index += 1;
            }
            ' ' | '\t' => {
                if has_token {
                    tokens.push((std::mem::take(&mut current), was_quoted));
                    has_token = false;
                    was_quoted = false;
                }
                index += 1;
            }
            ';' | '|' | '&' | '(' | ')' | '{' | '}' | '=' | '<' | '>' => return false,
            _ => {
                if was_quoted {
                    return false;
                }
                current.push(ch);
                has_token = true;
                index += 1;
            }
        }
    }
    if quote.is_some() {
        return false;
    }
    if has_token {
        tokens.push((current, was_quoted));
    }
    if tokens.is_empty() {
        return false;
    }
    tokens.iter().all(|(token, quoted)| {
        *quoted
            || is_safe_pipeline_property_expr(token)
            || is_safe_where_operator(token)
            || is_safe_number_literal(token)
            || token.eq_ignore_ascii_case("$true")
            || token.eq_ignore_ascii_case("$false")
            || token.eq_ignore_ascii_case("$null")
    })
}

/// Validates a strictly pure `Where-Object` / `where` / `?` pipeline stage
/// (either a simple property comparison statement or a validated `{ ... }`
/// predicate script block).
fn is_safe_where_stage(stage_text: &str) -> bool {
    let trimmed = stage_text.trim();
    let Some((cmd, rest)) = trimmed.split_once(char::is_whitespace) else {
        return false;
    };
    if !matches!(
        cmd.to_ascii_lowercase().as_str(),
        "where-object" | "where" | "?"
    ) {
        return false;
    }
    let rest = rest.trim();
    let rest = rest
        .split_once(char::is_whitespace)
        .filter(|(option, _)| option.eq_ignore_ascii_case("-filterscript"))
        .map_or(rest, |(_, body)| body.trim());
    if let Some(inner) = rest.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        return is_safe_where_scriptblock(inner);
    }
    // PowerShell 3+ comparison statement: `Where-Object Name -like '*.ts'`
    let Some(tokens) = parse_plain_read_stage_tokens_inner(rest, true) else {
        return false;
    };
    is_safe_where_comparison_tokens(&tokens)
}

fn is_safe_where_comparison_tokens(tokens: &[String]) -> bool {
    let mut index = 0;
    if tokens
        .get(index)
        .is_some_and(|t| t.eq_ignore_ascii_case("-property"))
    {
        index += 1;
    }
    let Some(prop) = tokens.get(index) else {
        return false;
    };
    if !is_safe_powershell_ident(prop) {
        return false;
    }
    index += 1;
    match tokens.len() - index {
        0 => true,
        2 => is_safe_where_operator(&tokens[index]),
        _ => false,
    }
}

/// Validates a strictly read-only property projection in `ForEach-Object` / `%`,
/// such as `ForEach-Object { $_.FullName }` (never arbitrary commands/methods).
fn is_safe_foreach_property_stage(stage_text: &str) -> bool {
    let trimmed = stage_text.trim();
    let Some((cmd, rest)) = trimmed.split_once(char::is_whitespace) else {
        return false;
    };
    if !matches!(
        cmd.to_ascii_lowercase().as_str(),
        "foreach-object" | "foreach" | "%"
    ) {
        return false;
    }
    let rest = rest.trim();
    let Some(inner) = rest.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return false;
    };
    let Some(prop) = pipeline_property(inner.trim()) else {
        return false;
    };
    matches!(
        prop.to_ascii_lowercase().as_str(),
        "fullname"
            | "name"
            | "basename"
            | "extension"
            | "directoryname"
            | "length"
            | "lastwritetime"
            | "creationtime"
            | "mode"
            | "attributes"
            | "psiscontainer"
            | "path"
            | "filename"
            | "linenumber"
            | "line"
            | "pattern"
    )
}

fn pipe_filters_are_plain_raw(stages: &[String]) -> bool {
    stages.iter().all(|stage| {
        if is_safe_where_stage(stage) || is_safe_foreach_property_stage(stage) {
            return true;
        }
        parse_plain_read_stage_tokens(stage).is_some_and(|tokens| {
            !tokens.is_empty()
                && READ_PIPE_FILTER_RE.is_match(&tokens[0])
                && tokens[1..]
                    .iter()
                    .all(|token| !PIPE_REJECT_RE.is_match(token))
        })
    })
}

fn prepared_plain_read_first_stage(command: &str) -> Option<Vec<String>> {
    let text = unwrap_shell_wrapper(command);
    let raw_stages = split_plain_pipeline_raw(&text)?;
    if raw_stages.len() > 4 {
        return None;
    }
    let first = parse_plain_read_stage_tokens(&raw_stages[0])?;
    if !READ_UTILITY_RE.is_match(&first[0]) {
        return None;
    }
    if first[1..]
        .iter()
        .any(|token| FIRST_REJECT_RE.is_match(token))
    {
        return None;
    }
    if !pipe_filters_are_plain_raw(&raw_stages[1..]) {
        return None;
    }
    Some(first)
}

/// One plain file-reading, listing or searching command (optionally wrapped in
/// `powershell -Command`, `bash -lc` or `cmd /c`, and optionally piped into
/// pure read-only filters).
pub fn is_plain_read_command(command: &str) -> bool {
    prepared_plain_read_first_stage(command).is_some()
}

/// One literal Git command (optionally wrapped in a plain shell wrapper and
/// optionally piped into pure read-only filters such as `Select-Object` or
/// `head`), with quoted arguments allowed and no shell operators.
pub fn is_plain_git_command(command: &str) -> bool {
    let text = unwrap_shell_wrapper(command);
    split_plain_pipeline_raw(&text).is_some_and(|raw_stages| {
        raw_stages.len() <= 4
            && parse_plain_read_stage_tokens(&raw_stages[0])
                .is_some_and(|first| !first.is_empty() && PLAIN_GIT_RE.is_match(&first[0]))
            && pipe_filters_are_plain_raw(&raw_stages[1..])
    })
}

/// Accepts only one text-file cmdlet with literal arguments. An absolute path
/// avoids relying on the adapter's working directory.
pub fn plain_file_write_path(command: &str) -> Option<String> {
    if command.chars().any(|ch| {
        let code = ch as u32;
        code < 0x20 || code == 0x7f || matches!(ch, '%' | '"' | '`' | '\u{2018}'..='\u{201f}')
    }) {
        return None;
    }
    let text = command.trim();
    if let Some(captures) = SET_CONTENT_RE.captures(text) {
        return captures.get(1).map(|capture| capture.as_str().to_string());
    }
    NEW_ITEM_RE
        .captures(text)
        .and_then(|captures| captures.get(1).map(|capture| capture.as_str().to_string()))
}

fn split_option(token: &str) -> (&str, Option<&str>) {
    if let Some((flag, value)) = token.split_once('=') {
        if flag.starts_with('-') {
            return (flag, Some(value));
        }
    }
    if token.starts_with('-') {
        if let Some((flag, value)) = token.split_once(':') {
            let flag_chars = flag.strip_prefix('-').unwrap_or("");
            if !flag_chars.is_empty()
                && flag_chars
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            {
                return (flag, Some(value));
            }
        }
    }
    (token, None)
}

fn is_path_option(flag_lower: &str) -> bool {
    let name = flag_lower.trim_start_matches('-');
    matches!(name, "path" | "literalpath" | "lp" | "file" | "filepath") || name.ends_with("path")
}

fn is_pattern_option(flag_lower: &str) -> bool {
    let name = flag_lower.trim_start_matches('-');
    matches!(name, "pattern" | "e" | "regexp" | "expression")
}

fn option_takes_value(utility: &str, flag: &str) -> bool {
    let flag_lower = flag.to_ascii_lowercase();
    let name = flag_lower.trim_start_matches('-');
    match utility {
        "head" | "tail" => matches!(name, "n" | "c" | "lines" | "bytes"),
        "rg" | "grep" => {
            matches!(
                name,
                "m" | "a"
                    | "b"
                    | "context"
                    | "max-count"
                    | "g"
                    | "glob"
                    | "iglob"
                    | "type"
                    | "t"
                    | "type-not"
                    | "encoding"
                    | "engine"
                    | "color"
                    | "colour"
                    | "include"
                    | "exclude"
                    | "exclude-dir"
                    | "exclude-from"
                    | "ignore-file"
                    | "max-columns"
                    | "max-depth"
                    | "max-filesize"
                    | "threads"
                    | "sort"
                    | "sortr"
                    | "replace"
                    | "label"
                    | "pre"
                    | "pre-glob"
            ) || matches!(flag, "-A" | "-B" | "-C" | "-T" | "-j" | "-r")
                || (utility == "rg" && flag == "-E")
        }
        _ => matches!(
            name,
            "depth"
                | "max-depth"
                | "maxdepth"
                | "filter"
                | "exclude"
                | "include"
                | "attributes"
                | "erroraction"
                | "ea"
                | "warningaction"
                | "wa"
                | "informationaction"
                | "ia"
                | "encoding"
                | "delimiter"
                | "totalcount"
                | "head"
                | "tail"
                | "first"
                | "last"
                | "readcount"
                | "line"
                | "lines"
                | "replace"
                | "count"
                | "width"
                | "property"
                | "expandproperty"
        ),
    }
}

fn push_path_values(value: &str, paths: &mut Vec<String>) {
    for part in value.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            paths.push(trimmed.to_string());
        }
    }
}

/// Extracts path arguments from a plain read-only command. Only the primary
/// reading stage is inspected; pure pipeline filters read from the pipe.
pub fn plain_read_paths(command: &str) -> Vec<String> {
    let Some(first) = prepared_plain_read_first_stage(command) else {
        return Vec::new();
    };
    let utility = first[0].to_ascii_lowercase();
    let pattern_first = matches!(
        utility.as_str(),
        "rg" | "grep" | "findstr" | "select-string" | "sls"
    ) && !(utility == "rg"
        && first[1..].iter().any(|token| token == "--files"));
    let mut paths = Vec::new();
    let mut index = 1;
    let mut saw_pattern_option = false;
    let mut positional_seen = 0;
    while index < first.len() {
        let token = &first[index];
        if token == "--" {
            index += 1;
            while index < first.len() {
                push_path_values(&first[index], &mut paths);
                index += 1;
            }
            break;
        }
        if utility == "findstr" && token.starts_with('/') && token.len() > 1 {
            index += 1;
            continue;
        }
        if token.starts_with('-') && token.len() > 1 {
            let (flag, inline_value) = split_option(token);
            let flag_lower = flag.to_ascii_lowercase();
            if is_path_option(&flag_lower) {
                if let Some(value) = inline_value {
                    push_path_values(value, &mut paths);
                } else if index + 1 < first.len() {
                    index += 1;
                    push_path_values(&first[index], &mut paths);
                }
            } else if is_pattern_option(&flag_lower) {
                saw_pattern_option = true;
                if inline_value.is_none() && index + 1 < first.len() {
                    index += 1;
                }
            } else if option_takes_value(&utility, flag)
                && inline_value.is_none()
                && index + 1 < first.len()
            {
                index += 1;
            }
            index += 1;
            continue;
        }
        if pattern_first && !saw_pattern_option && positional_seen == 0 {
            positional_seen += 1;
            index += 1;
            continue;
        }
        push_path_values(token, &mut paths);
        positional_seen += 1;
        index += 1;
    }
    paths
}

/// Whether a token looks like a filesystem path mention rather than a flag or
/// an ordinary word.
pub(crate) fn looks_like_path(token: &str) -> bool {
    let trimmed = token.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return false;
    }
    if matches!(trimmed, "." | "..") {
        return true;
    }
    if trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with(".\\")
        || trimmed.starts_with("..\\")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
    {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return true;
    }
    if trimmed.starts_with('.') {
        return true;
    }
    if trimmed.chars().all(|ch| ch.is_ascii_digit() || ch == '.') {
        return false;
    }
    let last_component = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    last_component
        .rsplit_once('.')
        .is_some_and(|(stem, extension)| !stem.is_empty() && !extension.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellTokenRole {
    Word,
    RedirectionTarget,
}

struct ShellToken {
    text: String,
    role: ShellTokenRole,
}

fn flush_token(
    tokens: &mut Vec<ShellToken>,
    current: &mut String,
    has_token: &mut bool,
    role: ShellTokenRole,
) {
    if *has_token {
        tokens.push(ShellToken {
            text: std::mem::take(current),
            role,
        });
        *has_token = false;
    }
}

/// Tokenizes an arbitrary shell command: quote contents are kept as a single
/// token, redirections and shell operators separate tokens. A token following
/// a redirection operator keeps its redirection-target role regardless of the
/// file name.
fn lex_shell_tokens(command: &str) -> Vec<ShellToken> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut current_role = ShellTokenRole::Word;
    let mut pending_redirection = false;
    let mut quote: Option<char> = None;
    let chars: Vec<char> = command.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            has_token = true;
            index += 1;
            continue;
        }
        match ch {
            '"' | '\'' => {
                if !has_token {
                    has_token = true;
                    current_role = if pending_redirection {
                        ShellTokenRole::RedirectionTarget
                    } else {
                        ShellTokenRole::Word
                    };
                    pending_redirection = false;
                }
                quote = Some(ch);
                index += 1;
            }
            ' ' | '\t' | '\r' => {
                flush_token(&mut tokens, &mut current, &mut has_token, current_role);
                current_role = ShellTokenRole::Word;
                index += 1;
            }
            '\n' | ';' | '|' | '&' | '(' | ')' | '{' | '}' => {
                flush_token(&mut tokens, &mut current, &mut has_token, current_role);
                current_role = ShellTokenRole::Word;
                pending_redirection = false;
                index += 1;
            }
            '<' | '>' => {
                if has_token && current.chars().all(|digit| digit.is_ascii_digit()) {
                    // File-descriptor prefix of `2> file` is not a path token.
                    current.clear();
                    has_token = false;
                } else {
                    flush_token(&mut tokens, &mut current, &mut has_token, current_role);
                }
                current_role = ShellTokenRole::Word;
                let operator = ch;
                index += 1;
                while index < chars.len() && matches!(chars[index], '<' | '>') {
                    index += 1;
                }
                if operator == '>' && index < chars.len() && chars[index] == '|' {
                    index += 1;
                }
                if index < chars.len() && chars[index] == '&' {
                    let after_ampersand = index + 1;
                    let is_fd_target = chars
                        .get(after_ampersand)
                        .is_some_and(|next| *next == '-' || next.is_ascii_digit());
                    if is_fd_target {
                        index += 1;
                        while index < chars.len()
                            && (chars[index].is_ascii_digit() || chars[index] == '-')
                        {
                            index += 1;
                        }
                        pending_redirection = false;
                    } else {
                        // `>&file` redirects into a named file; the name follows.
                        index += 1;
                        pending_redirection = true;
                    }
                    continue;
                }
                pending_redirection = true;
            }
            _ => {
                if !has_token {
                    has_token = true;
                    current_role = if pending_redirection {
                        ShellTokenRole::RedirectionTarget
                    } else {
                        ShellTokenRole::Word
                    };
                    pending_redirection = false;
                }
                current.push(ch);
                index += 1;
            }
        }
    }
    flush_token(&mut tokens, &mut current, &mut has_token, current_role);
    tokens
}

fn split_code_chunks(text: &str) -> Vec<&str> {
    text.split(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\''
                    | '`'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ','
                    | '='
                    | ';'
                    | '|'
                    | '&'
                    | '<'
                    | '>'
                    | '+'
            )
    })
    .filter(|chunk| !chunk.is_empty())
    .collect()
}

fn push_path_candidate(paths: &mut Vec<String>, candidate: &str, require_path_like: bool) {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || (require_path_like && !looks_like_path(trimmed)) {
        return;
    }
    if !paths.iter().any(|existing| existing == trimmed) {
        paths.push(trimmed.to_string());
    }
}

/// Extracts path tokens from an arbitrary shell command: quote removal,
/// redirection targets (even extensionless file names), `flag=path` values,
/// arguments and path mentions inside short one-liners such as `node -e` or
/// `powershell -Command`.
pub fn extract_command_paths(command: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for token in lex_shell_tokens(command) {
        match token.role {
            ShellTokenRole::RedirectionTarget => {
                push_path_candidate(&mut paths, &token.text, false);
            }
            ShellTokenRole::Word => {
                if looks_like_path(&token.text) {
                    push_path_candidate(&mut paths, &token.text, true);
                }
                for chunk in split_code_chunks(&token.text) {
                    push_path_candidate(&mut paths, chunk, true);
                    if let Some((_, value)) = chunk.split_once(':') {
                        push_path_candidate(&mut paths, value, true);
                    }
                }
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(kind: &str, title: Option<&str>, raw: Value) -> ToolCallContext {
        ToolCallContext {
            kind: Some(kind.to_string()),
            title: title.map(str::to_string),
            raw_input: raw,
            locations: Vec::new(),
            diff_paths: Vec::new(),
        }
    }

    #[test]
    fn accepts_plain_read_commands() {
        for command in [
            "cat README.md",
            "Get-Content -Raw \"docs/a b.md\"",
            "rg -n \"foo\" server",
            "ls -la src",
            "type README.md",
            "rg -n \"node-pty|pty-manager|process-tree\" server scripts package.json docs electron",
            "Get-ChildItem -LiteralPath 'D:\\projects\\my\\pul\\pul-docs' -Depth 2 -Name",
            "Get-ChildItem -Path \"server\" -Depth 2 | Select-Object FullName",
            "rg -n \"foo|bar\" server | head -n 20",
            "Select-String -Path client\\src\\**\\*, client\\tests\\* -Pattern \"proxy|AgentProxy\" -SimpleMatch:$false",
            "powershell.exe -NoProfile -Command \"Get-Content README.md\"",
            "Get-Content docs/Анализ.md",
            "Get-ChildItem -Path . -Recurse -File | Where-Object { $_.FullName -notmatch 'node_modules|\\.git' } | Select-Object -First 50 -ExpandProperty FullName",
            "Get-ChildItem -Recurse | Where-Object { -not $_.PSIsContainer -and $_.Extension -eq '.ts' }",
            "Get-ChildItem -Recurse | ? { !$_.PSIsContainer }",
            "Get-ChildItem -Path server | Where-Object Name -like '*.ts'",
            "Get-ChildItem -Path server | Where-Object PSIsContainer -eq $false",
            "Get-ChildItem | Where-Object Name -eq 'пример.ts'",
            "Get-ChildItem -Recurse -File | ForEach-Object { $_.FullName } | Select-Object -First 30",
            "Get-ChildItem -Path . -Depth 2 | Out-String -Width 200",
            "Get-ChildItem -Path . -Recurse -ErrorAction SilentlyContinue",
            "Get-ChildItem -Path . -Exclude @('node_modules', '.git', 'dist')",
            "Get-ChildItem -Path . -Exclude .git,node_modules",
            "rg -n \"export default$\" client/src",
            "powershell.exe -NoProfile -NonInteractive -InputFormat None -Command \"Get-ChildItem -Depth 2\"",
        ] {
            assert!(is_plain_read_command(command), "{command}");
        }
    }

    #[test]
    fn rejects_non_plain_commands() {
        for command in [
            "cat a > b",
            "cat a | sh",
            "cat a | sort -o out.txt",
            "cat a || echo hi",
            "Get-ChildItem | ForEach-Object { rm $_ }",
            "Get-ChildItem | ForEach-Object { $_.Delete() }",
            "Get-ChildItem | ForEach-Object Delete",
            "Get-ChildItem | Where-Object { $_.Delete() }",
            "Get-ChildItem | Where-Object { rm $_ }",
            "Get-ChildItem | Where-Object { $env:SECRET -eq 'x' }",
            "Get-ChildItem | Where-Object { $_.Name -eq $(whoami) }",
            "Get-ChildItem | Where-Object { недопустимый }",
            "Get-ChildItem | Where-Object недопустимый -eq 3",
            "Get-ChildItem | ForEach-Object { недопустимый }",
            "Get-ChildItem 2> errors.txt",
            "Get-ChildItem 2>$null",
            "Get-ChildItem -Path . > files.txt",
            "ls 2>nul",
            "ls 2>$null",
            "Get-ChildItem -LiteralPath @('name,with-comma')",
            "rg \"$(rm -rf /)\" server",
            "cat $(rm x)",
            "cat a; rm b",
            "rg --pre ./run foo",
            "tail -f log",
            "Get-Content a -Wait",
            "cat $HOME/.ssh/id_rsa",
            "Select-String -Path a -Pattern \"x\" -SimpleMatch:$env:SECRET",
            "Select-String -Path a -Pattern \"x\" -SimpleMatch:$false; rm b",
            "sed -i s/a/b/ file",
            "npm test",
            "powershell -Command \"Remove-Item a\"",
            "cat a && npm test",
            "",
        ] {
            assert!(!is_plain_read_command(command), "{command}");
        }
    }

    #[test]
    fn recognizes_plain_git_commands() {
        for command in [
            "git status",
            "git.exe diff HEAD",
            "git -C D:\\projects\\Plangent log -8 --oneline --decorate --date=short --pretty='%h %ad %s'",
            "git log -5 --pretty=\"%h %ad %s\"",
            "git log -5 --pretty=%h",
            "git -C D:\\projects\\Plangent tag --sort=-creatordate | Select-Object -First 5",
            "git log --oneline | head -n 10",
            "git show HEAD~1:README.md",
            "git diff HEAD^..HEAD",
            "git stash show stash@{0}",
            "powershell.exe -NoProfile -Command \"git status\"",
            "bash -lc \"git status\"",
            "cmd /c git status",
        ] {
            assert!(is_plain_git_command(command), "{command}");
        }
        for command in [
            "git status | cat",
            "git status | sh",
            "git status && echo hi",
            "echo git status",
            "git log --pretty=\"%SECRET%\"",
            "git status -- ~/secret",
            "git log | ForEach-Object { rm $_ }",
        ] {
            assert!(!is_plain_git_command(command), "{command}");
        }
    }

    #[test]
    fn extracts_plain_file_write_paths() {
        assert_eq!(
            plain_file_write_path(
                "Set-Content -LiteralPath 'C:\\work\\sample file.txt' -Value 'updated' -Encoding utf8"
            )
            .as_deref(),
            Some("C:\\work\\sample file.txt")
        );
        assert_eq!(
            plain_file_write_path("Add-Content -LiteralPath '/tmp/a.txt' -Value 'more'").as_deref(),
            Some("/tmp/a.txt")
        );
        assert_eq!(
            plain_file_write_path("New-Item -Path '/tmp/new.txt' -ItemType File").as_deref(),
            Some("/tmp/new.txt")
        );
        assert_eq!(
            plain_file_write_path("Set-Content -LiteralPath '/tmp/a.txt' -Value 'text'; npm test"),
            None
        );
        assert_eq!(
            plain_file_write_path("Set-Content -LiteralPath \"/tmp/a.txt\" -Value 'text'"),
            None
        );
        assert_eq!(
            plain_file_write_path(
                "Set-Content -LiteralPath '/tmp/a.txt' -Value (Get-Content source.txt)"
            ),
            None
        );
    }

    #[test]
    fn inspects_git_commands_conservatively() {
        for command in [
            "git status",
            "git diff",
            "git log --graph",
            "git branch -a",
            "git branch --show-current",
            "git tag --list",
            "git tag",
            "git tag --sort=-creatordate",
            "git tag -l 'v1.*'",
            "git -C D:\\projects\\Plangent tag --sort=-creatordate | Select-Object -First 5",
            "git -C D:\\projects\\Plangent log -8 --oneline --decorate --date=short --pretty='%h %ad %s'",
            "git branch -a | head -n 5",
            "git branch --sort=-committerdate",
            "git branch --list 'feat/*'",
            "git grep 'git commit' server/",
            "git -C \"some repo\" status",
            "git remote -v",
            "git remote show origin",
            "git remote get-url origin",
            "git stash list",
            "git stash show",
            "git stash show -p stash@{0}",
            "git worktree list",
            "git worktree list --porcelain",
            "git config --get user.name",
            "git config --list",
            "git config --list | grep user",
            "git reflog show",
            "git rev-parse HEAD",
            "git ls-files",
            "git merge-base HEAD main",
            "git -C repo status",
            "cmd /c git status",
            "& \"C:\\Program Files\\Git\\bin\\git.exe\" --literal-pathspecs status",
        ] {
            assert_eq!(
                shell_git_decision(&tool("execute", None, json!({ "command": command }))),
                ShellGitDecision::Allow,
                "{command}"
            );
        }
        for command in [
            "git commit -m x",
            "git push --force",
            "git -c alias.x=commit x",
            "git diff --output=patch",
            "git branch new",
            "git branch -D main",
            "git tag new",
            "git tag -d v1.0",
            "git tag -a v1.0 -m msg",
            "git remote add origin url",
            "git stash drop",
            "git worktree add dir",
            "git config user.name value",
            "git reflog expire --all",
            "git grep -O pattern",
            "git diff --textconv",
            "git cat-file --filters HEAD:file",
            "powershell -Command \"git commit -m x\"",
            "git status && git commit -m x",
            "git -C \"some repo\" commit -m x",
            "git log \"$(git commit -m x)\"",
        ] {
            assert_eq!(
                shell_git_decision(&tool("execute", None, json!({ "command": command }))),
                ShellGitDecision::Deny,
                "{command}"
            );
        }
        // Plain read utilities searching for text containing the word "git"/"Git"
        // must not be treated as Git invocations.
        assert_eq!(
            shell_git_decision(&tool(
                "execute",
                None,
                json!({ "command": "rg -n 'Команда Git отклонена' client server" })
            )),
            ShellGitDecision::None
        );
        assert_eq!(
            shell_git_decision(&tool(
                "execute",
                None,
                json!({ "command": "grep -n \"git commit\" server/README.md" })
            )),
            ShellGitDecision::None
        );
        assert_eq!(
            shell_git_decision(&tool("edit", None, json!({ "command": "git commit" }))),
            ShellGitDecision::None
        );
        assert_eq!(
            shell_git_decision(&tool("execute", Some("git status"), Value::Null)),
            ShellGitDecision::Allow
        );
        // Display metadata such as toolSummary/title/description must not be parsed as shell commands
        // when an explicit command field is present.
        assert_eq!(
            shell_git_decision(&tool(
                "execute",
                Some("Recent git history"),
                json!({
                    "CommandLine": "git log -n 25 --oneline",
                    "WaitMsBeforeAsync": 5000,
                    "toolSummary": "Recent git history"
                })
            )),
            ShellGitDecision::Allow
        );
        assert_eq!(
            shell_git_decision(&tool(
                "execute",
                Some("List git repository"),
                json!({
                    "CommandLine": "Get-ChildItem src",
                    "WaitMsBeforeAsync": 5000,
                    "toolSummary": "List git repository"
                })
            )),
            ShellGitDecision::None
        );
        assert_eq!(
            shell_git_decision(&tool(
                "execute",
                Some("Inspect git repo"),
                json!({
                    "command": "git status",
                    "description": "Inspect git repo"
                })
            )),
            ShellGitDecision::Allow
        );
        assert_eq!(
            shell_git_decision(&tool(
                "execute",
                Some("Run"),
                json!({
                    "command": "echo hi",
                    "extra": "git push"
                })
            )),
            ShellGitDecision::Deny
        );
    }

    #[test]
    fn extracts_paths_from_plain_read_commands() {
        assert_eq!(plain_read_paths("cat .env"), vec![".env"]);
        assert_eq!(plain_read_paths("rg secret .env"), vec![".env"]);
        assert_eq!(
            plain_read_paths("rg -n \"foo\" server"),
            vec!["server".to_string()]
        );
        assert_eq!(
            plain_read_paths("Get-Content -Raw \"docs/a b.md\""),
            vec!["docs/a b.md"]
        );
        assert_eq!(
            plain_read_paths("Select-String -Path a,b -Pattern x"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            plain_read_paths(
                "Get-ChildItem -LiteralPath 'D:\\projects\\my\\pul\\pul-docs' -Depth 2 -Name"
            ),
            vec!["D:\\projects\\my\\pul\\pul-docs"]
        );
        assert_eq!(
            plain_read_paths("cat README.md | head -n 5"),
            vec!["README.md"]
        );
        assert_eq!(
            plain_read_paths(
                "rg --files --encoding utf-8 -g '*outlook*' 'D:/projects/mango-talker-web'"
            ),
            vec!["D:/projects/mango-talker-web"]
        );
        assert_eq!(
            plain_read_paths("rg -n --encoding utf-8 -g '!*.spec.ts' '.agents|foo' server"),
            vec!["server"]
        );
        assert_eq!(plain_read_paths("rg -F 'literal' server"), vec!["server"]);
        assert_eq!(
            plain_read_paths(
                "Get-ChildItem -Path src -Exclude .git,node_modules -ErrorAction SilentlyContinue"
            ),
            vec!["src"]
        );
        assert_eq!(
            plain_read_paths("Get-ChildItem -Path src -Exclude @('.git', 'node_modules')"),
            vec!["src"]
        );
        assert_eq!(
            plain_read_paths("Get-ChildItem -Path @('src', '.git')"),
            vec!["src", ".git"]
        );
    }

    #[test]
    fn extracts_paths_from_arbitrary_shell_commands() {
        let paths = extract_command_paths("node -e \"require('fs').readFileSync('../.env')\"");
        assert!(paths.iter().any(|path| path == "../.env"), "{paths:?}");

        let paths = extract_command_paths("echo x >> migrations/001.sql");
        assert!(
            paths.iter().any(|path| path == "migrations/001.sql"),
            "{paths:?}"
        );

        let paths = extract_command_paths("cat < input.txt");
        assert!(paths.iter().any(|path| path == "input.txt"), "{paths:?}");

        let paths = extract_command_paths("cat \"docs/a b.md\"");
        assert!(paths.iter().any(|path| path == "docs/a b.md"), "{paths:?}");

        let paths = extract_command_paths("tool --config=../secret.json");
        assert!(
            paths.iter().any(|path| path == "../secret.json"),
            "{paths:?}"
        );

        let paths = extract_command_paths("powershell -Command \"Get-Content .env\"");
        assert!(paths.iter().any(|path| path == ".env"), "{paths:?}");

        let paths = extract_command_paths("Set-Content -LiteralPath 'D:\\work\\.env' -Value 'x'");
        assert!(
            paths.iter().any(|path| path == "D:\\work\\.env"),
            "{paths:?}"
        );

        let paths = extract_command_paths("node -e \"fs.writeFileSync('migrations/001.sql','x')\"");
        assert!(
            paths.iter().any(|path| path == "migrations/001.sql"),
            "{paths:?}"
        );

        for (command, expected) in [
            ("echo x > Makefile", "Makefile"),
            ("echo x >> output", "output"),
            ("tool 2> errors", "errors"),
            ("cat < notes", "notes"),
            ("echo x >&log", "log"),
        ] {
            let paths = extract_command_paths(command);
            assert!(
                paths.iter().any(|path| path == expected),
                "{command}: {paths:?}"
            );
        }
        let fd_only = extract_command_paths("node app.js > out.txt 2>&1");
        assert!(
            fd_only.iter().all(|path| path != "1" && path != "2"),
            "{fd_only:?}"
        );
        assert!(fd_only.iter().any(|path| path == "out.txt"), "{fd_only:?}");
    }
}
