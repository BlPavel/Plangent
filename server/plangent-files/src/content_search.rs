//! Streaming full-text search over the visible files of a working tree.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use plangent_utils::paths::RootPath;
use regex::{Regex, RegexBuilder};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::api::Files;
use crate::contract::{
    ContentSearch, ContentSearchEvent, ContentSearchQuery, ContentSearchStream, FilesContext,
    FilesError, FilesResult, ListFilesQuery, ReadBytesOutcome, Reader,
};
use crate::listing::TreeListing;
use crate::reader::FileReader;

const MAX_QUERY_CHARS: usize = 4096;
const MAX_MASK_CHARS: usize = 1024;
const CHANNEL_CAPACITY: usize = 64;
const FILE_SCAN_CONCURRENCY: usize = 4;

const QUERY_ERROR: &str = "Search query must be one non-empty line (at most 4096 characters)";
const REGEX_ERROR: &str = "Invalid regular expression";
const MASK_ERROR: &str = "Invalid file mask";

/// Implementation of the streaming content search.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ContentSearcher;

impl ContentSearch for ContentSearcher {
    fn validate_query(&self, query: &ContentSearchQuery) -> FilesResult<()> {
        compile_query(query).map(|_| ())
    }

    async fn search(
        &self,
        context: FilesContext,
        root: &Path,
        query: ContentSearchQuery,
    ) -> FilesResult<ContentSearchStream> {
        let root_path = RootPath::resolve(root)?;
        let compiled = compile_query(&query)?;
        let canonical = root_path.as_path().to_path_buf();
        let context_token = context.cancellation_token();
        let drop_token = CancellationToken::new();
        let stream_token = drop_token.clone();
        let (sender, receiver) = mpsc::channel(CHANNEL_CAPACITY);
        tokio::spawn(run_search(
            canonical,
            compiled,
            context_token.clone(),
            drop_token,
            sender,
        ));
        Ok(ContentSearchStream::new(
            receiver,
            stream_token,
            Some(context_token),
        ))
    }
}

struct CompiledQuery {
    pattern: Regex,
    masks: Masks,
    max_matches: usize,
    max_files: usize,
    max_file_size: u64,
}

fn compile_query(query: &ContentSearchQuery) -> FilesResult<CompiledQuery> {
    if query.query.is_empty()
        || query.query.chars().count() > MAX_QUERY_CHARS
        || query
            .query
            .chars()
            .any(|character| matches!(character, '\r' | '\n' | '\0'))
    {
        return Err(input_error(QUERY_ERROR));
    }

    let escaped = if query.regex {
        query.query.clone()
    } else {
        regex::escape(&query.query)
    };
    let pattern = if query.whole_word {
        format!(r"\b(?:{escaped})\b")
    } else {
        escaped
    };
    let pattern = RegexBuilder::new(&pattern)
        .case_insensitive(!query.case_sensitive)
        .build()
        .map_err(|_| input_error(REGEX_ERROR))?;
    let masks = Masks::compile(query.mask.as_deref())?;

    Ok(CompiledQuery {
        pattern,
        masks,
        max_matches: query.max_matches.unwrap_or(Files::DEFAULT_MAX_MATCHES),
        max_files: query.max_files.unwrap_or(Files::DEFAULT_MAX_SEARCH_FILES),
        max_file_size: query.max_file_size.unwrap_or(Files::MAX_FILE_SIZE),
    })
}

fn input_error(message: &str) -> FilesError {
    FilesError::InvalidInput {
        message: message.to_owned(),
    }
}

struct MaskPattern {
    base_name: bool,
    pattern: Regex,
}

struct Masks {
    patterns: Vec<MaskPattern>,
}

impl Masks {
    fn compile(value: Option<&str>) -> FilesResult<Self> {
        let value = value.unwrap_or("");
        if value.chars().count() > MAX_MASK_CHARS || value.contains('\0') {
            return Err(input_error(MASK_ERROR));
        }
        let mut patterns = Vec::new();
        for raw in value.split(',') {
            let mask = raw.trim();
            if mask.is_empty() {
                continue;
            }
            let base_name = !mask.contains('/');
            let pattern = compile_glob(mask).map_err(|_| input_error(MASK_ERROR))?;
            patterns.push(MaskPattern { base_name, pattern });
        }
        Ok(Self { patterns })
    }

    fn accepts(&self, path: &str) -> bool {
        if self.patterns.is_empty() {
            return true;
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        self.patterns.iter().any(|mask| {
            let candidate = if mask.base_name { name } else { path };
            mask.pattern.is_match(candidate)
        })
    }
}

fn compile_glob(mask: &str) -> Result<Regex, regex::Error> {
    let characters: Vec<char> = mask.chars().collect();
    let mut pattern = String::from("^");
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character == '*' {
            if characters.get(index + 1) == Some(&'*') {
                index += 1;
                if characters.get(index + 1) == Some(&'/') {
                    index += 1;
                    pattern.push_str("(?:.*/)?");
                } else {
                    pattern.push_str(".*");
                }
            } else {
                pattern.push_str("[^/]*");
            }
        } else if character == '?' {
            pattern.push_str("[^/]");
        } else {
            pattern.push_str(&regex::escape(&character.to_string()));
        }
        index += 1;
    }
    pattern.push('$');
    Regex::new(&pattern)
}

struct LineMatch {
    line: u32,
    text: String,
}

type FileScanResult = FilesResult<Vec<LineMatch>>;

struct PendingFile {
    path: String,
    handle: JoinHandle<FileScanResult>,
}

fn stopped(drop_token: &CancellationToken, context_token: &CancellationToken) -> bool {
    drop_token.is_cancelled() || context_token.is_cancelled()
}

async fn send_event(
    sender: &mpsc::Sender<FilesResult<ContentSearchEvent>>,
    event: FilesResult<ContentSearchEvent>,
    drop_token: &CancellationToken,
    context_token: &CancellationToken,
) -> bool {
    if stopped(drop_token, context_token) {
        return false;
    }
    tokio::select! {
        biased;
        _ = drop_token.cancelled() => false,
        _ = context_token.cancelled() => false,
        result = sender.send(event) => result.is_ok(),
    }
}

fn abort_pending(pending: &mut VecDeque<PendingFile>) {
    for file in pending.drain(..) {
        file.handle.abort();
    }
}

async fn run_search(
    root: PathBuf,
    compiled: CompiledQuery,
    context_token: CancellationToken,
    drop_token: CancellationToken,
    sender: mpsc::Sender<FilesResult<ContentSearchEvent>>,
) {
    if stopped(&drop_token, &context_token) {
        return;
    }
    let files = match TreeListing
        .list_files_cancellable(
            &root,
            ListFilesQuery::default(),
            vec![drop_token.clone(), context_token.clone()],
        )
        .await
    {
        Ok(files) => files,
        Err(error) => {
            if stopped(&drop_token, &context_token) {
                return;
            }
            let _ = send_event(&sender, Err(error), &drop_token, &context_token).await;
            return;
        }
    };
    let files: Vec<String> = files
        .into_iter()
        .filter(|path| compiled.masks.accepts(path))
        .collect();
    let collect_limit = compiled.max_matches.saturating_add(1);
    let mut pending: VecDeque<PendingFile> = VecDeque::new();
    let mut next_file = 0;
    let mut total_matches = 0;
    let mut found_files: HashSet<String> = HashSet::new();

    loop {
        while pending.len() < FILE_SCAN_CONCURRENCY
            && next_file < files.len()
            && !stopped(&drop_token, &context_token)
        {
            let path = files[next_file].clone();
            next_file += 1;
            let handle = tokio::spawn(scan_file(
                root.clone(),
                path.clone(),
                compiled.pattern.clone(),
                compiled.max_file_size,
                collect_limit,
                drop_token.clone(),
                context_token.clone(),
            ));
            pending.push_back(PendingFile { path, handle });
        }
        let Some(current) = pending.pop_front() else {
            break;
        };
        let outcome = match current.handle.await {
            Ok(result) => result,
            Err(error) => Err(FilesError::Io {
                message: error.to_string(),
            }),
        };
        if stopped(&drop_token, &context_token) {
            abort_pending(&mut pending);
            return;
        }
        match outcome {
            Ok(line_matches) => {
                for matched in line_matches {
                    if stopped(&drop_token, &context_token) {
                        abort_pending(&mut pending);
                        return;
                    }
                    if total_matches >= compiled.max_matches
                        || (!found_files.contains(&current.path)
                            && found_files.len() >= compiled.max_files)
                    {
                        abort_pending(&mut pending);
                        let done = ContentSearchEvent::Done {
                            matches: total_matches,
                            files: found_files.len(),
                            truncated: true,
                        };
                        let _ = send_event(&sender, Ok(done), &drop_token, &context_token).await;
                        drop_token.cancel();
                        return;
                    }
                    total_matches += 1;
                    found_files.insert(current.path.clone());
                    let event = ContentSearchEvent::Match {
                        path: current.path.clone(),
                        line: matched.line,
                        text: matched.text,
                    };
                    if !send_event(&sender, Ok(event), &drop_token, &context_token).await {
                        abort_pending(&mut pending);
                        return;
                    }
                }
            }
            Err(error) => {
                abort_pending(&mut pending);
                let _ = send_event(&sender, Err(error), &drop_token, &context_token).await;
                drop_token.cancel();
                return;
            }
        }
    }
    if stopped(&drop_token, &context_token) {
        return;
    }
    let done = ContentSearchEvent::Done {
        matches: total_matches,
        files: found_files.len(),
        truncated: false,
    };
    let _ = send_event(&sender, Ok(done), &drop_token, &context_token).await;
}

async fn scan_file(
    root: PathBuf,
    path: String,
    pattern: Regex,
    max_file_size: u64,
    collect_limit: usize,
    drop_token: CancellationToken,
    context_token: CancellationToken,
) -> FileScanResult {
    if stopped(&drop_token, &context_token) {
        return Ok(Vec::new());
    }
    let outcome = match FileReader.read_bytes(&root, &path, max_file_size).await {
        Ok(outcome) => outcome,
        Err(FilesError::NotFound { .. } | FilesError::InvalidPath { .. }) => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let bytes = match outcome {
        ReadBytesOutcome::Bytes { bytes, .. } => bytes,
        ReadBytesOutcome::TooLarge { .. } => return Ok(Vec::new()),
    };
    if FileReader.is_binary(&bytes) {
        return Ok(Vec::new());
    }
    if stopped(&drop_token, &context_token) {
        return Ok(Vec::new());
    }

    let content = String::from_utf8_lossy(&bytes);
    let mut matches = Vec::new();
    for (index, raw_line) in content.split('\n').enumerate() {
        if matches.len() >= collect_limit {
            break;
        }
        if stopped(&drop_token, &context_token) {
            return Ok(Vec::new());
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if pattern.is_match(line) {
            let line_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
            matches.push(LineMatch {
                line: line_number,
                text: line.to_owned(),
            });
        }
    }
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use plangent_utils::paths::RootPath;

    use crate::contract::WatchEvent;
    use crate::listing::test_hooks;

    fn test_files() -> Files {
        let sink: crate::contract::WatchEventSink = Arc::new(|_event: WatchEvent| {});
        Files::new(sink)
    }

    struct HookCleanup;

    impl Drop for HookCleanup {
        fn drop(&mut self) {
            test_hooks::clear();
        }
    }

    async fn wait_for_walks_to_stop() {
        let deadline = Instant::now() + Duration::from_secs(5);
        while test_hooks::active() > 0 {
            assert!(
                Instant::now() < deadline,
                "the initial tree walk kept running after cancellation"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn query(text: &str) -> ContentSearchQuery {
        ContentSearchQuery {
            query: text.to_owned(),
            case_sensitive: false,
            whole_word: false,
            regex: false,
            mask: None,
            max_matches: None,
            max_files: None,
            max_file_size: None,
        }
    }

    fn compiled(text: &str) -> CompiledQuery {
        compile_query(&query(text)).expect("valid query")
    }

    fn assert_invalid(err: FilesResult<()>, message: &str) {
        match err {
            Err(FilesError::InvalidInput { message: actual }) => {
                assert_eq!(actual, message);
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn validates_query_shape() {
        assert!(ContentSearcher.validate_query(&query("needle")).is_ok());
        assert_invalid(ContentSearcher.validate_query(&query("")), QUERY_ERROR);
        for invalid in ["first\nsecond", "first\rsecond", "nul\0byte"] {
            assert_invalid(ContentSearcher.validate_query(&query(invalid)), QUERY_ERROR);
        }
        let too_long = "a".repeat(MAX_QUERY_CHARS + 1);
        assert_invalid(
            ContentSearcher.validate_query(&query(&too_long)),
            QUERY_ERROR,
        );
        let at_limit = "a".repeat(MAX_QUERY_CHARS);
        assert!(ContentSearcher.validate_query(&query(&at_limit)).is_ok());
    }

    #[test]
    fn compiles_literal_patterns_with_case_and_word_boundaries() {
        let literal = compiled("a.b");
        assert!(!literal.pattern.is_match("axb"));
        assert!(compiled("a.b").pattern.is_match("A.B"));

        let case_sensitive = ContentSearchQuery {
            case_sensitive: true,
            ..query("Needle")
        };
        let case_sensitive = compile_query(&case_sensitive).expect("valid");
        assert!(case_sensitive.pattern.is_match("Needle"));
        assert!(!case_sensitive.pattern.is_match("needle"));

        let words = ContentSearchQuery {
            whole_word: true,
            ..query("needle")
        };
        let words = compile_query(&words).expect("valid");
        assert!(words.pattern.is_match("(Needle)"));
        assert!(!words.pattern.is_match("Needlework"));
        assert!(!words.pattern.is_match("_needle"));
        assert!(!words.pattern.is_match("needles"));
    }

    #[test]
    fn validates_regular_expressions_and_limits() {
        let regex = ContentSearchQuery {
            regex: true,
            ..query(r"value\d+")
        };
        let regex = compile_query(&regex).expect("valid regex");
        assert!(regex.pattern.is_match("value42"));
        assert_eq!(regex.max_matches, Files::DEFAULT_MAX_MATCHES);
        assert_eq!(regex.max_files, Files::DEFAULT_MAX_SEARCH_FILES);
        assert_eq!(regex.max_file_size, Files::MAX_FILE_SIZE);

        let custom = ContentSearchQuery {
            max_matches: Some(3),
            max_files: Some(4),
            max_file_size: Some(5),
            ..query("x")
        };
        let custom = compile_query(&custom).expect("valid");
        assert_eq!(custom.max_matches, 3);
        assert_eq!(custom.max_files, 4);
        assert_eq!(custom.max_file_size, 5);

        for invalid in ["[", "(?=a)", r"\1", "(unclosed"] {
            let bad = ContentSearchQuery {
                regex: true,
                ..query(invalid)
            };
            assert_invalid(ContentSearcher.validate_query(&bad), REGEX_ERROR);
        }
    }

    #[test]
    fn validates_masks_and_matches_globs() {
        let too_long = "a".repeat(MAX_MASK_CHARS + 1);
        let bad = ContentSearchQuery {
            mask: Some(too_long),
            ..query("x")
        };
        assert_invalid(ContentSearcher.validate_query(&bad), MASK_ERROR);
        let nul = ContentSearchQuery {
            mask: Some("*.ts\0".to_owned()),
            ..query("x")
        };
        assert_invalid(ContentSearcher.validate_query(&nul), MASK_ERROR);

        let none = Masks::compile(None).expect("none");
        assert!(none.accepts("src/main.ts"));
        let blank = Masks::compile(Some(" , ")).expect("blank");
        assert!(blank.accepts("src/main.ts"));

        let ts = Masks::compile(Some("*.ts")).expect("ts mask");
        assert!(ts.accepts("main.ts"));
        assert!(ts.accepts("src/nested/main.ts"));
        assert!(!ts.accepts("main.tsx"));
        assert!(!ts.accepts("src/main.TS"));

        let src = Masks::compile(Some("src/**")).expect("src mask");
        assert!(src.accepts("src/main.ts"));
        assert!(src.accepts("src/nested/main.ts"));
        assert!(!src.accepts("other/main.ts"));

        let any_ts = Masks::compile(Some("**/*.ts")).expect("recursive mask");
        assert!(any_ts.accepts("main.ts"));
        assert!(any_ts.accepts("src/main.ts"));
        assert!(any_ts.accepts("a/b/c.ts"));
        assert!(!any_ts.accepts("a/b/c.js"));

        let single = Masks::compile(Some("src/*.ts")).expect("level mask");
        assert!(single.accepts("src/main.ts"));
        assert!(!single.accepts("src/nested/main.ts"));

        let space = Masks::compile(Some("space*")).expect("space mask");
        assert!(space.accepts("space name.txt"));
        assert!(space.accepts("src/space name.txt"));
        assert!(!space.accepts("space/name.txt"));

        let question = Masks::compile(Some("file?.txt")).expect("question mask");
        assert!(question.accepts("file1.txt"));
        assert!(!question.accepts("file10.txt"));
        assert!(!question.accepts("file/.txt"));

        let several = Masks::compile(Some(" *.md , src/*.ts ")).expect("several masks");
        assert!(several.accepts("docs/readme.md"));
        assert!(several.accepts("src/main.ts"));
        assert!(!several.accepts("src/nested/main.ts"));
        assert!(!several.accepts("src/main.js"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_and_drop_stop_the_initial_tree_walk() {
        let directory = tempfile::TempDir::new().expect("temp directory");
        let root = directory.path().to_path_buf();
        std::fs::write(root.join("a.txt"), "needle\n").expect("write");
        std::fs::write(root.join("b.txt"), "needle\n").expect("write");
        let canonical = RootPath::resolve(&root)
            .expect("root")
            .as_path()
            .to_path_buf();
        let files = test_files();

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        test_hooks::set(
            canonical.clone(),
            Arc::new(move || {
                let _ = entered_tx.send(());
                let guard = release_rx.lock().unwrap_or_else(|error| error.into_inner());
                let _ = guard.recv();
            }),
        );
        let _cleanup = HookCleanup;
        let context = FilesContext::new();
        let mut stream = files
            .content_search()
            .search(context.clone(), &root, query("needle"))
            .await
            .expect("start search");
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("walk must enter the directory traversal");
        context.cancel();
        release_tx.send(()).expect("release walk");
        assert!(matches!(
            stream.next().await,
            Some(Err(FilesError::Cancelled))
        ));
        wait_for_walks_to_stop().await;
        drop(stream);
        drop(release_tx);
        test_hooks::clear();

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        test_hooks::set(
            canonical,
            Arc::new(move || {
                let _ = entered_tx.send(());
                let guard = release_rx.lock().unwrap_or_else(|error| error.into_inner());
                let _ = guard.recv();
            }),
        );
        let stream = files
            .content_search()
            .search(FilesContext::new(), &root, query("needle"))
            .await
            .expect("start search");
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("walk must enter the directory traversal");
        drop(stream);
        release_tx.send(()).expect("release walk");
        wait_for_walks_to_stop().await;
    }
}
