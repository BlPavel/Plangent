//! Public API tests of the streaming content search.

use std::path::Path;
use std::sync::Arc;

use plangent_files::{
    ContentSearch, ContentSearchEvent, ContentSearchQuery, ContentSearchStream, Files,
    FilesContext, FilesError, WatchEvent, WatchEventSink,
};
use tempfile::TempDir;

fn files() -> Files {
    let sink: WatchEventSink = Arc::new(|_event: WatchEvent| {});
    Files::new(sink)
}

fn write(root: &Path, relative: &str, bytes: impl AsRef<[u8]>) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("create parent directory");
    }
    std::fs::write(full, bytes).expect("write file");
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

fn masked(text: &str, mask: &str) -> ContentSearchQuery {
    let mut value = query(text);
    value.mask = Some(mask.to_owned());
    value
}

async fn collect_stream(mut stream: ContentSearchStream) -> Vec<ContentSearchEvent> {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("search event"));
    }
    events
}

async fn collect(files: &Files, root: &Path, query: ContentSearchQuery) -> Vec<ContentSearchEvent> {
    let stream = files
        .content_search()
        .search(FilesContext::new(), root, query)
        .await
        .expect("start search");
    collect_stream(stream).await
}

fn event_values(events: &[ContentSearchEvent]) -> Vec<serde_json::Value> {
    events
        .iter()
        .map(|event| serde_json::to_value(event).expect("serialize event"))
        .collect()
}

fn match_summary(events: &[ContentSearchEvent]) -> Vec<(String, u32, String)> {
    events
        .iter()
        .filter_map(|event| match event {
            ContentSearchEvent::Match { path, line, text } => {
                Some((path.clone(), *line, text.clone()))
            }
            ContentSearchEvent::Done { .. } => None,
        })
        .collect()
}

fn line_summary(events: &[ContentSearchEvent]) -> Vec<(String, u32)> {
    match_summary(events)
        .into_iter()
        .map(|(path, line, _)| (path, line))
        .collect()
}

fn done_fields(events: &[ContentSearchEvent]) -> (usize, usize, bool) {
    match events.last().expect("done event") {
        ContentSearchEvent::Done {
            matches,
            files,
            truncated,
        } => (*matches, *files, *truncated),
        other => panic!("expected done event, got {other:?}"),
    }
}

fn match_count(events: &[ContentSearchEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, ContentSearchEvent::Match { .. }))
        .count()
}

#[tokio::test]
async fn reproduces_search_fixture_on_plain_and_git_trees() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/files/search.json"))
            .expect("parse search fixture");
    let fixture_files = fixture["files"].as_object().expect("fixture files");
    let searches = fixture["searches"].as_array().expect("fixture searches");
    let files = files();

    for with_git in [false, true] {
        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        for (relative, content) in fixture_files {
            write(
                root,
                relative,
                content.as_str().expect("string content").as_bytes(),
            );
        }
        if with_git {
            // Git metadata must never appear in search results.
            write(root, ".git/config", "Needle\n");
        }

        for example in searches {
            let options: ContentSearchQuery =
                serde_json::from_value(example["options"].clone()).expect("decode options");
            let mut expected: Vec<serde_json::Value> =
                example["matches"].as_array().expect("matches").clone();
            expected.push(example["done"].clone());

            let events = collect(&files, root, options.clone()).await;
            assert_eq!(event_values(&events), expected, "with_git={with_git}");

            let mut masked_options = options;
            masked_options.mask = Some("examples/**".to_owned());
            let events = collect(&files, root, masked_options).await;
            assert_eq!(
                event_values(&events),
                expected,
                "masked with_git={with_git}"
            );
        }
    }
}

#[tokio::test]
async fn handles_query_options_masks_and_regex() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, ".gitignore", "ignored/\n");
    write(root, "ignored/secret.ts", "needle\n");
    write(
        root,
        "src/test.ts",
        "one\r\nNeedle needlework NEEDLE\r\nvalue42\r\nvalue99\r\n",
    );
    write(root, "src/nested/deep.ts", "needle\r\n");
    write(root, "root.ts", "needle\n");
    write(root, "docs/readme.md", "needle\n");
    write(root, "space name.txt", "Needle\n");
    write(root, "words.txt", "(Needle)\nNeedlework\n_needle\n");
    write(root, "case.txt", "Needle\nneedle\nNEEDLE\n");
    write(root, "punct.txt", "A.B\naxb\n");
    write(root, "other.txt", "value1\n");
    write(root, "binary.bin", b"needle\0");
    let files = files();

    let all = collect(&files, root, query("needle")).await;
    assert_eq!(done_fields(&all), (11, 7, false));
    let test_match = match_summary(&all)
        .into_iter()
        .find(|(path, _, _)| path == "src/test.ts")
        .expect("match in CRLF file");
    assert_eq!(
        test_match,
        (
            "src/test.ts".to_owned(),
            2,
            "Needle needlework NEEDLE".to_owned()
        )
    );
    assert!(match_summary(&all)
        .iter()
        .all(|(path, _, _)| path != "ignored/secret.ts" && path != "binary.bin"));

    let case_sensitive = ContentSearchQuery {
        case_sensitive: true,
        ..masked("Needle", "case.txt")
    };
    let events = collect(&files, root, case_sensitive).await;
    assert_eq!(
        match_summary(&events),
        vec![("case.txt".to_owned(), 1, "Needle".to_owned())]
    );
    assert_eq!(done_fields(&events), (1, 1, false));

    let whole_word = ContentSearchQuery {
        whole_word: true,
        ..masked("needle", "words.txt")
    };
    let events = collect(&files, root, whole_word).await;
    assert_eq!(
        match_summary(&events),
        vec![("words.txt".to_owned(), 1, "(Needle)".to_owned())]
    );
    assert_eq!(done_fields(&events), (1, 1, false));

    let literal_punctuation = collect(&files, root, masked("a.b", "punct.txt")).await;
    assert_eq!(
        match_summary(&literal_punctuation),
        vec![("punct.txt".to_owned(), 1, "A.B".to_owned())]
    );

    let regex_punctuation = ContentSearchQuery {
        regex: true,
        ..masked("a.b", "punct.txt")
    };
    let events = collect(&files, root, regex_punctuation).await;
    assert_eq!(
        line_summary(&events),
        vec![("punct.txt".to_owned(), 1), ("punct.txt".to_owned(), 2)]
    );

    let regex_values = ContentSearchQuery {
        regex: true,
        ..masked(r"value\d+", "src/**")
    };
    let events = collect(&files, root, regex_values).await;
    assert_eq!(
        match_summary(&events),
        vec![
            ("src/test.ts".to_owned(), 3, "value42".to_owned()),
            ("src/test.ts".to_owned(), 4, "value99".to_owned()),
        ]
    );

    let ts_mask = collect(&files, root, masked("needle", "*.ts")).await;
    assert_eq!(
        line_summary(&ts_mask),
        vec![
            ("root.ts".to_owned(), 1),
            ("src/nested/deep.ts".to_owned(), 1),
            ("src/test.ts".to_owned(), 2),
        ]
    );
    assert_eq!(done_fields(&ts_mask), (3, 3, false));

    let recursive_ts = collect(&files, root, masked("needle", "**/*.ts")).await;
    assert_eq!(
        line_summary(&recursive_ts),
        line_summary(&ts_mask),
        "**/*.ts matches root and nested files"
    );

    let src_mask = collect(&files, root, masked("needle", "src/**")).await;
    assert_eq!(
        line_summary(&src_mask),
        vec![
            ("src/nested/deep.ts".to_owned(), 1),
            ("src/test.ts".to_owned(), 2),
        ]
    );

    let src_level = collect(&files, root, masked("needle", "src/*.ts")).await;
    assert_eq!(
        line_summary(&src_level),
        vec![("src/test.ts".to_owned(), 2)]
    );

    let space_mask = collect(&files, root, masked("needle", "space*")).await;
    assert_eq!(
        line_summary(&space_mask),
        vec![("space name.txt".to_owned(), 1)]
    );

    let several = collect(&files, root, masked("needle", "*.md, space*")).await;
    assert_eq!(
        line_summary(&several),
        vec![
            ("docs/readme.md".to_owned(), 1),
            ("space name.txt".to_owned(), 1),
        ]
    );

    let spaced = collect(&files, root, masked("needle", " *.md , space* ")).await;
    assert_eq!(line_summary(&spaced), line_summary(&several));
}

#[tokio::test]
async fn validates_queries_regex_and_masks_before_searching() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "file.txt", "content");
    let files = files();

    for invalid in ["", "first\r\nsecond", "line\nbreak", "nul\0byte"] {
        let error = files
            .content_search()
            .search(FilesContext::new(), root, query(invalid))
            .await
            .expect_err("invalid query");
        assert!(
            matches!(error, FilesError::InvalidInput { ref message } if message.contains("query")),
            "{invalid:?}: {error:?}"
        );
    }
    let too_long = "a".repeat(4097);
    let error = files
        .content_search()
        .search(FilesContext::new(), root, query(&too_long))
        .await
        .expect_err("long query");
    assert!(
        matches!(error, FilesError::InvalidInput { .. }),
        "{error:?}"
    );

    for invalid in ["[", "(?=a)", r"\1"] {
        let bad = ContentSearchQuery {
            regex: true,
            ..query(invalid)
        };
        let error = files
            .content_search()
            .validate_query(&bad)
            .expect_err("validate regex");
        assert!(
            matches!(error, FilesError::InvalidInput { ref message } if message == "Invalid regular expression"),
            "{invalid}: {error:?}"
        );
        let error = files
            .content_search()
            .search(FilesContext::new(), root, bad)
            .await
            .expect_err("search invalid regex");
        assert!(
            matches!(error, FilesError::InvalidInput { ref message } if message == "Invalid regular expression"),
            "{invalid}: {error:?}"
        );
    }

    for mask in ["a".repeat(1025), "*.ts\0".to_owned()] {
        let bad = masked("content", &mask);
        let error = files
            .content_search()
            .validate_query(&bad)
            .expect_err("validate mask");
        assert!(
            matches!(error, FilesError::InvalidInput { ref message } if message == "Invalid file mask"),
            "{mask}: {error:?}"
        );
        let error = files
            .content_search()
            .search(FilesContext::new(), root, bad)
            .await
            .expect_err("search invalid mask");
        assert!(
            matches!(error, FilesError::InvalidInput { ref message } if message == "Invalid file mask"),
            "{mask}: {error:?}"
        );
    }

    let missing = root.join("missing-root");
    let error = files
        .content_search()
        .search(FilesContext::new(), &missing, query("content"))
        .await
        .expect_err("missing root");
    assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");
    let file_root = root.join("file.txt");
    let error = files
        .content_search()
        .search(FilesContext::new(), &file_root, query("content"))
        .await
        .expect_err("file root");
    assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");
}

#[tokio::test]
async fn skips_ignored_binary_and_oversized_files() {
    let files = files();
    for with_git in [false, true] {
        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        write(root, ".gitignore", "ignored/\n*.log\n");
        write(root, "ignored/hidden.txt", "Needle\n");
        write(root, "root.log", "Needle\n");
        write(root, "nested/.gitignore", "*.tmp\n");
        write(root, "nested/cache.tmp", "Needle\n");
        write(root, "nested/keep.txt", "Needle\n");
        write(root, ".hidden.txt", "Needle\n");
        write(root, "binary-nul.bin", b"Needle\0");
        write(
            root,
            "binary-utf8.bin",
            [0xff, 0xfe, b'N', b'e', b'e', b'd', b'l', b'e'],
        );
        let large_size = Files::MAX_FILE_SIZE as usize + 1;
        write(
            root,
            "large.txt",
            format!("Needle\n{}", "x".repeat(large_size)),
        );
        write(root, "excluded.txt", "Needle\n");
        if with_git {
            write(root, ".git/config", "Needle\n");
            write(root, ".git/info/exclude", "excluded.txt\n");
        }

        let events = collect(&files, root, query("Needle")).await;
        let expected = if with_git {
            vec![
                (".hidden.txt".to_owned(), 1),
                ("nested/keep.txt".to_owned(), 1),
            ]
        } else {
            vec![
                (".hidden.txt".to_owned(), 1),
                ("excluded.txt".to_owned(), 1),
                ("nested/keep.txt".to_owned(), 1),
            ]
        };
        assert_eq!(line_summary(&events), expected, "with_git={with_git}");
        assert_eq!(
            done_fields(&events),
            (expected.len(), expected.len(), false),
            "with_git={with_git}"
        );
    }

    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "exact.txt", "Needle\n123");
    write(root, "over.txt", "Needle\n1234");
    let mut bounded = masked("Needle", "*.txt");
    bounded.max_file_size = Some(10);
    let events = collect(&files, root, bounded).await;
    assert_eq!(
        match_summary(&events),
        vec![("exact.txt".to_owned(), 1, "Needle".to_owned())]
    );
    assert_eq!(done_fields(&events), (1, 1, false));
}

#[tokio::test]
async fn non_git_noise_directories_and_dot_ignore_files_keep_old_semantics() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, ".ignore", "notes.txt\n");
    write(root, "notes.txt", "Needle\n");
    write(root, "src/app.ts", "Needle\n");
    write(root, "node_modules/pkg/index.js", "Needle\n");
    write(root, "dist/app.js", "Needle\n");
    write(root, "build/app.js", "Needle\n");
    write(root, "coverage/lcov.info", "Needle\n");
    write(root, ".venv/lib/python.py", "Needle\n");

    let events = collect(&files(), root, query("Needle")).await;
    assert_eq!(
        line_summary(&events),
        vec![("notes.txt".to_owned(), 1), ("src/app.ts".to_owned(), 1),]
    );
    assert_eq!(done_fields(&events), (2, 2, false));
}

#[tokio::test]
async fn bounds_matches_at_two_thousand_without_false_truncation() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    let files = files();
    let bounded = masked("Needle", "many.txt");

    write(root, "many.txt", "Needle\n".repeat(2000));
    let events = collect(&files, root, bounded.clone()).await;
    assert_eq!(match_count(&events), 2000);
    assert_eq!(done_fields(&events), (2000, 1, false));
    let lines: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            ContentSearchEvent::Match { line, .. } => Some(*line),
            ContentSearchEvent::Done { .. } => None,
        })
        .collect();
    assert_eq!(lines, (1..=2000).collect::<Vec<u32>>());

    write(root, "many.txt", "Needle\n".repeat(2001));
    let events = collect(&files, root, bounded).await;
    assert_eq!(match_count(&events), 2000);
    assert_eq!(done_fields(&events), (2000, 1, true));
}

#[tokio::test]
async fn bounds_files_at_two_hundred_and_keeps_last_file_matches() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    let files = files();
    let bounded = masked("hit", "f*.txt");

    for index in 0..199 {
        write(root, &format!("f{index:03}.txt"), "hit\n");
    }
    write(root, "f199.txt", "hit\nhit\nhit\n");

    let expected_matches = 199 + 3;
    let events = collect(&files, root, bounded.clone()).await;
    assert_eq!(match_count(&events), expected_matches);
    assert_eq!(done_fields(&events), (expected_matches, 200, false));
    let last_file_lines: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            ContentSearchEvent::Match { path, line, .. } if path == "f199.txt" => Some(*line),
            _ => None,
        })
        .collect();
    assert_eq!(last_file_lines, vec![1, 2, 3]);

    write(root, "f200.txt", "hit\n");
    let events = collect(&files, root, bounded).await;
    assert_eq!(match_count(&events), expected_matches);
    assert_eq!(done_fields(&events), (expected_matches, 200, true));
    let last_file_lines: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            ContentSearchEvent::Match { path, line, .. } if path == "f199.txt" => Some(*line),
            _ => None,
        })
        .collect();
    assert_eq!(last_file_lines, vec![1, 2, 3]);
    assert!(events.iter().all(
        |event| !matches!(event, ContentSearchEvent::Match { path, .. } if path == "f200.txt")
    ));
}

#[tokio::test]
async fn emits_line_order_and_file_blocks() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "a.txt", "hit\r\nno\r\nhit\r\nno\r\nhit\r\n");
    write(root, "b.txt", "no\r\nhit\r\nno\r\nhit\r\n");
    let events = collect(&files(), root, query("hit")).await;
    assert_eq!(
        match_summary(&events),
        vec![
            ("a.txt".to_owned(), 1, "hit".to_owned()),
            ("a.txt".to_owned(), 3, "hit".to_owned()),
            ("a.txt".to_owned(), 5, "hit".to_owned()),
            ("b.txt".to_owned(), 2, "hit".to_owned()),
            ("b.txt".to_owned(), 4, "hit".to_owned()),
        ]
    );
    assert_eq!(done_fields(&events), (5, 2, false));
}

#[tokio::test]
async fn cancellation_reports_cancelled_before_and_after_first_match() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "many.txt", "Needle\n".repeat(2001));
    let files = files();
    let bounded = masked("Needle", "many.txt");

    let context = FilesContext::new();
    let mut stream = files
        .content_search()
        .search(context.clone(), root, bounded.clone())
        .await
        .expect("search");
    context.cancel();
    assert!(matches!(
        stream.next().await,
        Some(Err(FilesError::Cancelled))
    ));
    assert!(stream.next().await.is_none());

    let context = FilesContext::new();
    context.cancel();
    let mut stream = files
        .content_search()
        .search(context.clone(), root, bounded.clone())
        .await
        .expect("pre-cancelled search");
    assert!(matches!(
        stream.next().await,
        Some(Err(FilesError::Cancelled))
    ));

    let context = FilesContext::new();
    let mut stream = files
        .content_search()
        .search(context.clone(), root, bounded)
        .await
        .expect("search");
    let first = stream.next().await.expect("event").expect("match");
    assert!(matches!(first, ContentSearchEvent::Match { line: 1, .. }));
    context.cancel();
    assert!(matches!(
        stream.next().await,
        Some(Err(FilesError::Cancelled))
    ));
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn dropping_stream_stops_background_scan() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "many.txt", "Needle\n".repeat(2001));
    let files = files();
    let bounded = masked("Needle", "many.txt");

    let mut stream = files
        .content_search()
        .search(FilesContext::new(), root, bounded.clone())
        .await
        .expect("search");
    let first = stream.next().await.expect("event").expect("match");
    assert!(matches!(first, ContentSearchEvent::Match { .. }));
    drop(stream);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let events = collect(&files, root, bounded).await;
    assert_eq!(done_fields(&events), (2000, 1, true));
}
