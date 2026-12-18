//! Discovery of mise (formerly rtx) tasks from config files, `conf.d`
//! fragments and executable file tasks.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use icu_collator::{CollatorBorrowed, CollatorPreferences};
use icu_locale_core::Locale;
use regex::Regex;

use super::util::{is_directory, is_file, quote_arg, read_text, CommandDraft, DirectoryContext};

/// Config files in the same directory, lowest precedence first.
const CONFIG_FILES: [&str; 9] = [
    ".config/mise/config.toml",
    ".config/mise/mise.toml",
    ".config/mise.toml",
    ".mise/config.toml",
    "mise/config.toml",
    "mise.toml",
    ".mise.toml",
    "mise.local.toml",
    ".mise.local.toml",
];

/// Directories mise reads file tasks from, in its default order.
const TASK_DIRS: [&str; 5] = [
    "mise-tasks",
    ".mise-tasks",
    ".mise/tasks",
    ".config/mise/tasks",
    "mise/tasks",
];

const CONF_D_DIRS: [&str; 3] = [".config/mise/conf.d", "mise/conf.d", ".mise/conf.d"];

#[cfg(windows)]
const WINDOWS_TASK_EXTENSIONS: [&str; 5] = [".cmd", ".bat", ".ps1", ".exe", ".com"];

const SCRIPT_EXTENSIONS: &[&str] = &[
    ".sh", ".bash", ".zsh", ".fish", ".ksh", ".py", ".js", ".mjs", ".cjs", ".ts", ".mts", ".cts",
    ".rb", ".pl", ".php", ".lua", ".ps1", ".cmd", ".bat", ".exe", ".com", ".go",
];

static MISE_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:#|//|--|::)\s*(?:\[MISE\]|MISE)\s+(.+)$").expect("valid regex")
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MiseMode {
    Config,
    TaskFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MiseTask {
    name: String,
    description: Option<String>,
    hide: Option<bool>,
}

/// Task map preserving insertion order (first appearance wins position).
#[derive(Default)]
struct TaskStore {
    tasks: Vec<MiseTask>,
    index: HashMap<String, usize>,
}

impl TaskStore {
    fn new() -> Self {
        Self::default()
    }

    fn ensure(&mut self, name: &str) -> &mut MiseTask {
        if let Some(&index) = self.index.get(name) {
            return &mut self.tasks[index];
        }
        let index = self.tasks.len();
        self.tasks.push(MiseTask {
            name: name.to_string(),
            description: None,
            hide: None,
        });
        self.index.insert(name.to_string(), index);
        &mut self.tasks[index]
    }

    fn merge_task(&mut self, source: MiseTask) {
        if let Some(&index) = self.index.get(&source.name) {
            let current = &mut self.tasks[index];
            if source.description.is_some() {
                current.description = source.description;
            }
            if source.hide.is_some() {
                current.hide = source.hide;
            }
            return;
        }
        let index = self.tasks.len();
        self.index.insert(source.name.clone(), index);
        self.tasks.push(source);
    }
}

fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

/// Splits a TOML dotted key (`tasks."build:prod"`) into unquoted segments.
fn split_key(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut parts = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        if chars[i] == '"' || chars[i] == '\'' {
            let quote = chars[i];
            i += 1;
            let mut value = String::new();
            while i < chars.len() {
                let character = chars[i];
                if quote == '"' && character == '\\' && i + 1 < chars.len() {
                    let next = chars[i + 1];
                    value.push(match next {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => other,
                    });
                    i += 2;
                    continue;
                }
                if character == quote {
                    i += 1;
                    break;
                }
                value.push(character);
                i += 1;
            }
            parts.push(value);
        } else {
            let start = i;
            while i < chars.len() && chars[i] != '.' && chars[i] != ' ' && chars[i] != '\t' {
                i += 1;
            }
            let value: String = chars[start..i].iter().collect();
            if !value.is_empty() {
                parts.push(value);
            }
        }
        while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
            i += 1;
        }
        if i < chars.len() && chars[i] == '.' {
            i += 1;
        }
    }
    parts
}

/// Removes a TOML comment outside quoted strings.
fn strip_comment(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut quote: Option<char> = None;
    let mut i = 0usize;
    while i < chars.len() {
        let character = chars[i];
        if let Some(active) = quote {
            if active == '"' && character == '\\' {
                i += 2;
                continue;
            }
            if character == active {
                quote = None;
            }
            i += 1;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character == '#' {
            return chars[..i].iter().collect();
        }
        i += 1;
    }
    value.to_string()
}

fn parse_header(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut quote: Option<char> = None;
    let mut close: Option<usize> = None;
    let mut i = 1usize;
    while i < chars.len() {
        let character = chars[i];
        if let Some(active) = quote {
            if active == '"' && character == '\\' {
                i += 2;
                continue;
            }
            if character == active {
                quote = None;
            }
            i += 1;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character == ']' {
            close = Some(i);
            break;
        }
        i += 1;
    }
    let close = close?;
    let inner: String = chars[1..close].iter().collect();
    Some(split_key(&inner))
}

fn split_assignment(line: &str) -> Option<(String, String)> {
    let chars: Vec<char> = line.chars().collect();
    let mut quote: Option<char> = None;
    let mut i = 0usize;
    while i < chars.len() {
        let character = chars[i];
        if let Some(active) = quote {
            if active == '"' && character == '\\' {
                i += 2;
                continue;
            }
            if character == active {
                quote = None;
            }
            i += 1;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character == '=' {
            let key: String = chars[..i].iter().collect();
            let value: String = chars[i + 1..].iter().collect();
            return Some((
                key.trim().to_string(),
                strip_comment(&value).trim().to_string(),
            ));
        }
        i += 1;
    }
    None
}

fn parse_toml_string(raw: &str) -> Option<String> {
    let value = raw.trim();
    for quote in ["\"\"\"", "'''"] {
        if let Some(rest) = value.strip_prefix(quote) {
            let end = rest.find(quote)?;
            return Some(rest[..end].trim().to_string());
        }
    }
    if let Some(rest) = value.strip_prefix('"') {
        let chars: Vec<char> = rest.chars().collect();
        let mut end = 0usize;
        let mut found = false;
        while end < chars.len() {
            if chars[end] == '\\' {
                end += 2;
                continue;
            }
            if chars[end] == '"' {
                found = true;
                break;
            }
            end += 1;
        }
        if !found {
            return None;
        }
        let inner: String = chars[..end].iter().collect();
        let literal = format!("\"{inner}\"");
        return match serde_json::from_str::<String>(&literal) {
            Ok(parsed) => Some(parsed),
            Err(_) => Some(inner),
        };
    }
    if let Some(rest) = value.strip_prefix('\'') {
        let end = rest.find('\'')?;
        return Some(rest[..end].to_string());
    }
    None
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn apply_field(task: &mut MiseTask, keys: &[String], raw: &str) {
    if keys.len() != 1 {
        return;
    }
    match keys[0].as_str() {
        "description" => {
            if let Some(description) = parse_toml_string(raw).filter(|value| !value.is_empty()) {
                task.description = Some(description);
            }
        }
        "hide" => {
            if let Some(hide) = parse_bool(raw) {
                task.hide = Some(hide);
            }
        }
        _ => {}
    }
}

/// Reads `description`/`hide` from an inline table (`{ run = "x", description = "y" }`).
fn apply_inline_table(task: &mut MiseTask, raw: &str) {
    let value = raw.trim();
    let chars: Vec<char> = value.chars().collect();
    if chars.len() < 2 || chars[0] != '{' || chars[chars.len() - 1] != '}' {
        return;
    }
    let inner = &chars[1..chars.len() - 1];
    let mut quote: Option<char> = None;
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut fields: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < inner.len() {
        let character = inner[i];
        if let Some(active) = quote {
            if active == '"' && character == '\\' {
                i += 2;
                continue;
            }
            if character == active {
                quote = None;
            }
            i += 1;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character == '{' || character == '[' {
            depth += 1;
        } else if character == '}' || character == ']' {
            depth -= 1;
        } else if character == ',' && depth == 0 {
            fields.push(inner[start..i].iter().collect());
            start = i + 1;
        }
        i += 1;
    }
    fields.push(inner[start..].iter().collect());
    for field in fields {
        let field = field.trim();
        if let Some((key, raw_value)) = split_assignment(field) {
            apply_field(task, &split_key(&key), &raw_value);
        }
    }
}

fn parse_mise_toml(text: &str, mode: MiseMode) -> Vec<MiseTask> {
    let mut tasks = TaskStore::new();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut table: Vec<String> = Vec::new();
    for line in split_lines(text) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(header) = parse_header(line) {
            table = header;
            match mode {
                MiseMode::Config => {
                    if table.first().map(String::as_str) == Some("tasks") && table.len() == 2 {
                        let name = table[1].clone();
                        tasks.ensure(&name);
                    }
                }
                MiseMode::TaskFile => {
                    if !table.is_empty() {
                        let name = table[0].clone();
                        tasks.ensure(&name);
                    }
                }
            }
            continue;
        }
        let Some((key_raw, raw_value)) = split_assignment(line) else {
            continue;
        };
        let keys = split_key(&key_raw);
        if keys.is_empty() {
            continue;
        }
        match mode {
            MiseMode::Config => {
                if table.first().map(String::as_str) != Some("tasks") {
                    continue;
                }
                if table.len() == 1 {
                    let name = keys.join(".");
                    if name.is_empty() {
                        continue;
                    }
                    let task = tasks.ensure(&name);
                    if raw_value.starts_with('{') {
                        apply_inline_table(task, &raw_value);
                    }
                } else if table.len() == 2 {
                    let name = table[1].clone();
                    let task = tasks.ensure(&name);
                    apply_field(task, &keys, &raw_value);
                }
            }
            MiseMode::TaskFile => {
                if table.is_empty() {
                    let Some(name) = keys.first() else {
                        continue;
                    };
                    if name.is_empty() {
                        continue;
                    }
                    let name = name.clone();
                    let task = tasks.ensure(&name);
                    if raw_value.starts_with('{') {
                        apply_inline_table(task, &raw_value);
                    }
                } else if table.len() == 1 {
                    let name = table[0].clone();
                    let task = tasks.ensure(&name);
                    apply_field(task, &keys, &raw_value);
                }
            }
        }
    }
    tasks.tasks
}

fn discover_task_directory(
    directory: &Path,
    relative_parts: &[String],
    tasks: &mut TaskStore,
    collator: &CollatorBorrowed<'_>,
) {
    let Ok(read_dir) = fs::read_dir(directory) else {
        return;
    };
    let mut entries: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for entry in read_dir.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, entry.path(), file_type));
    }
    entries.sort_by(|a, b| collator.compare(&a.0, &b.0));
    for (name, full_path, file_type) in entries {
        if name.starts_with('.') {
            continue;
        }
        if file_type.is_dir() {
            if relative_parts.len() < 6 {
                let mut next_parts = relative_parts.to_vec();
                next_parts.push(name);
                discover_task_directory(&full_path, &next_parts, tasks, collator);
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        if name.to_lowercase().ends_with(".toml") {
            let Some(text) = read_text(&full_path) else {
                continue;
            };
            for task in parse_mise_toml(&text, MiseMode::TaskFile) {
                tasks.merge_task(task);
            }
            continue;
        }
        let mut next_parts = relative_parts.to_vec();
        next_parts.push(name);
        if let Some(file_task) = read_file_task(&full_path, &next_parts) {
            tasks.merge_task(file_task);
        }
    }
}

fn extension_of(filename: &str) -> String {
    match filename.rfind('.') {
        Some(index) if index > 0 => filename[index..].to_lowercase(),
        _ => String::new(),
    }
}

#[cfg(windows)]
fn platform_executable(_file: &fs::File, extension: &str, text: &str) -> bool {
    WINDOWS_TASK_EXTENSIONS.contains(&extension) || text.starts_with("#!")
}

#[cfg(unix)]
fn platform_executable(file: &fs::File, _extension: &str, _text: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.metadata()
        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(any(unix, windows)))]
fn platform_executable(_file: &fs::File, _extension: &str, _text: &str) -> bool {
    false
}

fn read_file_task(full_path: &Path, relative_parts: &[String]) -> Option<MiseTask> {
    let file = fs::File::open(full_path).ok()?;
    let mut head = Vec::new();
    (&file).take(8192).read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head).into_owned();
    let filename = relative_parts.last()?;
    let extension = extension_of(filename);
    if !platform_executable(&file, &extension, &text) {
        return None;
    }

    let mut parts = relative_parts.to_vec();
    let mut filename = parts.pop()?;
    if SCRIPT_EXTENSIONS.contains(&extension.as_str()) {
        let keep = filename.len().saturating_sub(extension.len());
        filename.truncate(keep);
    }
    if filename == "_default" {
        let parent = parts.pop()?;
        filename = parent;
    }
    parts.push(filename);
    let name = parts.join(":");
    let mut task = MiseTask {
        name,
        description: None,
        hide: None,
    };
    for line in split_lines(&text) {
        let Some(captures) = MISE_HEADER.captures(line) else {
            continue;
        };
        let Some(matched) = captures.get(1) else {
            continue;
        };
        let Some((key_raw, raw_value)) = split_assignment(matched.as_str()) else {
            continue;
        };
        apply_field(&mut task, &split_key(&key_raw), &raw_value);
    }
    Some(task)
}

fn parse_config_file(dir: &Path, relative: &str, tasks: &mut TaskStore) {
    let path = dir.join(relative);
    if !is_file(&path) {
        return;
    }
    let Some(text) = read_text(&path) else {
        return;
    };
    for task in parse_mise_toml(&text, MiseMode::Config) {
        tasks.merge_task(task);
    }
}

fn collect_config_tasks(dir: &Path, tasks: &mut TaskStore) {
    for conf_dir in CONF_D_DIRS {
        let Ok(read_dir) = fs::read_dir(dir.join(conf_dir)) else {
            continue;
        };
        let mut names: Vec<String> = Vec::new();
        for entry in read_dir.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".toml") && !name.starts_with('.') {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            parse_config_file(dir, &format!("{conf_dir}/{name}"), tasks);
        }
    }
    for relative in CONFIG_FILES {
        parse_config_file(dir, relative, tasks);
    }
}

/// Discovers `mise run <task>` entries in one scanned project directory.
pub(crate) fn discover_mise(ctx: &DirectoryContext, locale: Option<&str>) -> Vec<CommandDraft> {
    let preferences = locale
        .and_then(|value| Locale::try_from_str(value).ok())
        .map(CollatorPreferences::from)
        .unwrap_or_default();
    let collator =
        CollatorBorrowed::try_new(preferences, Default::default()).unwrap_or_else(|_| {
            CollatorBorrowed::try_new(Default::default(), Default::default())
                .expect("root collator")
        });
    let mut tasks = TaskStore::new();
    for task_dir in TASK_DIRS {
        let directory = ctx.dir.join(task_dir);
        if is_directory(&directory) {
            discover_task_directory(&directory, &[], &mut tasks, &collator);
        }
    }
    collect_config_tasks(&ctx.dir, &mut tasks);
    tasks
        .tasks
        .iter()
        .filter(|task| !task.hide.unwrap_or(false) && !task.name.trim().is_empty())
        .map(|task| CommandDraft {
            key: task.name.clone(),
            provider: "mise".to_string(),
            name: task.name.clone(),
            command: format!("mise run {}", quote_arg(&task.name)),
            description: task.description.clone().filter(|value| !value.is_empty()),
            cwd: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexSet;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    fn discover_mise(ctx: &DirectoryContext) -> Vec<CommandDraft> {
        super::discover_mise(ctx, Some("en-US"))
    }

    fn context(root: &Path) -> DirectoryContext {
        let mut files = IndexSet::new();
        let mut dirs = BTreeSet::new();
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                if file_type.is_file() {
                    files.insert(name);
                } else if file_type.is_dir() {
                    dirs.insert(name);
                }
            }
        }
        DirectoryContext {
            root: root.to_path_buf(),
            dir: root.to_path_buf(),
            rel: String::new(),
            files,
            dirs,
        }
    }

    fn keys(drafts: &[CommandDraft]) -> Vec<&str> {
        drafts.iter().map(|draft| draft.key.as_str()).collect()
    }

    fn find<'a>(drafts: &'a [CommandDraft], key: &str) -> Option<&'a CommandDraft> {
        drafts.iter().find(|draft| draft.key == key)
    }

    fn task_names(tasks: &[MiseTask]) -> Vec<&str> {
        tasks.iter().map(|task| task.name.as_str()).collect()
    }

    fn task<'a>(tasks: &'a [MiseTask], name: &str) -> &'a MiseTask {
        tasks
            .iter()
            .find(|task| task.name == name)
            .unwrap_or_else(|| panic!("missing task {name}"))
    }

    fn make_executable(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(path, permissions).unwrap();
        }
        #[cfg(not(unix))]
        {
            let _ = path;
        }
    }

    fn write_file_task(path: &Path, contents: &str) {
        write_file_task_bytes(path, contents.as_bytes());
    }

    fn write_file_task_bytes(path: &Path, contents: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
        make_executable(path);
    }

    #[test]
    fn parses_config_tasks_tables_quoted_keys_inline_tables_comments_and_bom() {
        let text = "\u{feff}min_version = \"2025.1.0\"\n# comment\n[tasks]\nhello = \"echo hello\" # trailing comment\ninline = { run = \"echo inline\", description = \"Inline task\", hide = false }\n\"quoted task\" = { run = \"echo quoted\", description = \"With \\\"quote\\\"\" }\nhash = { run = \"echo hash\", description = \"Hash # inside\" }\n[tasks.dev]\ndescription = \"Start dev server\" # comment\nrun = \"npm run dev\"\n[tasks.\"build:prod\"]\ndescription = 'Single quoted desc'\nhide = true\n[tasks.check]\nrun = [\"echo a\", \"echo b\"]\n[tasks.multiline]\ndescription = \"\"\"Line one\"\"\"\n";
        let tasks = parse_mise_toml(text, MiseMode::Config);
        assert_eq!(
            task_names(&tasks),
            vec![
                "hello",
                "inline",
                "quoted task",
                "hash",
                "dev",
                "build:prod",
                "check",
                "multiline"
            ]
        );
        assert_eq!(task(&tasks, "hello").description, None);
        assert_eq!(task(&tasks, "hello").hide, None);
        assert_eq!(
            task(&tasks, "inline").description.as_deref(),
            Some("Inline task")
        );
        assert_eq!(task(&tasks, "inline").hide, Some(false));
        assert_eq!(
            task(&tasks, "quoted task").description.as_deref(),
            Some("With \"quote\"")
        );
        assert_eq!(
            task(&tasks, "hash").description.as_deref(),
            Some("Hash # inside")
        );
        assert_eq!(
            task(&tasks, "dev").description.as_deref(),
            Some("Start dev server")
        );
        assert_eq!(
            task(&tasks, "build:prod").description.as_deref(),
            Some("Single quoted desc")
        );
        assert_eq!(task(&tasks, "build:prod").hide, Some(true));
        assert_eq!(task(&tasks, "check").description, None);
        assert_eq!(
            task(&tasks, "multiline").description.as_deref(),
            Some("Line one")
        );
    }

    #[test]
    fn parses_task_file_mode_with_headers_and_root_inline_tasks() {
        let text = "[db]\ndescription = \"Database\"\nhide = false\n\n[deploy]\nhide = true\ndescription = 'Deploy'\n";
        let tasks = parse_mise_toml(text, MiseMode::TaskFile);
        assert_eq!(task_names(&tasks), vec!["db", "deploy"]);
        assert_eq!(task(&tasks, "db").description.as_deref(), Some("Database"));
        assert_eq!(task(&tasks, "db").hide, Some(false));
        assert_eq!(
            task(&tasks, "deploy").description.as_deref(),
            Some("Deploy")
        );
        assert_eq!(task(&tasks, "deploy").hide, Some(true));

        let inline = parse_mise_toml(
            "local = { run = \"echo\", description = \"Root inline\" }\n",
            MiseMode::TaskFile,
        );
        assert_eq!(task_names(&inline), vec!["local"]);
        assert_eq!(
            task(&inline, "local").description.as_deref(),
            Some("Root inline")
        );
    }

    #[test]
    fn merges_config_sources_by_precedence_and_skips_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("mise.toml"),
            "[tasks.dev]\ndescription = \"Base dev\"\nrun = \"echo\"\n\n[tasks.hidden]\ndescription = \"Hidden\"\nhide = true\n\n[tasks.config-wins]\ndescription = \"Config wins\"\n\n[tasks.order-b]\ndescription = \"B\"\n\n[tasks.order-a]\ndescription = \"A\"\n\n[tasks.unhide]\nhide = true\n",
        )
        .unwrap();
        fs::write(
            root.join("mise.local.toml"),
            "[tasks.dev]\ndescription = \"Local dev\"\n\n[tasks.local-task]\ndescription = \"Local\"\n\n[tasks.unhide]\nhide = false\n",
        )
        .unwrap();
        let conf_dir = root.join(".config").join("mise").join("conf.d");
        fs::create_dir_all(&conf_dir).unwrap();
        fs::write(
            conf_dir.join("10-early.toml"),
            "[tasks.dev]\ndescription = \"Conf early\"\n\n[tasks.conf-order]\ndescription = \"Early\"\n\n[tasks.config-wins]\ndescription = \"Conf wins\"\n\n[tasks.conf-hidden]\nhide = true\n",
        )
        .unwrap();
        fs::write(
            conf_dir.join("20-late.toml"),
            "[tasks.dev]\ndescription = \"Conf late\"\n\n[tasks.conf-order]\ndescription = \"Late\"\n\n[tasks.conf-hidden]\nhide = false\n",
        )
        .unwrap();
        fs::write(
            conf_dir.join(".secret.toml"),
            "[tasks.sneaky]\ndescription = \"No\"\n",
        )
        .unwrap();
        fs::write(conf_dir.join("notes.txt"), "[tasks.notes]\n").unwrap();
        fs::write(
            root.join(".mise.local.toml"),
            "[tasks.dev]\ndescription = \"Top local dev\"\n\n[tasks.hidden]\nhide = true\n",
        )
        .unwrap();

        let drafts = discover_mise(&context(root));
        assert_eq!(
            keys(&drafts),
            vec![
                "dev",
                "conf-order",
                "config-wins",
                "conf-hidden",
                "order-b",
                "order-a",
                "unhide",
                "local-task"
            ]
        );
        assert_eq!(
            find(&drafts, "dev").unwrap().description.as_deref(),
            Some("Top local dev")
        );
        assert_eq!(
            find(&drafts, "conf-order").unwrap().description.as_deref(),
            Some("Late")
        );
        assert_eq!(
            find(&drafts, "config-wins").unwrap().description.as_deref(),
            Some("Config wins")
        );
        assert_eq!(
            find(&drafts, "local-task").unwrap().description.as_deref(),
            Some("Local")
        );
        assert!(find(&drafts, "hidden").is_none());
        assert!(find(&drafts, "conf-hidden").is_some());
        assert!(find(&drafts, "sneaky").is_none());
        assert!(find(&drafts, "notes").is_none());
        assert!(find(&drafts, "unhide").is_some());
        assert!(drafts
            .iter()
            .all(|draft| draft.provider == "mise" && draft.cwd.is_none()));
    }

    #[test]
    fn preserves_insertion_order_and_deterministic_directory_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file_task(
            &root.join("mise-tasks").join("file-b.sh"),
            "#!/bin/sh\necho b\n",
        );
        write_file_task(
            &root.join("mise-tasks").join("file-a.sh"),
            "#!/bin/sh\necho a\n",
        );
        write_file_task(
            &root.join("mise-tasks").join(".secret.sh"),
            "#!/bin/sh\necho secret\n",
        );
        fs::write(
            root.join("mise.toml"),
            "[tasks.file-a]\ndescription = \"Override\"\n\n[tasks.config-b]\ndescription = \"B\"\n\n[tasks.config-a]\ndescription = \"A\"\n",
        )
        .unwrap();

        let drafts = discover_mise(&context(root));
        assert_eq!(
            keys(&drafts),
            vec!["file-a", "file-b", "config-b", "config-a"]
        );
        assert_eq!(
            find(&drafts, "file-a").unwrap().description.as_deref(),
            Some("Override")
        );
    }

    #[test]
    fn discovers_file_tasks_with_mise_headers_and_default_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file_task(
            &root.join("mise-tasks/db/migrate.sh"),
            "#!/usr/bin/env bash\n#MISE description=\"Migrate database\"\necho migrate\n",
        );
        write_file_task(
            &root.join("mise-tasks/db/_default.sh"),
            "#!/usr/bin/env bash\n#MISE description=\"Default db\"\necho db\n",
        );
        write_file_task(
            &root.join("mise-tasks/a/db/_default.sh"),
            "#!/usr/bin/env bash\necho nested\n",
        );
        write_file_task(
            &root.join("mise-tasks/_default.sh"),
            "#!/usr/bin/env bash\necho root default\n",
        );
        write_file_task(
            &root.join("mise-tasks/slash.sh"),
            "#!/bin/sh\n//MISE description=\"Slash desc\"\n",
        );
        write_file_task(
            &root.join("mise-tasks/dashes.sh"),
            "#!/bin/sh\n--MISE description='Dash desc'\n",
        );
        write_file_task(
            &root.join("mise-tasks/colons.sh"),
            "#!/bin/sh\n::MISE description=\"Colon desc\"\n",
        );
        write_file_task(
            &root.join("mise-tasks/hidden.sh"),
            "#!/bin/sh\n#MISE hide=true\n",
        );
        write_file_task(
            &root.join(".mise-tasks/other.sh"),
            "#!/bin/sh\n#MISE description=\"Other dir\"\n",
        );
        write_file_task(
            &root.join("mise-tasks/.hidden-script.sh"),
            "#!/bin/sh\necho hidden\n",
        );
        write_file_task(
            &root.join("mise-tasks/.hidden-dir/task.sh"),
            "#!/bin/sh\necho hidden\n",
        );
        fs::write(root.join("mise-tasks/noexec.sh"), "echo noexec\n").unwrap();

        let drafts = discover_mise(&context(root));
        let migrate = find(&drafts, "db:migrate").unwrap();
        assert_eq!(migrate.name, "db:migrate");
        assert_eq!(migrate.command, "mise run db:migrate");
        assert_eq!(migrate.description.as_deref(), Some("Migrate database"));
        assert_eq!(migrate.provider, "mise");
        assert_eq!(migrate.cwd, None);
        assert_eq!(
            find(&drafts, "db").unwrap().description.as_deref(),
            Some("Default db")
        );
        assert!(find(&drafts, "a:db").is_some());
        assert_eq!(
            find(&drafts, "slash").unwrap().description.as_deref(),
            Some("Slash desc")
        );
        assert_eq!(
            find(&drafts, "dashes").unwrap().description.as_deref(),
            Some("Dash desc")
        );
        assert_eq!(
            find(&drafts, "colons").unwrap().description.as_deref(),
            Some("Colon desc")
        );
        assert_eq!(
            find(&drafts, "other").unwrap().description.as_deref(),
            Some("Other dir")
        );
        assert!(find(&drafts, "hidden").is_none());
        assert!(find(&drafts, "noexec").is_none());
        assert!(drafts.iter().all(|draft| draft.name != "_default"));
        assert!(find(&drafts, ".hidden-script").is_none());
        assert!(find(&drafts, ".hidden-dir:task").is_none());
    }

    #[test]
    fn later_file_in_locale_order_can_hide_an_earlier_task() {
        let dir = tempfile::tempdir().unwrap();
        let task_dir = dir.path().join("mise-tasks");
        fs::create_dir(&task_dir).unwrap();
        fs::write(task_dir.join("a.toml"), "[duplicate]\nhide = false\n").unwrap();
        fs::write(
            task_dir.join("Z.toml"),
            "[duplicate]\nhide = true\n\n[visible]\ndescription = 'Visible'\n",
        )
        .unwrap();

        let drafts = discover_mise(&context(dir.path()));
        assert_eq!(keys(&drafts), vec!["visible"]);
    }

    #[test]
    fn discovers_toml_files_inside_task_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let task_dir = root.join("mise-tasks");
        fs::create_dir_all(&task_dir).unwrap();
        fs::write(
            task_dir.join("deploy.toml"),
            "[deploy]\ndescription = \"Deploy task\"\nhide = false\n",
        )
        .unwrap();
        fs::write(
            task_dir.join("root.toml"),
            "local = { run = \"echo\", description = \"Root inline\" }\n",
        )
        .unwrap();
        fs::write(
            task_dir.join(".secret.toml"),
            "[secret]\ndescription = \"No\"\n",
        )
        .unwrap();

        let drafts = discover_mise(&context(root));
        assert_eq!(
            find(&drafts, "deploy").unwrap().description.as_deref(),
            Some("Deploy task")
        );
        assert_eq!(
            find(&drafts, "local").unwrap().description.as_deref(),
            Some("Root inline")
        );
        assert!(find(&drafts, "secret").is_none());
    }

    #[test]
    fn enforces_task_directory_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file_task(
            &root.join("mise-tasks/l1/l2/l3/l4/l5/l6/task.sh"),
            "#!/bin/sh\necho ok\n",
        );
        write_file_task(
            &root.join("mise-tasks/l1/l2/l3/l4/l5/l6/l7/deep.sh"),
            "#!/bin/sh\necho deep\n",
        );

        let drafts = discover_mise(&context(root));
        assert!(find(&drafts, "l1:l2:l3:l4:l5:l6:task").is_some());
        assert!(drafts.iter().all(|draft| !draft.key.contains("deep")));
    }

    #[test]
    fn quotes_task_names_with_special_characters() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("mise.toml"),
            "[tasks]\nplain = \"echo plain\"\n\"build:prod\" = \"echo build\"\n\"with space\" = { run = \"echo space\", description = \"Spaced\" }\n\"quote\\\"name\" = { run = \"echo quote\" }\n\"привет\" = { run = \"echo hi\" }\n",
        )
        .unwrap();

        let drafts = discover_mise(&context(root));
        assert_eq!(find(&drafts, "plain").unwrap().command, "mise run plain");
        assert_eq!(
            find(&drafts, "build:prod").unwrap().command,
            "mise run build:prod"
        );
        assert_eq!(
            find(&drafts, "with space").unwrap().command,
            "mise run \"with space\""
        );
        assert_eq!(
            find(&drafts, "quote\"name").unwrap().command,
            r#"mise run "quote\"name""#
        );
        assert_eq!(
            find(&drafts, "привет").unwrap().command,
            "mise run \"привет\""
        );
    }

    #[test]
    fn skips_broken_config_and_binary_file_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("mise.toml"),
            "[tasks]\n= { description = }\n[tasks.good]\ndescription = \"Good\"\nhide = maybe\n",
        )
        .unwrap();
        fs::write(
            root.join("mise.local.toml"),
            "[tasks.broken\ndescription = \"Never\"\n= \"x\"\n",
        )
        .unwrap();
        fs::create_dir(root.join(".mise.local.toml")).unwrap();

        let mut boundary = b"#!/bin/sh\n#MISE description=\"Boundary\"\n".to_vec();
        let filler = 8192usize - boundary.len() - 1;
        boundary.extend(std::iter::repeat_n(b'a', filler));
        boundary.extend_from_slice("😀".as_bytes());
        write_file_task_bytes(&root.join("mise-tasks/boundary.sh"), &boundary);

        let mut lossy = b"#!/bin/sh\n#MISE description=\"Lossy ".to_vec();
        lossy.push(0xff);
        lossy.extend_from_slice(b"\"\n");
        write_file_task_bytes(&root.join("mise-tasks/lossy.sh"), &lossy);

        let drafts = discover_mise(&context(root));
        let good = find(&drafts, "good").unwrap();
        assert_eq!(good.description.as_deref(), Some("Good"));
        let boundary_draft = find(&drafts, "boundary").unwrap();
        assert_eq!(boundary_draft.description.as_deref(), Some("Boundary"));
        let lossy_draft = find(&drafts, "lossy").unwrap();
        assert_eq!(lossy_draft.description.as_deref(), Some("Lossy \u{fffd}"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_file_tasks_use_extensions_or_shebang() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("mise-tasks")).unwrap();
        fs::write(root.join("mise-tasks/native.cmd"), "echo native\n").unwrap();
        fs::write(root.join("mise-tasks/script.sh"), "echo script\n").unwrap();
        fs::write(root.join("mise-tasks/launcher.unknown"), "#!custom\n").unwrap();

        let drafts = discover_mise(&context(root));
        assert!(find(&drafts, "native").is_some());
        assert!(find(&drafts, "script").is_none());
        assert!(find(&drafts, "launcher.unknown").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn unix_file_tasks_require_execute_bit() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("mise-tasks")).unwrap();
        let executable = root.join("mise-tasks/exec.sh");
        fs::write(&executable, "echo exec\n").unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&executable, permissions).unwrap();
        let plain = root.join("mise-tasks/plain.sh");
        fs::write(&plain, "echo plain\n").unwrap();
        let mut permissions = fs::metadata(&plain).unwrap().permissions();
        permissions.set_mode(0o644);
        fs::set_permissions(&plain, permissions).unwrap();

        let drafts = discover_mise(&context(root));
        assert!(find(&drafts, "exec").is_some());
        assert!(find(&drafts, "plain").is_none());
    }
}
