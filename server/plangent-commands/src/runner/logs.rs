//! Temporary full-output logs and `command_output` slice reading.
//!
//! Full logs live in `std::env::temp_dir()/plangent-commands`, are capped at
//! 32 MiB per command and keep only the 40 most recent entries of a store.
//! Every log belongs to the command's `owner`; another session reading the
//! same id gets `CommandsError::NotFound`.

use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use plangent_utils::regex::{compile_user_pattern, PatternFlags};

use crate::models::{CommandLogQuery, CommandLogSlice, CommandsError, CommandsResult};

/// Maximum bytes stored for one command's full log.
pub const MAX_LOG_BYTES: usize = 32 * 1024 * 1024;
/// Number of most recent logs kept in a store.
pub const KEPT_LOGS: usize = 40;
const DEFAULT_MAX_CHARS: usize = 12000;
const DEFAULT_COUNT: usize = 200;
const MAX_LINE_CHARS: usize = 2000;
const NOT_FOUND_MESSAGE: &str = "No output with this id; it may have been dropped";

static CLEANED_DIRS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn default_log_dir() -> PathBuf {
    std::env::temp_dir().join("plangent-commands")
}

fn prepare_dir(dir: &Path) -> io::Result<()> {
    let cleaned = CLEANED_DIRS.get_or_init(|| Mutex::new(HashSet::new()));
    {
        let mut guard = cleaned
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.contains(dir) {
            let _ = fs::remove_dir_all(dir);
            guard.insert(dir.to_path_buf());
        }
    }
    fs::create_dir_all(dir)
}

/// Identifier and file path of a newly created command log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogHandle {
    /// Short identifier returned to the caller.
    pub id: String,
    /// Path of the full log file.
    pub path: PathBuf,
}

struct LogEntry {
    id: String,
    owner: String,
    path: PathBuf,
}

/// In-memory registry of temporary command logs.
pub struct LogStore {
    dir: PathBuf,
    entries: VecDeque<LogEntry>,
}

impl LogStore {
    /// Creates a store in the platform temporary directory.
    pub fn new() -> Self {
        Self::with_dir(default_log_dir())
    }

    /// Creates a store in an explicit directory (used by tests).
    pub fn with_dir(dir: PathBuf) -> Self {
        Self {
            dir,
            entries: VecDeque::new(),
        }
    }

    /// Creates an empty log file for `owner`, rotating out the oldest entry
    /// once the store holds more than [`KEPT_LOGS`] logs.
    pub fn create_log(&mut self, owner: &str) -> CommandsResult<LogHandle> {
        prepare_dir(&self.dir)?;
        let mut id = String::new();
        for _ in 0..64 {
            let candidate = uuid::Uuid::new_v4().simple().to_string();
            let candidate = candidate[..8].to_string();
            let path = self.dir.join(format!("{candidate}.log"));
            if !self.entries.iter().any(|entry| entry.id == candidate) && !path.exists() {
                id = candidate;
                break;
            }
        }
        if id.is_empty() {
            return Err(CommandsError::Io {
                message: "Could not allocate a unique command log id".to_string(),
            });
        }
        let path = self.dir.join(format!("{id}.log"));
        File::create(&path)?;
        self.entries.push_back(LogEntry {
            id: id.clone(),
            owner: owner.to_string(),
            path: path.clone(),
        });
        while self.entries.len() > KEPT_LOGS {
            if let Some(old) = self.entries.pop_front() {
                let _ = fs::remove_file(old.path);
            }
        }
        Ok(LogHandle { id, path })
    }

    /// Reads a slice of a finished command's full log for its owner.
    pub fn read_log(&self, query: &CommandLogQuery) -> CommandsResult<CommandLogSlice> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.id == query.command_id)
        else {
            return Err(CommandsError::NotFound {
                message: NOT_FOUND_MESSAGE.to_string(),
            });
        };
        if entry.owner != query.owner {
            return Err(CommandsError::NotFound {
                message: NOT_FOUND_MESSAGE.to_string(),
            });
        }
        let bytes = fs::read(&entry.path)?;
        let text = String::from_utf8_lossy(&bytes);
        slice_log(&text, query)
    }
}

impl Default for LogStore {
    fn default() -> Self {
        Self::new()
    }
}

fn char_len(text: &str) -> usize {
    text.chars().count()
}

fn slice_log(text: &str, query: &CommandLogQuery) -> CommandsResult<CommandLogSlice> {
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let limit = query.max_chars.unwrap_or(DEFAULT_MAX_CHARS);
    let selected: Vec<String> = match query.grep.as_deref().filter(|pattern| !pattern.is_empty()) {
        Some(pattern) => {
            let regex = compile_user_pattern(
                pattern,
                PatternFlags {
                    case_insensitive: true,
                    multi_line: false,
                },
            )
            .map_err(|message| CommandsError::Validation { message })?;
            lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| {
                    if regex.is_match(line) {
                        Some(format!("{}: {}", index + 1, line))
                    } else {
                        None
                    }
                })
                .collect()
        }
        None => {
            let from = query.from.unwrap_or(1);
            let start = from.saturating_sub(1).min(lines.len());
            let count = query.count.unwrap_or(DEFAULT_COUNT);
            let end = start.saturating_add(count).min(lines.len());
            lines[start..end]
                .iter()
                .map(|line| (*line).to_string())
                .collect()
        }
    };

    let mut text_out = String::new();
    let mut cut = false;
    for line in selected {
        let piece_line = if line.chars().count() > MAX_LINE_CHARS {
            let prefix: String = line.chars().take(MAX_LINE_CHARS).collect();
            format!("{prefix} … [line cut]")
        } else {
            line
        };
        let piece = format!("{piece_line}\n");
        if char_len(&text_out) + char_len(&piece) > limit {
            cut = true;
            break;
        }
        text_out.push_str(&piece);
    }
    if cut {
        text_out.push_str("[cut: narrow the request with grep or a smaller count]\n");
    }
    Ok(CommandLogSlice {
        text: text_out,
        total_lines: lines.len(),
    })
}

/// Streaming writer of a command's full log with the byte cap and marker.
pub struct LogSink {
    file: File,
    written: usize,
    limit: usize,
    limit_reached: bool,
}

impl LogSink {
    /// Opens the log file for writing using the 32 MiB cap.
    pub fn open(path: &Path) -> io::Result<Self> {
        Self::open_with_limit(path, MAX_LOG_BYTES)
    }

    fn open_with_limit(path: &Path, limit: usize) -> io::Result<Self> {
        Ok(Self {
            file: File::create(path)?,
            written: 0,
            limit,
            limit_reached: false,
        })
    }

    /// Writes a chunk of child output, truncating at the byte cap and writing
    /// the limit marker once.
    pub fn write_chunk(&mut self, chunk: &[u8]) -> io::Result<()> {
        if self.written >= self.limit {
            if !self.limit_reached {
                self.file
                    .write_all(b"\n[output limit reached, the rest was dropped]\n")?;
                self.limit_reached = true;
            }
            return Ok(());
        }
        let remaining = self.limit - self.written;
        let part = if chunk.len() > remaining {
            &chunk[..remaining]
        } else {
            chunk
        };
        self.file.write_all(part)?;
        self.written += part.len();
        if self.written >= self.limit && !self.limit_reached {
            self.file
                .write_all(b"\n[output limit reached, the rest was dropped]\n")?;
            self.limit_reached = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(owner: &str, command_id: &str) -> CommandLogQuery {
        CommandLogQuery {
            owner: owner.to_string(),
            command_id: command_id.to_string(),
            grep: None,
            from: None,
            count: None,
            max_chars: None,
        }
    }

    #[test]
    fn log_store_keeps_last_forty_logs() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = LogStore::with_dir(directory.path().to_path_buf());
        let mut ids = Vec::new();
        for _ in 0..KEPT_LOGS + 1 {
            let handle = store.create_log("owner").unwrap();
            ids.push(handle.id);
        }
        assert!(!directory.path().join(format!("{}.log", ids[0])).exists());
        assert!(directory.path().join(format!("{}.log", ids[1])).exists());
        assert!(directory
            .path()
            .join(format!("{}.log", ids[KEPT_LOGS]))
            .exists());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), KEPT_LOGS);
        assert!(matches!(
            store.read_log(&query("owner", &ids[0])),
            Err(CommandsError::NotFound { .. })
        ));
    }

    #[test]
    fn log_sink_enforces_byte_limit_with_marker() {
        assert_eq!(MAX_LOG_BYTES, 32 * 1024 * 1024);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("limit.log");
        let mut sink = LogSink::open_with_limit(&path, 16).unwrap();
        sink.write_chunk(&[b'a'; 10]).unwrap();
        sink.write_chunk(&[b'b'; 10]).unwrap();
        sink.write_chunk(&[b'c'; 10]).unwrap();
        drop(sink);
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(
            content,
            format!(
                "{}\n[output limit reached, the rest was dropped]\n",
                "a".repeat(10) + &"b".repeat(6)
            )
        );
        assert!(!content.contains("cccc"));
    }

    #[test]
    fn reads_grep_range_limits_and_isolates_owners() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = LogStore::with_dir(directory.path().to_path_buf());
        let handle = store.create_log("s1").unwrap();
        let mut content = String::new();
        for index in 0..3000 {
            content.push_str(&format!("row {index}\n"));
        }
        content.push_str("summary: 7 failed\n");
        fs::write(&handle.path, content).unwrap();

        let mut grep = query("s1", &handle.id);
        grep.grep = Some("^row 2999$".to_string());
        let slice = store.read_log(&grep).unwrap();
        assert_eq!(slice.text.trim(), "3000: row 2999");

        let mut range = query("s1", &handle.id);
        range.from = Some(2);
        range.count = Some(2);
        let slice = store.read_log(&range).unwrap();
        assert_eq!(slice.text, "row 1\nrow 2\n");
        assert_eq!(slice.total_lines, 3002);

        let other_owner = store.read_log(&query("s2", &handle.id)).unwrap_err();
        assert_eq!(other_owner.code(), "not_found");
        assert!(matches!(other_owner, CommandsError::NotFound { .. }));

        let missing = store.read_log(&query("s1", "missing")).unwrap_err();
        assert!(matches!(missing, CommandsError::NotFound { .. }));

        let mut cut = query("s1", &handle.id);
        cut.from = Some(1);
        cut.count = Some(100);
        cut.max_chars = Some(20);
        let slice = store.read_log(&cut).unwrap();
        assert!(slice
            .text
            .ends_with("[cut: narrow the request with grep or a smaller count]\n"));

        let mut invalid = query("s1", &handle.id);
        invalid.grep = Some("[".to_string());
        assert!(matches!(
            store.read_log(&invalid),
            Err(CommandsError::Validation { .. })
        ));
    }

    #[test]
    fn long_lines_are_cut_and_crlf_is_normalized() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = LogStore::with_dir(directory.path().to_path_buf());
        let handle = store.create_log("s1").unwrap();
        let long_line = "y".repeat(2500);
        fs::write(&handle.path, format!("first\r\n{long_line}\r\nlast\r\n")).unwrap();
        let slice = store.read_log(&query("s1", &handle.id)).unwrap();
        let lines: Vec<&str> = slice.text.split('\n').collect();
        assert_eq!(lines[0], "first");
        assert!(lines[1].ends_with(" … [line cut]"));
        assert_eq!(
            lines[1].chars().count(),
            2000 + " … [line cut]".chars().count()
        );
        assert_eq!(lines[2], "last");
    }
}
