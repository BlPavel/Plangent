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
const BENIGN_SHELL_META_KEYS: [&str; 10] = [
    "command",
    "CommandLine",
    "commandLine",
    "cmd",
    "WaitMsBeforeAsync",
    "NotificationTimeoutSeconds",
    "IsDaemon",
    "toolSummary",
    "description",
    "timeout",
];

static GIT_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""[^"\n]*"|'[^'\n]*'|[^\s;&|()]+"#).unwrap());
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
        r#"(?i)^(?:"[^"]*[\\/])?(?:powershell|pwsh)(?:\.exe)?"?(?:\s+-\w+(?:\s+(?:Bypass|Unrestricted|RemoteSigned|Default))?)*\s+-c(?:ommand)?\s+([\s\S]+)$"#,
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
    Regex::new(r"(?i)^(?:select-object|select|sort-object|sort|measure-object|measure|format-table|ft|format-list|fl|head|tail|uniq|wc|findstr|grep|rg|select-string|sls)$")
        .unwrap()
});
static FIRST_REJECT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:--pre(?:-glob)?(?:=|$)|--follow$|-f$|-wait$)").unwrap());
static PIPE_REJECT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:--pre(?:-glob)?(?:=|$)|--follow$|-f$|-wait$|-o$|--output(?:=|$))").unwrap()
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

fn strip_once_quotes(token: &str) -> &str {
    let token = token
        .strip_prefix('"')
        .or_else(|| token.strip_prefix('\''))
        .unwrap_or(token);
    token
        .strip_suffix('"')
        .or_else(|| token.strip_suffix('\''))
        .unwrap_or(token)
}

fn is_git_executable(token: &str) -> bool {
    GIT_EXECUTABLE_RE.is_match(token)
}

fn git_tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for matched in GIT_TOKEN_RE.find_iter(text) {
        let stripped = strip_once_quotes(matched.as_str());
        if stripped.chars().any(char::is_whitespace) && !is_git_executable(stripped) {
            tokens.extend(stripped.split_whitespace().map(str::to_string));
        } else {
            tokens.push(stripped.to_string());
        }
    }
    tokens
}

fn shell_git_decision_strings(strings: &[String]) -> ShellGitDecision {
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
    let mut found = false;
    for text in strings {
        let tokens = git_tokens(text);
        for index in 0..tokens.len() {
            if !is_git_executable(&tokens[index]) {
                continue;
            }
            found = true;
            let mut next = index + 1;
            while tokens.get(next).is_some_and(|token| token.starts_with('-')) {
                let option = &tokens[next];
                next += 1;
                if ["-C", "--git-dir", "--work-tree", "--namespace"].contains(&option.as_str()) {
                    next += 1;
                } else if !GIT_OPTION_RE.is_match(option) {
                    return ShellGitDecision::Deny;
                }
            }
            let command = tokens.get(next).cloned().unwrap_or_default();
            let args = if next + 1 < tokens.len() {
                &tokens[next + 1..]
            } else {
                &[][..]
            };
            if !read_only_commands.contains(&command.as_str()) {
                let flags_only =
                    |allowed: &[&str]| args.iter().all(|arg| allowed.contains(&arg.as_str()));
                let safe = match command.as_str() {
                    "branch" => flags_only(&[
                        "-a",
                        "-r",
                        "-v",
                        "-vv",
                        "--all",
                        "--remotes",
                        "--list",
                        "--verbose",
                        "--show-current",
                        "--no-color",
                    ]),
                    "tag" => flags_only(&["-l", "--list", "-n", "--no-color"]),
                    "remote" => {
                        flags_only(&["-v", "--verbose"])
                            || (args.len() == 2
                                && ["show", "get-url"].contains(&args[0].as_str())
                                && is_remote_name(&args[1]))
                    }
                    "stash" => args.len() == 1 && ["list", "show"].contains(&args[0].as_str()),
                    "worktree" => args.len() == 1 && args[0] == "list",
                    "reflog" => args.is_empty() || (args.len() == 1 && args[0] == "show"),
                    "config" => {
                        (args.len() == 1 && args[0] == "--list")
                            || (args.len() == 2 && args[0] == "--get" && !args[1].starts_with('-'))
                    }
                    _ => false,
                };
                if !safe {
                    return ShellGitDecision::Deny;
                }
            }
            if tokens[next + 1..]
                .iter()
                .any(|token| GIT_OUTPUT_FLAG_RE.is_match(token))
            {
                return ShellGitDecision::Deny;
            }
            if command == "grep" && args.iter().any(|token| GREP_PAGER_RE.is_match(token)) {
                return ShellGitDecision::Deny;
            }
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

/// Tokenizes a plain read-only command or short read-only pipeline while
/// rejecting unquoted shell operators, redirection and variable/command
/// expansion inside or outside quotes.
fn parse_plain_read_stages(text: &str) -> Option<Vec<Vec<String>>> {
    let mut stages: Vec<Vec<String>> = Vec::new();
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
            if active == '"' && (ch == '$' || ch == '%') {
                return None;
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
            '|' => {
                push_token(&mut tokens, &mut current, &mut has_token);
                if tokens.is_empty() {
                    return None;
                }
                stages.push(std::mem::take(&mut tokens));
                index += 1;
            }
            '$' => {
                let remaining: String = chars[index..].iter().collect();
                let literal = ["$true", "$false"].into_iter().find(|literal| {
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
                if !is_powershell_literal_switch(&current) {
                    return None;
                }
                let matched: String = chars[index..index + literal.len()].iter().collect();
                current.push_str(&matched);
                has_token = true;
                index += literal.len();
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
    stages.push(tokens);
    Some(stages)
}

fn prepared_plain_read_stages(command: &str) -> Option<Vec<Vec<String>>> {
    let mut text = command.trim().to_string();
    if let Some(captures) = SHELL_WRAPPER_RE.captures(&text) {
        let wrapped = captures.get(1)?.as_str().trim();
        text = if QUOTED_WHOLE_RE.is_match(wrapped) {
            wrapped[1..wrapped.len() - 1].to_string()
        } else {
            wrapped.to_string()
        };
    }
    let stages = parse_plain_read_stages(&text)?;
    if stages.len() > 4 {
        return None;
    }
    let first = stages.first()?;
    if !READ_UTILITY_RE.is_match(&first[0]) {
        return None;
    }
    if first[1..]
        .iter()
        .any(|token| FIRST_REJECT_RE.is_match(token))
    {
        return None;
    }
    let pipes_ok = stages[1..].iter().all(|stage| {
        !stage.is_empty()
            && READ_PIPE_FILTER_RE.is_match(&stage[0])
            && stage[1..]
                .iter()
                .all(|token| !PIPE_REJECT_RE.is_match(token))
    });
    if !pipes_ok {
        return None;
    }
    Some(stages)
}

/// One plain file-reading, listing or searching command (optionally wrapped in
/// `powershell -Command`, and optionally piped into pure read-only filters).
pub fn is_plain_read_command(command: &str) -> bool {
    prepared_plain_read_stages(command).is_some()
}

/// One literal Git command, with quoted arguments allowed and no shell
/// operators or pipelines.
pub fn is_plain_git_command(command: &str) -> bool {
    parse_plain_read_stages(command).is_some_and(|stages| {
        stages.len() == 1 && !stages[0].is_empty() && PLAIN_GIT_RE.is_match(&stages[0][0])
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
                    | "type"
                    | "t"
                    | "color"
                    | "colour"
                    | "include"
                    | "exclude"
                    | "exclude-dir"
                    | "exclude-from"
                    | "ignore-file"
                    | "max-columns"
                    | "threads"
                    | "sort"
                    | "sortr"
                    | "replace"
                    | "label"
                    | "pre"
                    | "pre-glob"
            ) || matches!(flag, "-A" | "-B" | "-C")
                || matches!(flag, "-E" | "-F" | "-G" | "-P")
        }
        _ => matches!(
            name,
            "depth"
                | "max-depth"
                | "maxdepth"
                | "filter"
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
    let Some(stages) = prepared_plain_read_stages(command) else {
        return Vec::new();
    };
    let Some(first) = stages.first() else {
        return Vec::new();
    };
    let utility = first[0].to_ascii_lowercase();
    let pattern_first = matches!(
        utility.as_str(),
        "rg" | "grep" | "findstr" | "select-string" | "sls"
    );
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
        assert!(is_plain_git_command("git status"));
        assert!(is_plain_git_command("git.exe diff HEAD"));
        assert!(!is_plain_git_command("git status | cat"));
        assert!(!is_plain_git_command("git status && echo hi"));
        assert!(!is_plain_git_command("echo git status"));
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
            "git remote -v",
            "git remote show origin",
            "git remote get-url origin",
            "git stash list",
            "git stash show",
            "git worktree list",
            "git config --get user.name",
            "git config --list",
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
            "git -C \"some repo\" status",
        ] {
            assert_eq!(
                shell_git_decision(&tool("execute", None, json!({ "command": command }))),
                ShellGitDecision::Deny,
                "{command}"
            );
        }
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
