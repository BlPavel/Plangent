//! Classification of native harness tool invocations into the same tool-call
//! shape the ACP permission path evaluates.
//!
//! The functions are pure and data-driven: unknown tools are enforced when
//! their input clearly carries a shell command or file paths, while harmless
//! metadata tools produce no operations.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

const SHELL_TOOLS: &[&str] = &[
    "bash",
    "powershell",
    "pwsh",
    "sh",
    "zsh",
    "cmd",
    "shell",
    "shell_command",
    "exec",
    "exec_command",
    "execute",
    "execute_command",
    "run_shell",
    "run_shell_command",
    "run_command",
    "terminal",
    "command",
    "terminal_command",
];
const STDIN_TOOLS: &[&str] = &["write_stdin", "send_stdin", "stdin", "write_input"];
const PATCH_TOOLS: &[&str] = &["apply_patch", "applypatch", "patch"];
const WRITE_TOOLS: &[&str] = &[
    "write",
    "write_file",
    "writefile",
    "create",
    "create_file",
    "createfile",
    "edit",
    "edit_file",
    "editfile",
    "multi_edit",
    "multiedit",
    "notebook_edit",
    "notebookedit",
    "delete",
    "delete_file",
    "deletefile",
    "remove",
    "remove_file",
    "move",
    "move_file",
    "rename",
    "rename_file",
    "copy",
    "copy_file",
    "replace",
    "replace_in_file",
    "str_replace",
    "insert",
    "append",
];
const WRITE_TOOLS_EXTRA: &[&str] = &[
    "append_file",
    "update_file",
    "update",
    "replace_content",
    "write_to_file",
    "edit_notebook",
];
const SEARCH_TOOLS: &[&str] = &[
    "glob",
    "grep",
    "grep_search",
    "search",
    "search_files",
    "find",
    "find_files",
    "list",
    "list_dir",
    "list_directory",
    "list_files",
    "ls",
    "codebase_search",
];
const SEARCH_TOOLS_EXTRA: &[&str] = &["search_codebase"];
const READ_TOOLS: &[&str] = &[
    "read",
    "read_file",
    "readfile",
    "read_text_file",
    "read_many_files",
    "view",
    "view_file",
    "view_image",
    "viewimage",
    "zoom_image",
    "open",
    "open_file",
    "get_file",
    "cat",
];
const READ_TOOLS_EXTRA: &[&str] = &["show_file", "notebook_read", "fetch", "load_file"];

const READ_PATH_KEYS: &[&str] = &[
    "file_path",
    "filePath",
    "filepath",
    "FilePath",
    "path",
    "Path",
    "notebook_path",
    "notebookPath",
    "target_file",
    "targetFile",
    "TargetFile",
    "target_file_path",
    "TargetFilePath",
    "absolute_path",
    "AbsolutePath",
    "absolutePath",
    "file",
    "File",
    "files",
    "paths",
    "Paths",
    "directory",
    "Directory",
    "dir",
    "Dir",
    "folder",
    "Folder",
    "location",
    "locations",
];
const PATCH_KEYS: &[&str] = &[
    "input",
    "Input",
    "patch",
    "Patch",
    "patchText",
    "patch_text",
    "PatchText",
    "command",
    "CommandLine",
    "diff",
    "Diff",
    "content",
    "Content",
];
const PATCH_KEYS_EXTRA: &[&str] = &["text"];
const COMMAND_KEYS: &[&str] = &[
    "command",
    "cmd",
    "CommandLine",
    "commandLine",
    "shell_command",
    "shellCommand",
];
const SKIP_PATH_KEYS: &[&str] = &[
    "command",
    "cmd",
    "commandline",
    "content",
    "contents",
    "text",
    "old_string",
    "new_string",
    "oldtext",
    "newtext",
    "old_text",
    "new_text",
    "old_content",
    "oldcontent",
    "new_content",
    "newcontent",
    "target_content",
    "targetcontent",
    "replacement",
    "replacement_content",
    "replacementcontent",
    "patch",
    "diff",
    "pattern",
    "query",
    "prompt",
    "instruction",
    "description",
    "title",
    "summary",
    "glob",
    "include",
    "exclude",
    "filter",
    "regex",
    "regexp",
    "chars",
    "message",
    "plan",
    "objective",
    "explanation",
];
const SKIP_PATH_KEYS_EXTRA: &[&str] = &["value", "body", "code", "contenttext"];
const REPLACEMENT_KEYS: &[&str] = &[
    "replacement",
    "replacement_content",
    "replacementcontent",
    "new_string",
    "newstring",
    "new_text",
    "newtext",
];
const REPLACEMENT_KEYS_EXTRA: &[&str] = &["new_content", "newcontent"];

/// How a native harness tool is represented to the shared Plangent policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeToolLabel {
    Shell,
    Read,
    Write,
    Search,
    Stdin,
}

/// One operation described by a native tool invocation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeToolOperation {
    /// Shared policy label.
    pub label: NativeToolLabel,
    /// Permission card title.
    pub title: String,
    /// ACP `toolCall` shape.
    pub tool_call: Value,
    /// Whether non-plain native shell commands are redirected to `run_command`.
    pub redirect_commands: bool,
}

/// Descriptor returned to the Node host for policy evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeToolDescriptor {
    /// Native tool name.
    pub tool_name: String,
    /// Primary harness call id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// All harness ids that may identify the same call.
    pub approval_ids: Vec<String>,
    /// Working directory, when identified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Raw tool input payload.
    pub raw_input: Value,
    /// Classified operations.
    pub operations: Vec<NativeToolOperation>,
    /// Identification error, when the input cannot be mapped safely.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn record_of(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn first_string(values: impl IntoIterator<Item = Value>) -> Option<String> {
    values.into_iter().find_map(|value| {
        value
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string)
    })
}

fn command_string(value: &Value, depth: usize) -> Option<String> {
    if let Some(text) = value.as_str() {
        return (!text.trim().is_empty()).then(|| text.to_string());
    }
    let record = record_of(value)?;
    if depth > 3 {
        return None;
    }
    for key in COMMAND_KEYS.iter().copied() {
        if let Some(entry) = record.get(key) {
            if let Some(text) = entry.as_str() {
                if !text.trim().is_empty() {
                    return Some(text.to_string());
                }
            }
            if let Some(parts) = entry.as_array() {
                if !parts.is_empty() && parts.iter().all(Value::is_string) {
                    return Some(
                        parts
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
            }
        }
    }
    for key in ["arguments", "input", "params", "args"] {
        if let Some(entry) = record.get(key) {
            if let Some(nested) = command_string(entry, depth + 1) {
                return Some(nested);
            }
        }
    }
    None
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    result.push(component.as_os_str());
                }
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn resolve_relative(base: &str, relative: &str) -> String {
    lexical_normalize(&Path::new(base).join(relative))
        .to_string_lossy()
        .into_owned()
}

fn resolve_working_dir(input: &Map<String, Value>, payload: &Value) -> Option<String> {
    let payload_record = record_of(payload);
    let hook_cwd = first_string(
        [
            "tool_cwd",
            "toolCwd",
            "cwd",
            "working_directory",
            "workingDirectory",
        ]
        .iter()
        .filter_map(|key| input.get(*key).cloned()),
    );
    let payload_cwd = payload_record.and_then(|record| {
        first_string(
            [
                "workdir",
                "WorkingDir",
                "working_directory",
                "working_dir",
                "workingDirectory",
                "WorkingDirectory",
                "cwd",
                "Cwd",
                "directory",
                "Directory",
            ]
            .iter()
            .filter_map(|key| record.get(*key).cloned()),
        )
    });
    if let Some(payload_cwd) = payload_cwd {
        if is_absolute_path(&payload_cwd) {
            return Some(payload_cwd);
        }
        if let Some(hook_cwd) = hook_cwd.filter(|cwd| is_absolute_path(cwd)) {
            return Some(resolve_relative(&hook_cwd, &payload_cwd));
        }
        return Some(payload_cwd);
    }
    hook_cwd
}

fn path_strings(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if !trimmed.is_empty() && !trimmed.contains(['\r', '\n']) {
                vec![trimmed.to_string()]
            } else {
                Vec::new()
            }
        }
        Value::Array(items) => items.iter().flat_map(path_strings).collect(),
        _ => Vec::new(),
    }
}

fn push_unique(target: &mut Vec<String>, value: String) {
    if !target.contains(&value) {
        target.push(value);
    }
}

fn declared_paths(payload: &Value, keys: &[&str]) -> Vec<String> {
    if let Value::String(_) = payload {
        return if keys.is_empty() {
            Vec::new()
        } else {
            path_strings(payload)
        };
    }
    let Some(record) = record_of(payload) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for key in keys {
        if let Some(entry) = record.get(*key) {
            for entry in path_strings(entry) {
                push_unique(&mut result, entry);
            }
        }
    }
    result
}

fn generic_paths(value: &Value, depth: usize) -> Vec<String> {
    if depth > 4 {
        return Vec::new();
    }
    if let Some(items) = value.as_array() {
        let mut result = Vec::new();
        for item in items {
            for entry in generic_paths(item, depth + 1) {
                push_unique(&mut result, entry);
            }
        }
        return result;
    }
    let Some(record) = record_of(value) else {
        return Vec::new();
    };
    let has_replacement_sibling = record.keys().any(|key| {
        let lower = key.to_ascii_lowercase();
        REPLACEMENT_KEYS.contains(&lower.as_str())
            || REPLACEMENT_KEYS_EXTRA.contains(&lower.as_str())
    });
    let mut result = Vec::new();
    for (key, entry) in record {
        let lower = key.to_ascii_lowercase();
        if SKIP_PATH_KEYS.contains(&lower.as_str())
            || SKIP_PATH_KEYS_EXTRA.contains(&lower.as_str())
        {
            continue;
        }
        if lower == "target" && has_replacement_sibling {
            continue;
        }
        let path_key = lower.contains("path")
            || [
                "file",
                "files",
                "dir",
                "directory",
                "folder",
                "target",
                "source",
                "destination",
                "locations",
                "location",
            ]
            .contains(&lower.as_str());
        if path_key {
            for entry in path_strings(entry) {
                push_unique(&mut result, entry);
            }
        } else if entry.is_object() || entry.is_array() {
            for entry in generic_paths(entry, depth + 1) {
                push_unique(&mut result, entry);
            }
        }
    }
    result
}

fn is_absolute_path(path: &str) -> bool {
    Path::new(path).is_absolute()
        || cfg!(windows) && (path.starts_with('/') || path.starts_with('\\'))
}

fn resolve_locations(paths: &[String], cwd: Option<&str>) -> Vec<String> {
    paths
        .iter()
        .filter_map(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            if is_absolute_path(trimmed) {
                Some(trimmed.to_string())
            } else if let Some(cwd) = cwd {
                Some(resolve_relative(cwd, trimmed))
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect()
}

fn strip_quotes(text: &str) -> &str {
    let mut value = text.trim();
    if let Some(stripped) = value.strip_prefix('"').or_else(|| value.strip_prefix('\'')) {
        value = stripped;
    }
    if let Some(stripped) = value.strip_suffix('"').or_else(|| value.strip_suffix('\'')) {
        value = stripped;
    }
    value
}

fn patch_paths(patch: &str) -> Vec<String> {
    let mut result = Vec::new();
    let prefixes = [
        "*** add file:",
        "*** update file:",
        "*** delete file:",
        "*** move to:",
        "*** rename file:",
        "*** add file ",
        "*** update file ",
        "*** delete file ",
    ];
    for line in patch.lines() {
        let trimmed = line.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        for prefix in prefixes {
            if let Some(rest) = lower.strip_prefix(prefix) {
                let value = &trimmed[trimmed.len() - rest.len()..];
                let value = strip_quotes(value.trim());
                if !value.is_empty() {
                    push_unique(&mut result, value.to_string());
                }
                break;
            }
        }
    }
    if !result.is_empty() {
        return result;
    }
    for marker in ["+++", "---"] {
        for line in patch.lines() {
            let line = line.trim_end_matches('\r');
            let Some(rest) = line.strip_prefix(marker) else {
                continue;
            };
            if !rest.starts_with([' ', '\t']) {
                continue;
            }
            let mut file = rest.trim_start_matches([' ', '\t']);
            if let Some((before, _)) = file.split_once('\t') {
                file = before;
            }
            let file = file.trim();
            let file = file
                .strip_prefix("a/")
                .or_else(|| file.strip_prefix("b/"))
                .unwrap_or(file);
            if file != "/dev/null" && !file.is_empty() {
                push_unique(&mut result, file.to_string());
            }
        }
        if !result.is_empty() {
            return result;
        }
    }
    result
}

fn patch_text(payload: &Value) -> Option<String> {
    if let Some(text) = payload.as_str() {
        return Some(text.to_string());
    }
    let record = record_of(payload)?;
    for key in PATCH_KEYS
        .iter()
        .copied()
        .chain(PATCH_KEYS_EXTRA.iter().copied())
    {
        if let Some(text) = record.get(key).and_then(Value::as_str) {
            if !text.trim().is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn truncate_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn file_operation(
    label: NativeToolLabel,
    payload: &Value,
    paths: &[String],
    cwd: Option<&str>,
    tool_call_id: Option<&str>,
    tool_name: &str,
) -> NativeToolOperation {
    let locations: Vec<Value> = resolve_locations(paths, cwd)
        .into_iter()
        .map(|path| json!({"path": path}))
        .collect();
    let first = locations
        .first()
        .and_then(|location| location.get("path"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| paths.first().cloned());
    let title = match label {
        NativeToolLabel::Write => "Изменение файлов".to_string(),
        NativeToolLabel::Search => "Поиск файлов".to_string(),
        _ => format!("Чтение файла: {}", first.as_deref().unwrap_or(tool_name)),
    };
    let kind = match label {
        NativeToolLabel::Write => "edit",
        NativeToolLabel::Search => "search",
        _ => "read",
    };
    let mut tool_call = Map::new();
    tool_call.insert(
        "toolCallId".to_string(),
        Value::String(tool_call_id.unwrap_or("native-tool").to_string()),
    );
    tool_call.insert("kind".to_string(), Value::String(kind.to_string()));
    tool_call.insert("title".to_string(), Value::String(title.clone()));
    if !locations.is_empty() {
        tool_call.insert("locations".to_string(), Value::Array(locations));
    }
    tool_call.insert("rawInput".to_string(), payload.clone());
    let operation_title = if label == NativeToolLabel::Read {
        first
            .as_deref()
            .map(|path| format!("Чтение файла: {path}"))
            .unwrap_or_else(|| title.clone())
    } else {
        title
    };
    NativeToolOperation {
        label,
        title: operation_title,
        tool_call: Value::Object(tool_call),
        redirect_commands: false,
    }
}

fn shell_operation(command: &str, tool_call_id: Option<&str>) -> NativeToolOperation {
    let tool_call = json!({
        "toolCallId": tool_call_id.unwrap_or("native-tool"),
        "kind": "execute",
        "title": command,
        "rawInput": { "command": command }
    });
    NativeToolOperation {
        label: NativeToolLabel::Shell,
        title: format!("Команда: {}", truncate_chars(command, 300)),
        tool_call,
        redirect_commands: true,
    }
}

fn stdin_operation(chars: &str, tool_call_id: Option<&str>) -> NativeToolOperation {
    let title = format!("Ввод в команду: {}", truncate_chars(chars, 300));
    let tool_call = json!({
        "toolCallId": tool_call_id.unwrap_or("native-tool"),
        "kind": "execute",
        "title": title,
        "rawInput": { "command": chars }
    });
    NativeToolOperation {
        label: NativeToolLabel::Stdin,
        title,
        tool_call,
        redirect_commands: false,
    }
}

fn error_descriptor(
    tool_name: String,
    approval_ids: Vec<String>,
    cwd: Option<String>,
    raw_input: Value,
    error: &str,
) -> NativeToolDescriptor {
    NativeToolDescriptor {
        tool_call_id: approval_ids.first().cloned(),
        tool_name,
        approval_ids,
        cwd,
        raw_input,
        operations: Vec::new(),
        error: Some(error.to_string()),
    }
}

/// Maps a native harness hook payload (Codex/Claude/Antigravity style) to a
/// [`NativeToolDescriptor`].
pub fn describe_native_tool_envelope(input: &Value) -> NativeToolDescriptor {
    let Some(envelope) = record_of(input) else {
        return NativeToolDescriptor {
            tool_name: String::new(),
            tool_call_id: None,
            approval_ids: Vec::new(),
            cwd: None,
            raw_input: Value::Null,
            operations: Vec::new(),
            error: Some("Plangent could not identify the native operation.".to_string()),
        };
    };
    let tool_call_envelope = envelope
        .get("toolCall")
        .and_then(record_of)
        .or_else(|| envelope.get("tool_call").and_then(record_of));
    let tool_name = first_string(
        [
            envelope.get("tool_name").cloned(),
            envelope.get("toolName").cloned(),
            envelope.get("name").cloned(),
            tool_call_envelope.and_then(|call| call.get("name").cloned()),
        ]
        .into_iter()
        .flatten(),
    );
    let Some(tool_name) = tool_name else {
        return NativeToolDescriptor {
            tool_name: String::new(),
            tool_call_id: None,
            approval_ids: Vec::new(),
            cwd: None,
            raw_input: Value::Null,
            operations: Vec::new(),
            error: Some("Plangent could not identify the native tool.".to_string()),
        };
    };
    let payload = if let Some(value) = envelope.get("tool_input") {
        value.clone()
    } else if let Some(value) = envelope.get("toolInput") {
        value.clone()
    } else if let Some(value) = envelope.get("arguments") {
        value.clone()
    } else if let Some(value) = envelope.get("input") {
        value.clone()
    } else if let Some(call) = tool_call_envelope {
        call.get("args")
            .or_else(|| call.get("input"))
            .or_else(|| call.get("arguments"))
            .cloned()
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    let mut approval_ids: Vec<String> = Vec::new();
    let id_keys: [&str; 6] = [
        "tool_use_id",
        "toolUseId",
        "tool_call_id",
        "toolCallId",
        "call_id",
        "callId",
    ];
    for key in id_keys {
        if let Some(value) = envelope.get(key).and_then(Value::as_str) {
            if !value.is_empty() {
                push_unique(&mut approval_ids, value.to_string());
            }
        }
    }
    if let Some(call) = tool_call_envelope {
        for key in ["id", "toolCallId"] {
            if let Some(value) = call.get(key).and_then(Value::as_str) {
                if !value.is_empty() {
                    push_unique(&mut approval_ids, value.to_string());
                }
            }
        }
    }
    let tool_call_id = approval_ids.first().cloned();
    let mut cwd = resolve_working_dir(envelope, &payload);
    if cwd.is_none() {
        if let Some(paths) = envelope.get("workspacePaths").and_then(Value::as_array) {
            cwd = first_string(paths.iter().cloned());
        }
    }
    let base = |operations: Vec<NativeToolOperation>| NativeToolDescriptor {
        tool_name: tool_name.clone(),
        tool_call_id: tool_call_id.clone(),
        approval_ids: approval_ids.clone(),
        cwd: cwd.clone(),
        raw_input: payload.clone(),
        operations,
        error: None,
    };
    let normalized = tool_name.trim().to_ascii_lowercase();
    if SHELL_TOOLS.contains(&normalized.as_str()) {
        let Some(command) = command_string(&payload, 0) else {
            return error_descriptor(
                tool_name,
                approval_ids,
                cwd,
                payload,
                "Plangent could not identify the native command.",
            );
        };
        return base(vec![shell_operation(&command, tool_call_id.as_deref())]);
    }
    if STDIN_TOOLS.contains(&normalized.as_str()) {
        let raw = record_of(&payload)
            .and_then(|record| {
                ["chars", "input", "text", "stdin"]
                    .iter()
                    .find_map(|key| record.get(*key))
            })
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()));
        let Some(raw) = raw.as_str() else {
            return error_descriptor(
                tool_name,
                approval_ids,
                cwd,
                payload,
                "Plangent could not identify the command input.",
            );
        };
        if raw.trim().is_empty() {
            return base(Vec::new());
        }
        return base(vec![stdin_operation(raw, tool_call_id.as_deref())]);
    }
    if PATCH_TOOLS.contains(&normalized.as_str()) {
        let patch = patch_text(&payload);
        let parsed = patch.as_deref().map(patch_paths).unwrap_or_default();
        let paths = if parsed.is_empty() {
            generic_paths(&payload, 0)
        } else {
            parsed
        };
        if paths.is_empty() {
            return error_descriptor(
                tool_name,
                approval_ids,
                cwd,
                payload,
                "Plangent could not identify the files in the patch.",
            );
        }
        let locations: Vec<Value> = resolve_locations(&paths, cwd.as_deref())
            .into_iter()
            .map(|path| json!({"path": path}))
            .collect();
        let tool_call = json!({
            "toolCallId": tool_call_id.as_deref().unwrap_or("native-tool"),
            "kind": "edit",
            "title": "Изменение файлов",
            "locations": locations,
            "rawInput": { "patch": patch.unwrap_or_default() }
        });
        return base(vec![NativeToolOperation {
            label: NativeToolLabel::Write,
            title: "Изменение файлов".to_string(),
            tool_call,
            redirect_commands: false,
        }]);
    }
    if SEARCH_TOOLS.contains(&normalized.as_str())
        || SEARCH_TOOLS_EXTRA.contains(&normalized.as_str())
    {
        let paths = declared_paths(&payload, READ_PATH_KEYS);
        return base(vec![file_operation(
            NativeToolLabel::Search,
            &payload,
            &paths,
            cwd.as_deref(),
            tool_call_id.as_deref(),
            &tool_name,
        )]);
    }
    if READ_TOOLS.contains(&normalized.as_str()) || READ_TOOLS_EXTRA.contains(&normalized.as_str())
    {
        let paths = declared_paths(&payload, READ_PATH_KEYS);
        if paths.is_empty() {
            return error_descriptor(
                tool_name,
                approval_ids,
                cwd,
                payload,
                "Plangent could not identify the file.",
            );
        }
        return base(vec![file_operation(
            NativeToolLabel::Read,
            &payload,
            &paths,
            cwd.as_deref(),
            tool_call_id.as_deref(),
            &tool_name,
        )]);
    }
    if WRITE_TOOLS.contains(&normalized.as_str())
        || WRITE_TOOLS_EXTRA.contains(&normalized.as_str())
    {
        let paths = declared_paths(&payload, READ_PATH_KEYS);
        if paths.is_empty() {
            return error_descriptor(
                tool_name,
                approval_ids,
                cwd,
                payload,
                "Plangent could not identify the file.",
            );
        }
        return base(vec![file_operation(
            NativeToolLabel::Write,
            &payload,
            &paths,
            cwd.as_deref(),
            tool_call_id.as_deref(),
            &tool_name,
        )]);
    }
    if let Some(command) = command_string(&payload, 0) {
        return base(vec![shell_operation(&command, tool_call_id.as_deref())]);
    }
    let paths = generic_paths(&payload, 0);
    if !paths.is_empty() {
        let write_like = [
            "write", "edit", "create", "delete", "remove", "move", "rename", "copy", "replace",
            "patch", "insert", "append", "update", "save", "upload",
        ]
        .iter()
        .any(|keyword| normalized.contains(keyword));
        let search_like = ["glob", "grep", "search", "find", "list", "ls", "scan"]
            .iter()
            .any(|keyword| normalized.contains(keyword));
        let read_like = [
            "read", "view", "open", "cat", "show", "get", "load", "image", "download",
        ]
        .iter()
        .any(|keyword| normalized.contains(keyword));
        if write_like {
            return base(vec![file_operation(
                NativeToolLabel::Write,
                &payload,
                &paths,
                cwd.as_deref(),
                tool_call_id.as_deref(),
                &tool_name,
            )]);
        }
        if search_like {
            return base(vec![file_operation(
                NativeToolLabel::Search,
                &payload,
                &paths,
                cwd.as_deref(),
                tool_call_id.as_deref(),
                &tool_name,
            )]);
        }
        if read_like {
            return base(vec![file_operation(
                NativeToolLabel::Read,
                &payload,
                &paths,
                cwd.as_deref(),
                tool_call_id.as_deref(),
                &tool_name,
            )]);
        }
        return base(vec![
            file_operation(
                NativeToolLabel::Read,
                &payload,
                &paths,
                cwd.as_deref(),
                tool_call_id.as_deref(),
                &tool_name,
            ),
            file_operation(
                NativeToolLabel::Write,
                &payload,
                &paths,
                cwd.as_deref(),
                tool_call_id.as_deref(),
                &tool_name,
            ),
        ]);
    }
    base(Vec::new())
}

/// Facade helper: classifies `input` for `tool_name` from `harness`.
///
/// `input` may be a full harness hook envelope or the raw tool input payload.
pub fn describe_native_tool(harness: &str, tool_name: &str, input: &Value) -> Value {
    let is_envelope = input.as_object().is_some_and(|object| {
        object.contains_key("tool_name")
            || object.contains_key("toolName")
            || object.contains_key("tool_input")
            || object.contains_key("toolInput")
            || object.contains_key("toolCall")
            || object.contains_key("tool_call")
    });
    let envelope = if is_envelope {
        let mut value = input.clone();
        if !tool_name.trim().is_empty() {
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "tool_name".to_string(),
                    Value::String(tool_name.to_string()),
                );
                if !harness.trim().is_empty() {
                    object
                        .entry("harness".to_string())
                        .or_insert_with(|| Value::String(harness.to_string()));
                }
            }
        }
        value
    } else {
        json!({
            "tool_name": tool_name,
            "tool_input": input,
            "harness": harness
        })
    };
    let descriptor = describe_native_tool_envelope(&envelope);
    serde_json::to_value(descriptor).unwrap_or_else(|_| json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(input: Value) -> NativeToolDescriptor {
        describe_native_tool_envelope(&input)
    }

    #[test]
    fn shell_tools_extract_command_and_resolve_workdir() {
        let root = std::env::temp_dir().join("plangent-native-policy-root");
        let root_text = root.to_string_lossy().into_owned();
        let shell = descriptor(json!({
            "cwd": root_text,
            "tool_name": "Bash",
            "tool_use_id": "call_read",
            "tool_input": { "command": "Get-Content README.md" }
        }));
        assert_eq!(shell.tool_name, "Bash");
        assert_eq!(shell.tool_call_id.as_deref(), Some("call_read"));
        assert_eq!(shell.operations.len(), 1);
        assert_eq!(shell.operations[0].label, NativeToolLabel::Shell);
        assert!(shell.operations[0].redirect_commands);
        assert!(shell.operations[0].title.contains("Get-Content README.md"));

        let subdir = descriptor(json!({
            "cwd": root_text,
            "tool_name": "exec_command",
            "tool_input": { "workdir": "docs", "cmd": "Get-Content secret.txt" }
        }));
        assert_eq!(subdir.operations.len(), 1);
        let resolved = resolve_relative(&root_text, "docs");
        assert!(subdir.operations[0].tool_call["rawInput"]["command"]
            .as_str()
            .expect("command")
            .contains("Get-Content"));
        assert_eq!(resolved, root.join("docs").to_string_lossy());

        let nested = descriptor(json!({
            "cwd": root_text,
            "tool_name": "run_command",
            "tool_input": { "arguments": { "CommandLine": ["Get-Content", "README.md"] } }
        }));
        assert_eq!(
            nested.operations[0].tool_call["rawInput"]["command"],
            json!("Get-Content README.md")
        );
    }

    #[test]
    fn file_patch_and_stdin_tools_are_classified() {
        let root = std::env::temp_dir().join("repo");
        let root_text = root.to_string_lossy().into_owned();
        let read = descriptor(json!({
            "cwd": root_text,
            "tool_name": "Read",
            "tool_input": { "file_path": root.join("README.md").to_string_lossy(), "limit": 5 },
            "tool_use_id": "toolu_read"
        }));
        assert_eq!(read.operations[0].label, NativeToolLabel::Read);
        assert!(!read.operations[0].redirect_commands);
        assert_eq!(
            read.operations[0].tool_call["locations"][0]["path"],
            json!(root.join("README.md").to_string_lossy())
        );

        let edit = descriptor(json!({
            "cwd": root_text,
            "tool_name": "Edit",
            "tool_input": { "file_path": "README.md", "old_string": "a", "new_string": "b" }
        }));
        assert_eq!(edit.operations[0].label, NativeToolLabel::Write);
        assert_eq!(
            edit.operations[0].tool_call["locations"][0]["path"],
            json!(root.join("README.md").to_string_lossy())
        );

        let patch = descriptor(json!({
            "cwd": root_text,
            "tool_name": "apply_patch",
            "tool_input": {
                "input": "*** Begin Patch\n*** Add File: docs/notes.md\n+hello\n*** Update File: README.md\n@@\n-old\n+new\n*** End Patch"
            }
        }));
        assert_eq!(patch.operations.len(), 1);
        assert_eq!(patch.operations[0].label, NativeToolLabel::Write);
        assert_eq!(
            patch.operations[0].tool_call["locations"][0]["path"],
            json!(root.join("docs").join("notes.md").to_string_lossy())
        );
        assert_eq!(
            patch.operations[0].tool_call["locations"][1]["path"],
            json!(root.join("README.md").to_string_lossy())
        );

        let stdin = descriptor(json!({
            "cwd": root_text,
            "tool_name": "write_stdin",
            "tool_input": { "session_id": 1, "chars": "Get-Content README.md\n" }
        }));
        assert_eq!(stdin.operations[0].label, NativeToolLabel::Stdin);
        let poll = descriptor(json!({
            "cwd": root_text,
            "tool_name": "write_stdin",
            "tool_input": { "session_id": 1, "chars": "" }
        }));
        assert!(poll.error.is_none());
        assert!(poll.operations.is_empty());
    }

    #[test]
    fn harmless_and_unknown_tools_are_handled_safely() {
        let harmless = descriptor(json!({
            "cwd": "/tmp",
            "tool_name": "TodoWrite",
            "tool_input": { "todos": [] }
        }));
        assert!(harmless.error.is_none());
        assert!(harmless.operations.is_empty());

        let unknown_read = descriptor(json!({
            "cwd": "/tmp",
            "tool_name": "mcp__filesystem__read_file",
            "tool_input": { "arguments": { "path": "/tmp/README.md" } }
        }));
        assert_eq!(unknown_read.operations.len(), 1);
        assert_eq!(unknown_read.operations[0].label, NativeToolLabel::Read);

        let antigravity_edit = descriptor(json!({
            "hookEventName": "PreToolUse",
            "cwd": "/tmp",
            "toolCall": {
                "id": "toolu_edit",
                "name": "edit_file",
                "args": {
                    "Path": "/tmp/src/app.ts",
                    "Target": "/** Header */\nconst a = 1;",
                    "Replacement": "/** Header */\nconst a = 2;"
                }
            }
        }));
        assert_eq!(antigravity_edit.operations.len(), 1);
        assert_eq!(antigravity_edit.operations[0].label, NativeToolLabel::Write);
        assert_eq!(
            antigravity_edit.operations[0].tool_call["locations"][0]["path"],
            json!("/tmp/src/app.ts")
        );

        let no_tool = descriptor(json!({"cwd": "/tmp"}));
        assert!(no_tool.error.expect("error").contains("native tool"));
        let no_command = descriptor(json!({"tool_name": "Bash", "tool_input": {}}));
        assert!(no_command.error.expect("error").contains("native command"));
        let no_file = descriptor(json!({"tool_name": "Read", "tool_input": {}}));
        assert!(no_file.error.expect("error").contains("file"));
    }

    #[test]
    fn facade_wraps_raw_input_and_envelope_input() {
        let value = describe_native_tool("claude", "Read", &json!({"file_path": "/tmp/a.txt"}));
        assert_eq!(value["toolName"], json!("Read"));
        assert_eq!(value["operations"][0]["label"], json!("read"));
        assert_eq!(
            value["operations"][0]["toolCall"]["toolCallId"],
            json!("native-tool")
        );

        let envelope = describe_native_tool(
            "codex",
            "",
            &json!({"tool_name": "Bash", "cwd": "/tmp", "tool_input": {"command": "pwd"}}),
        );
        assert_eq!(envelope["operations"][0]["label"], json!("shell"));
        assert_eq!(envelope["operations"][0]["redirectCommands"], json!(true));
    }
}
