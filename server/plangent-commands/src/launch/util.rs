//! Shared helpers for project launch-command discovery: argument quoting,
//! labels, ranking, best-effort filesystem reads and JS-compatible ordering.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use indexmap::IndexSet;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// One project directory scanned for launch-command manifests.
#[derive(Debug, Clone)]
pub(crate) struct DirectoryContext {
    pub(crate) root: PathBuf,
    pub(crate) dir: PathBuf,
    pub(crate) rel: String,
    // The .NET provider uses the first matching file in directory read order.
    pub(crate) files: IndexSet<String>,
    pub(crate) dirs: BTreeSet<String>,
}

/// A provider result before the orchestrator assigns its id, label and cwd.
#[derive(Debug, Clone)]
pub(crate) struct CommandDraft {
    pub(crate) key: String,
    pub(crate) provider: String,
    pub(crate) name: String,
    pub(crate) command: String,
    pub(crate) description: Option<String>,
    pub(crate) cwd: Option<String>,
}

/// Quotes an argument for the user's shell; plain names stay untouched.
pub(crate) fn quote_arg(value: &str) -> String {
    let plain = !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'_' | b'.' | b'/' | b':' | b'@' | b'%' | b'+' | b'=' | b',' | b'-'
                )
        });
    if plain {
        value.to_string()
    } else {
        serde_json::to_string(value).expect("string serialization cannot fail")
    }
}

/// Label inside a nested project directory: `client: dev`.
pub(crate) fn label_for(rel_dir: &str, name: &str) -> String {
    if rel_dir.is_empty() {
        name.to_string()
    } else {
        format!("{rel_dir}: {name}")
    }
}

/// Rank common development commands first; ties keep provider/file order.
pub(crate) fn command_rank(name: &str, command: &str) -> u32 {
    let text = format!("{name} {command}").to_lowercase();
    if contains_any_word(&text, &["dev", "start", "serve", "server", "run", "watch"]) {
        return 0;
    }
    if contains_any_word(&text, &["test", "check", "spec", "verify"]) {
        return 20;
    }
    if contains_any_word(&text, &["build", "compile", "package", "bundle"]) {
        return 30;
    }
    if contains_any_word(&text, &["lint", "format", "fmt", "typecheck", "clippy"]) {
        return 40;
    }
    50
}

fn contains_any_word(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| contains_word(text, word))
}

fn contains_word(text: &str, word: &str) -> bool {
    let haystack = text.as_bytes();
    let needle = word.as_bytes();
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    for start in 0..=haystack.len() - needle.len() {
        if &haystack[start..start + needle.len()] != needle {
            continue;
        }
        let before_ok = start == 0 || !is_js_word_byte(haystack[start - 1]);
        let end = start + needle.len();
        let after_ok = end == haystack.len() || !is_js_word_byte(haystack[end]);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

fn is_js_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Reads a text file, replacing invalid UTF-8 like Node's UTF-8 decoder.
pub(crate) fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads and parses JSON, stripping a leading UTF-8 BOM.
pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let text = read_text(path)?;
    let cleaned = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(cleaned).ok()
}

/// Returns whether `path` points to an existing file.
pub(crate) fn is_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
}

/// Returns whether `path` points to an existing directory.
pub(crate) fn is_directory(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
}

/// Truncates `value` to at most `max_units` UTF-16 code units without
/// splitting a surrogate pair, matching JS `slice(0, max_units)` boundaries
/// for valid strings.
pub(crate) fn truncate_utf16(value: &str, max_units: usize) -> String {
    let mut result = String::new();
    let mut used_units = 0usize;
    for ch in value.chars() {
        let units = ch.len_utf16();
        if used_units + units > max_units {
            break;
        }
        used_units += units;
        result.push(ch);
    }
    result
}

/// Orders JSON object entries by JS `Object.entries` rules: canonical array
/// indices first in numeric order, then remaining keys in insertion order.
pub(crate) fn js_object_entries_order(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indices: Vec<(u32, &String, &Value)> = Vec::new();
    let mut others: Vec<(&String, &Value)> = Vec::new();
    for (key, value) in map {
        if let Some(index) = array_index(key) {
            indices.push((index, key, value));
        } else {
            others.push((key, value));
        }
    }
    indices.sort_by_key(|(index, _, _)| *index);
    indices
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(others)
        .collect()
}

fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    let value: u64 = key.parse().ok()?;
    (value < u64::from(u32::MAX)).then_some(value as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn quote_arg_keeps_plain_names_and_json_quotes_others() {
        assert_eq!(quote_arg("dev"), "dev");
        assert_eq!(quote_arg("build:test"), "build:test");
        assert_eq!(quote_arg("@scope/pkg"), "@scope/pkg");
        assert_eq!(quote_arg("a+b=c"), "a+b=c");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("hello world"), "\"hello world\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg("привет"), "\"привет\"");
    }

    #[test]
    fn label_for_prefixes_only_nested_directories() {
        assert_eq!(label_for("", "dev"), "dev");
        assert_eq!(label_for("packages/web", "dev"), "packages/web: dev");
    }

    #[test]
    fn command_rank_prefers_common_development_commands() {
        assert_eq!(command_rank("dev", "vite"), 0);
        assert_eq!(command_rank("start", "npm run start"), 0);
        assert_eq!(command_rank("server", "cargo run"), 0);
        assert_eq!(command_rank("test", "vitest"), 20);
        assert_eq!(command_rank("verify", "echo"), 20);
        assert_eq!(command_rank("build", "vite build"), 30);
        assert_eq!(command_rank("bundle", "echo"), 30);
        assert_eq!(command_rank("typecheck", "tsc --noEmit"), 40);
        assert_eq!(command_rank("format", "prettier"), 40);
        assert_eq!(command_rank("lint:fix", "eslint"), 40);
        assert_eq!(command_rank("deploy", "echo hi"), 50);
        assert_eq!(command_rank("developer", "echo"), 50);
        assert_eq!(command_rank("runtime", "echo"), 50);
        assert_eq!(command_rank("DEV", "VITE"), 0);
    }

    #[test]
    fn read_text_and_json_handle_bom_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let text_path = dir.path().join("plain.txt");
        fs::write(&text_path, "hello\n").unwrap();
        assert_eq!(read_text(&text_path).as_deref(), Some("hello\n"));
        assert_eq!(read_text(&dir.path().join("missing.txt")), None);

        let json_path = dir.path().join("bom.json");
        fs::write(&json_path, "\u{feff}{\"name\":\"app\"}").unwrap();
        let parsed: Value = read_json(&json_path).expect("bom json");
        assert_eq!(parsed, json!({ "name": "app" }));

        let broken_path = dir.path().join("broken.json");
        fs::write(&broken_path, "{not json").unwrap();
        assert_eq!(read_json::<Value>(&broken_path), None);
        assert_eq!(read_json::<Value>(&dir.path().join("missing.json")), None);
    }

    #[test]
    fn is_file_and_is_directory_handle_kinds_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.txt");
        fs::write(&file, "x").unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(is_file(&file));
        assert!(!is_file(&sub));
        assert!(!is_file(&dir.path().join("missing")));
        assert!(is_directory(&sub));
        assert!(!is_directory(&file));
        assert!(!is_directory(&dir.path().join("missing")));
    }

    #[test]
    fn truncate_utf16_keeps_surrogates_and_unicode_boundaries() {
        assert_eq!("😀".encode_utf16().count(), 2);
        let many = "😀".repeat(120);
        let truncated = truncate_utf16(&many, 200);
        assert_eq!(truncated, "😀".repeat(100));
        assert_eq!(truncated.encode_utf16().count(), 200);
        let boundary = format!("{}😀", "a".repeat(199));
        assert_eq!(truncate_utf16(&boundary, 200), "a".repeat(199));
        assert_eq!(truncate_utf16("short", 200), "short");
        assert_eq!(truncate_utf16("abc", 0), "");
    }

    #[test]
    fn js_object_entries_order_sorts_array_indices_before_insertion_order() {
        let value: Value = serde_json::from_str(
            r#"{"b":1,"10":2,"a":3,"2":4,"0":5,"01":6,"4294967295":7,"4294967294":8,"-1":9}"#,
        )
        .unwrap();
        let map = value.as_object().unwrap();
        let keys: Vec<&str> = js_object_entries_order(map)
            .into_iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(
            keys,
            vec![
                "0",
                "2",
                "10",
                "4294967294",
                "b",
                "a",
                "01",
                "4294967295",
                "-1"
            ]
        );
    }
}
