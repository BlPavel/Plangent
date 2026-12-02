//! PTY sessions: shell processes, incremental UTF-8 decoding and the output
//! ring buffer.
//!
//! A session starts one shell in a pseudo terminal through `portable-pty`. A
//! dedicated reader thread decodes the output and publishes
//! [`TerminalEvent::Data`], and a waiter thread publishes
//! [`TerminalEvent::Exit`] to the [`EventSink`] once the shell finishes. The
//! buffer keeps at most [`Terminals::MAX_BUFFER_CHARS`] characters, so on
//! overflow it drops the oldest characters without splitting UTF-8.
//!
//! User input is handed to a dedicated writer thread through a bounded queue,
//! so a terminal whose application does not read its input never blocks the
//! caller (the Node.js event loop) inside `write_all`.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use portable_pty::{
    native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize,
};
use uuid::Uuid;

use crate::api::Terminals;
use crate::contract::{
    EventSink, ShellInfo, TerminalError, TerminalEvent, TerminalId, TerminalResult, TerminalSize,
    TerminalSnapshot,
};

/// Default PTY width in columns.
pub const DEFAULT_COLS: u16 = 220;
/// Default PTY height in rows.
pub const DEFAULT_ROWS: u16 = 50;
/// Size of a new PTY when the caller does not provide one.
pub const DEFAULT_SIZE: TerminalSize = TerminalSize {
    cols: DEFAULT_COLS,
    rows: DEFAULT_ROWS,
};

/// Size of one `read()` of the reader thread.
const READ_CHUNK_BYTES: usize = 8192;

/// Number of input chunks waiting for the writer thread. A bounded queue never
/// grows with a terminal that does not read its input.
const INPUT_QUEUE_CHUNKS: usize = 256;

/// How long the waiter lets the reader publish the output the shell produced
/// before it exited, so the exit event always follows the last data event.
const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Snapshot state written by the reader and the waiter under one lock.
struct SessionState {
    /// Decoded output of the shell, at most [`Terminals::MAX_BUFFER_CHARS`].
    buffer: RingBuffer,
    /// Exit code once the shell has finished.
    exit_code: Option<i32>,
    /// Sequence number of the last event reflected in this state.
    last_seq: u32,
}

/// State shared between the session handle, its reader thread and its waiter.
struct PtyShared {
    /// Master side of the PTY, used for resizing. Taken out when the shell
    /// exits: dropping it closes the pseudoconsole and releases the reader on
    /// Windows, where the output pipe stays open otherwise.
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    /// Bounded queue of user input consumed by the writer thread.
    input: SyncSender<Vec<u8>>,
    /// Killer of the shell process for a best-effort termination.
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    /// Identifier of this PTY start. A restart creates a new one, so the
    /// adapter can drop events of the previous PTY.
    instance: String,
    /// Output buffer, exit code and the last published event sequence.
    state: Mutex<SessionState>,
}

/// A live PTY session: one shell process, its output buffer and event sink.
#[derive(Clone)]
pub struct PtySession {
    id: TerminalId,
    pid: Option<u32>,
    shared: Arc<PtyShared>,
}

impl PtySession {
    /// Starts `shell` in a new PTY in `cwd` and starts the reader and waiter
    /// threads.
    ///
    /// The environment of the server is inherited; `TERM=xterm-256color` and
    /// `env` are layered on top of it.
    pub fn spawn(
        id: TerminalId,
        shell: &ShellInfo,
        cwd: &Path,
        size: TerminalSize,
        env: &HashMap<String, String>,
        on_event: EventSink,
    ) -> TerminalResult<Self> {
        validate_cwd(cwd)?;
        validate_size(size)?;

        let PtyPair { slave, master } = native_pty_system()
            .openpty(pty_size(size))
            .map_err(|error| spawn_failed(&shell.command, &error))?;

        let mut command = CommandBuilder::new(&shell.command);
        command.args(&shell.args);
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        for (key, value) in env {
            command.env(key, value);
        }

        let child = slave
            .spawn_command(command)
            .map_err(|error| spawn_failed(&shell.command, &error))?;
        // The child owns the slave side now; keeping it open would hide EOF.
        drop(slave);

        let pid = child.process_id();
        let killer = child.clone_killer();
        let reader = master
            .try_clone_reader()
            .map_err(|error| spawn_failed(&shell.command, &error))?;
        let writer = master
            .take_writer()
            .map_err(|error| spawn_failed(&shell.command, &error))?;

        let (input, input_queue) = mpsc::sync_channel(INPUT_QUEUE_CHUNKS);
        // The reader signals its end, so the waiter can publish the exit event
        // after the last data event of the shell.
        let (reader_done, reader_finished) = mpsc::channel();
        let shared = Arc::new(PtyShared {
            master: Mutex::new(Some(master)),
            input,
            killer: Mutex::new(killer),
            instance: format!("pty-{}", Uuid::new_v4()),
            state: Mutex::new(SessionState {
                buffer: RingBuffer::new(Terminals::MAX_BUFFER_CHARS),
                exit_code: None,
                last_seq: 0,
            }),
        });

        let spawned = spawn_writer(id.clone(), writer, input_queue)
            .and_then(|()| {
                spawn_reader(
                    id.clone(),
                    reader,
                    Arc::clone(&shared),
                    Arc::clone(&on_event),
                    reader_done,
                )
            })
            .and_then(|()| {
                spawn_waiter(
                    id.clone(),
                    child,
                    Arc::clone(&shared),
                    on_event,
                    reader_finished,
                )
            });
        spawned.map_err(|error| {
            if let Ok(mut killer) = shared.killer.lock() {
                let _ = killer.kill();
            }
            TerminalError::Io {
                message: error.to_string(),
            }
        })?;

        Ok(Self { id, pid, shared })
    }

    /// Identifier of the session.
    pub fn id(&self) -> &TerminalId {
        &self.id
    }

    /// PID of the shell process.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Exit code once the shell has finished.
    pub fn exit_code(&self) -> Option<i32> {
        self.shared
            .state
            .lock()
            .ok()
            .and_then(|state| state.exit_code)
    }

    /// Current buffer and exit code for a new subscriber.
    ///
    /// `last_seq` is read together with the buffer, so a subscriber can skip
    /// events that are already part of the snapshot.
    pub fn snapshot(&self) -> TerminalResult<TerminalSnapshot> {
        let state = self.shared.state.lock().map_err(|_| lock_error())?;
        Ok(TerminalSnapshot {
            buffer: state.buffer.snapshot(),
            exit_code: state.exit_code,
            instance_id: Some(self.shared.instance.clone()),
            last_seq: state.last_seq,
        })
    }

    /// Clears the output buffer. The exit code is kept.
    pub fn clear_buffer(&self) -> TerminalResult<()> {
        self.shared
            .state
            .lock()
            .map_err(|_| lock_error())?
            .buffer
            .clear();
        Ok(())
    }

    /// Queues user input for the writer thread. Writes to an exited session are
    /// ignored; a full queue is reported instead of blocking the caller.
    pub fn write(&self, data: &str) -> TerminalResult<()> {
        if self.exit_code().is_some() {
            return Ok(());
        }
        match self.shared.input.try_send(data.as_bytes().to_vec()) {
            Ok(()) => Ok(()),
            // The writer thread stopped because the shell has finished.
            Err(TrySendError::Disconnected(_)) => Ok(()),
            Err(TrySendError::Full(_)) => Err(TerminalError::Io {
                message: "Очередь ввода терминала переполнена".to_owned(),
            }),
        }
    }

    /// Resizes the PTY. A zero column or row is `InvalidInput`; resizing an
    /// exited session is a no-op.
    pub fn resize(&self, size: TerminalSize) -> TerminalResult<()> {
        validate_size(size)?;
        if self.exit_code().is_some() {
            return Ok(());
        }
        let master = self.shared.master.lock().map_err(|_| lock_error())?;
        let Some(master) = master.as_ref() else {
            return Ok(());
        };
        master
            .resize(pty_size(size))
            .map_err(|error| TerminalError::Io {
                message: error.to_string(),
            })
    }

    /// Terminates the shell process. Safe to call repeatedly or after exit.
    pub fn kill(&self) {
        if let Ok(mut killer) = self.shared.killer.lock() {
            let _ = killer.kill();
        }
    }
}

/// Rejects a PTY size with a zero column or row.
pub fn validate_size(size: TerminalSize) -> TerminalResult<()> {
    if size.cols == 0 || size.rows == 0 {
        return Err(TerminalError::InvalidInput {
            message: "Размер терминала должен быть больше нуля".to_owned(),
        });
    }
    Ok(())
}

/// Rejects a working directory that does not exist or is not a directory.
pub fn validate_cwd(cwd: &Path) -> TerminalResult<()> {
    if cwd.is_dir() {
        return Ok(());
    }
    Err(TerminalError::InvalidCwd {
        path: cwd.to_string_lossy().into_owned(),
    })
}

fn pty_size(size: TerminalSize) -> PtySize {
    PtySize {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn spawn_failed(command: &str, error: &dyn std::fmt::Display) -> TerminalError {
    TerminalError::SpawnFailed {
        command: command.to_owned(),
        message: error.to_string(),
    }
}

fn lock_error() -> TerminalError {
    TerminalError::Io {
        message: "Не удалось получить доступ к PTY".to_owned(),
    }
}

/// Starts the thread that writes queued user input into the PTY, preserving
/// the order the chunks were queued in.
fn spawn_writer(
    id: TerminalId,
    mut writer: Box<dyn Write + Send>,
    input: Receiver<Vec<u8>>,
) -> io::Result<()> {
    thread::Builder::new()
        .name(format!("pty-writer-{}", id.0))
        .spawn(move || {
            while let Ok(data) = input.recv() {
                if writer
                    .write_all(&data)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    // The shell has finished; the remaining input is dropped.
                    break;
                }
            }
        })
        .map(|_| ())
}

/// Starts the thread that decodes the PTY output and publishes it until the
/// output pipe is closed. The done signal releases the waiter after the last
/// data event.
fn spawn_reader(
    id: TerminalId,
    mut reader: Box<dyn Read + Send>,
    shared: Arc<PtyShared>,
    on_event: EventSink,
    done: mpsc::Sender<()>,
) -> io::Result<()> {
    thread::Builder::new()
        .name(format!("pty-reader-{}", id.0))
        .spawn(move || {
            let mut decoder = Utf8Decoder::new();
            let mut chunk = [0u8; READ_CHUNK_BYTES];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let text = decoder.push(&chunk[..read]);
                        if text.is_empty() {
                            continue;
                        }
                        // The buffer, the sequence and the event are assigned in
                        // one step, so a snapshot taken after this point already
                        // contains the chunk and its sequence.
                        let seq = match shared.state.lock() {
                            Ok(mut state) => {
                                state.buffer.push(&text);
                                state.last_seq = state.last_seq.wrapping_add(1);
                                state.last_seq
                            }
                            Err(_) => break,
                        };
                        on_event(TerminalEvent::Data {
                            session_id: id.clone(),
                            instance_id: shared.instance.clone(),
                            seq,
                            data: text,
                        });
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            let _ = done.send(());
        })
        .map(|_| ())
}

/// Starts the thread that waits for the shell, publishes its exit code and
/// closes the PTY.
///
/// The exit event is published only after the reader has drained the output
/// the shell produced before it exited, so a client never sees the completion
/// line before the final output and a finished session's snapshot already
/// contains it. On Windows the pseudoconsole keeps the output pipe open after
/// the shell exits, so dropping the master side is what releases the reader.
fn spawn_waiter(
    id: TerminalId,
    mut child: Box<dyn Child + Send + Sync>,
    shared: Arc<PtyShared>,
    on_event: EventSink,
    reader_finished: Receiver<()>,
) -> io::Result<()> {
    thread::Builder::new()
        .name(format!("pty-waiter-{}", id.0))
        .spawn(move || {
            let exit_code = child
                .wait()
                .map(|status| status.exit_code() as i32)
                .unwrap_or(1);
            let drained = reader_finished.recv_timeout(OUTPUT_DRAIN_TIMEOUT).is_ok();
            if let Ok(mut master) = shared.master.lock() {
                drop(master.take());
            }
            #[cfg(windows)]
            if !drained {
                let _ = reader_finished.recv_timeout(OUTPUT_DRAIN_TIMEOUT);
            }
            #[cfg(not(windows))]
            let _ = drained;
            let seq = match shared.state.lock() {
                Ok(mut state) => {
                    state.exit_code = Some(exit_code);
                    state.last_seq = state.last_seq.wrapping_add(1);
                    state.last_seq
                }
                Err(_) => 0,
            };
            on_event(TerminalEvent::Exit {
                session_id: id,
                instance_id: shared.instance.clone(),
                seq,
                exit_code,
            });
        })
        .map(|_| ())
}

/// Incremental UTF-8 decoder.
///
/// Bytes of a multi-byte character that arrives between two `read()` calls are
/// kept until the next chunk, so neither the ring buffer nor the events ever see
/// a character split in half. Invalid bytes become `U+FFFD`.
#[derive(Debug, Default)]
struct Utf8Decoder {
    /// Trailing 1–3 bytes of an unfinished valid character.
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn new() -> Self {
        Self::default()
    }

    /// Decodes `bytes` after the bytes held from the previous call.
    fn push(&mut self, bytes: &[u8]) -> String {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);

        let mut output = String::with_capacity(data.len());
        let mut rest = data.as_slice();
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    output.push_str(valid);
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if let Ok(valid) = std::str::from_utf8(&rest[..valid_up_to]) {
                        output.push_str(valid);
                    }
                    match error.error_len() {
                        Some(length) => {
                            output.push(char::REPLACEMENT_CHARACTER);
                            rest = &rest[valid_up_to + length..];
                        }
                        None => {
                            self.pending.extend_from_slice(&rest[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }
        output
    }
}

/// Fixed-capacity ring buffer of characters (`char`, not bytes).
///
/// Pushing past the limit drops the oldest characters; trimming by character
/// never splits a UTF-8 sequence.
#[derive(Debug)]
struct RingBuffer {
    limit: usize,
    chars: VecDeque<char>,
}

impl RingBuffer {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            chars: VecDeque::with_capacity(limit.min(1024)),
        }
    }

    fn push(&mut self, text: &str) {
        let count = text.chars().count();
        if count >= self.limit {
            self.chars.clear();
            self.chars.extend(text.chars().skip(count - self.limit));
            return;
        }
        let excess = (self.chars.len() + count).saturating_sub(self.limit);
        self.chars.drain(..excess);
        self.chars.extend(text.chars());
    }

    fn snapshot(&self) -> String {
        self.chars.iter().collect()
    }

    fn clear(&mut self) {
        self.chars.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_text_split_at_every_position() {
        let text = "Привет, 🚀 мир";
        let bytes = text.as_bytes();
        for split in 0..=bytes.len() {
            let mut decoder = Utf8Decoder::new();
            let mut decoded = decoder.push(&bytes[..split]);
            decoded.push_str(&decoder.push(&bytes[split..]));
            assert_eq!(decoded, text, "split at byte {split}");
            assert!(!decoded.contains(char::REPLACEMENT_CHARACTER));
        }
    }

    #[test]
    fn decodes_text_byte_by_byte() {
        let text = "Привет, 🚀 мир";
        let mut decoder = Utf8Decoder::new();
        let mut decoded = String::new();
        for byte in text.as_bytes() {
            decoded.push_str(&decoder.push(&[*byte]));
        }
        assert_eq!(decoded, text);
        assert!(decoder.pending.is_empty());
    }

    #[test]
    fn holds_an_incomplete_character_until_the_next_chunk() {
        let mut decoder = Utf8Decoder::new();
        // Two bytes of a four-byte emoji.
        assert_eq!(decoder.push(&[0xF0, 0x9F]), "");
        assert_eq!(decoder.push(&[0x9A, 0x80]), "🚀");

        // One byte of a two-byte Cyrillic character.
        assert_eq!(decoder.push(&[0xD0]), "");
        assert_eq!(decoder.push(&[0x96]), "Ж");
    }

    #[test]
    fn replaces_invalid_bytes() {
        let mut decoder = Utf8Decoder::new();
        assert_eq!(decoder.push(&[0xFF, b'A']), "\u{FFFD}A");
        assert_eq!(decoder.push(&[0xE2, 0x28, 0xA1]), "\u{FFFD}(\u{FFFD}");
    }

    #[test]
    fn replaces_an_incomplete_character_once_it_cannot_be_completed() {
        let mut decoder = Utf8Decoder::new();
        assert_eq!(decoder.push(&[0xC3]), "");
        assert_eq!(decoder.push(&[0x28]), "\u{FFFD}(");
    }

    #[test]
    fn keeps_the_newest_characters_on_overflow() {
        let mut buffer = RingBuffer::new(5);
        buffer.push("abcdefg");
        assert_eq!(buffer.snapshot(), "cdefg");

        buffer.clear();
        buffer.push("abcdefgh");
        assert_eq!(buffer.snapshot(), "defgh");
    }

    #[test]
    fn counts_characters_not_bytes() {
        let mut buffer = RingBuffer::new(3);
        buffer.push("привет");
        assert_eq!(buffer.snapshot(), "вет");

        buffer.clear();
        buffer.push("😀😀😀😀");
        assert_eq!(buffer.snapshot(), "😀😀😀");
    }

    #[test]
    fn appends_below_the_limit_and_clears() {
        let mut buffer = RingBuffer::new(10);
        buffer.push("при");
        buffer.push("вет");
        assert_eq!(buffer.snapshot(), "привет");

        buffer.clear();
        assert_eq!(buffer.snapshot(), "");
    }

    #[test]
    fn keeps_exactly_the_maximum_number_of_characters() {
        let mut buffer = RingBuffer::new(Terminals::MAX_BUFFER_CHARS);
        let text = format!("{}я", "ж".repeat(Terminals::MAX_BUFFER_CHARS));
        buffer.push(&text);

        let snapshot = buffer.snapshot();
        assert_eq!(snapshot.chars().count(), Terminals::MAX_BUFFER_CHARS);
        assert!(snapshot.ends_with('я'));
        assert!(!snapshot.contains('\u{FFFD}'));
    }

    #[test]
    fn defaults_to_220_by_50() {
        assert_eq!(DEFAULT_SIZE.cols, 220);
        assert_eq!(DEFAULT_SIZE.rows, 50);
        assert_eq!(
            pty_size(DEFAULT_SIZE),
            PtySize {
                rows: 50,
                cols: 220,
                pixel_width: 0,
                pixel_height: 0,
            }
        );
    }

    #[test]
    fn rejects_zero_columns_or_rows() {
        for size in [
            TerminalSize { cols: 0, rows: 50 },
            TerminalSize { cols: 220, rows: 0 },
            TerminalSize { cols: 0, rows: 0 },
        ] {
            match validate_size(size) {
                Err(TerminalError::InvalidInput { message }) => {
                    assert_eq!(message, "Размер терминала должен быть больше нуля")
                }
                other => panic!("unexpected result: {other:?}"),
            }
        }
        assert!(validate_size(DEFAULT_SIZE).is_ok());
    }

    #[test]
    fn rejects_a_missing_working_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(validate_cwd(dir.path()).is_ok());

        let missing = dir.path().join("missing");
        match validate_cwd(&missing) {
            Err(TerminalError::InvalidCwd { path }) => {
                assert_eq!(path, missing.to_string_lossy().into_owned())
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn rejects_a_file_as_working_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "").expect("write file");
        assert!(matches!(
            validate_cwd(&file),
            Err(TerminalError::InvalidCwd { .. })
        ));
    }
}
