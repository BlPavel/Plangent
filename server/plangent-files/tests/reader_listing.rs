//! Public API tests of bounded reads, file classification and directory listing.

use std::path::Path;
use std::sync::Arc;

use plangent_files::{
    CodeFileContent, DirectoryEntry, DirectoryListing, DirectoryQuery, Files, FilesError,
    ListFilesQuery, ReadBytesOutcome, Reader, WatchEvent, WatchEventSink,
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

fn outside_dir() -> TempDir {
    TempDir::new().expect("outside directory")
}

#[cfg(unix)]
fn link_directory(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).expect("create directory symlink");
}

#[cfg(windows)]
fn link_directory(target: &Path, link: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("run mklink /J");
    assert!(status.success(), "mklink /J failed");
}

fn paths(entries: &[DirectoryEntry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.path.as_str()).collect()
}

#[tokio::test]
async fn reads_bytes_and_classifies_files_through_public_api() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    let text = "one\r\nчай\n";
    write(root, "src/note.txt", text);
    write(root, "image.JPG", [0u8, 1, 2]);
    write(root, "binary-nul.bin", b"abc\0def");
    write(root, "binary-utf8.bin", [0xff, 0xfe]);
    write(root, "empty.txt", "");
    write(root, ".git/config", "data");
    std::fs::create_dir(root.join("folder")).expect("create folder");
    let large_size = Files::MAX_FILE_SIZE + 1;
    write(root, "large.txt", vec![b'x'; large_size as usize]);

    let files = files();
    let reader = files.reader();

    assert!(!reader.is_binary(b"text"));
    assert!(reader.is_binary(b"a\0b"));
    assert!(reader.is_binary(&[0xff]));
    assert_eq!(reader.image_mime("dir/Photo.WEBP"), Some("image/webp"));
    assert_eq!(reader.image_mime("notes.txt"), None);

    let file = reader
        .read_file(root, "src/note.txt")
        .await
        .expect("read text");
    assert_eq!(file.path, "src/note.txt");
    assert_eq!(file.size, text.len() as u64);
    assert!(matches!(
        file.content,
        CodeFileContent::Text { ref content } if content == text
    ));

    let image = reader
        .read_file(root, "image.JPG")
        .await
        .expect("read image");
    assert!(matches!(
        image.content,
        CodeFileContent::Image { ref mime } if mime == "image/jpeg"
    ));

    let binary = reader
        .read_file(root, "binary-nul.bin")
        .await
        .expect("read nul binary");
    assert!(matches!(binary.content, CodeFileContent::Binary));

    let binary = reader
        .read_file(root, "binary-utf8.bin")
        .await
        .expect("read invalid utf8 binary");
    assert!(matches!(binary.content, CodeFileContent::Binary));

    let empty = reader
        .read_file(root, "empty.txt")
        .await
        .expect("read empty");
    assert_eq!(empty.size, 0);
    assert!(matches!(
        empty.content,
        CodeFileContent::Text { ref content } if content.is_empty()
    ));

    let large = reader
        .read_file(root, "large.txt")
        .await
        .expect("read large");
    assert_eq!(large.path, "large.txt");
    assert_eq!(large.size, large_size);
    assert!(matches!(large.content, CodeFileContent::TooLarge));

    let bytes = "12345".as_bytes();
    write(root, "five.txt", bytes);
    match reader
        .read_bytes(root, "five.txt", 5)
        .await
        .expect("read within limit")
    {
        ReadBytesOutcome::Bytes {
            path,
            size,
            bytes: read,
        } => {
            assert_eq!(path, "five.txt");
            assert_eq!(size, 5);
            assert_eq!(read, bytes);
        }
        ReadBytesOutcome::TooLarge { .. } => panic!("file fits the limit"),
    }
    match reader
        .read_bytes(root, "five.txt", 4)
        .await
        .expect("read over limit")
    {
        ReadBytesOutcome::TooLarge { path, size } => {
            assert_eq!(path, "five.txt");
            assert_eq!(size, 5);
        }
        ReadBytesOutcome::Bytes { .. } => panic!("file exceeds the limit"),
    }

    let error = reader
        .read_file(root, "missing.txt")
        .await
        .expect_err("missing file");
    assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");

    let error = reader
        .read_file(root, "folder")
        .await
        .expect_err("directory instead of file");
    assert!(matches!(error, FilesError::NotAFile), "{error:?}");

    for invalid in ["../outside", ".git/config", "bad\0name"] {
        let error = reader
            .read_file(root, invalid)
            .await
            .expect_err("invalid path");
        assert!(
            matches!(error, FilesError::InvalidPath { .. }),
            "{invalid}: {error:?}"
        );
    }

    let missing_root = root.join("missing-root");
    let error = reader
        .read_file(&missing_root, "file.txt")
        .await
        .expect_err("missing root");
    assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn reports_permission_denied_for_unreadable_files_when_enforced() {
    use std::os::unix::fs::PermissionsExt;

    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "locked.txt", "secret");
    let file = root.join("locked.txt");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000))
        .expect("remove permissions");

    let result = files().reader().read_file(root, "locked.txt").await;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))
        .expect("restore permissions");

    // Root user bypasses file permissions; only enforced denials are checked.
    if let Err(error) = result {
        assert!(
            matches!(error, FilesError::PermissionDenied { .. }),
            "{error:?}"
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn reports_permission_denied_for_exclusively_locked_files() {
    use std::os::windows::fs::OpenOptionsExt;

    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "locked.txt", "secret");
    let guard = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.join("locked.txt"))
        .expect("open exclusive handle");

    let result = files().reader().read_file(root, "locked.txt").await;
    drop(guard);

    if let Err(error) = result {
        assert!(
            matches!(error, FilesError::PermissionDenied { .. }),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn lists_directory_levels_sorting_and_ignored_visibility() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, ".git/config", "data");
    write(root, ".git/info/exclude", "excluded.txt\n");
    write(root, ".gitignore", "ignored/\n*.log\n");
    write(root, "src/main.ts", "main");
    write(root, "src/cache.tmp", "tmp");
    write(root, "src/.gitignore", "*.tmp\n");
    write(root, "ignored/hidden.txt", "hidden");
    std::fs::create_dir_all(root.join("empty")).expect("create empty folder");
    std::fs::create_dir_all(root.join("alpha")).expect("create alpha");
    std::fs::create_dir_all(root.join("beta")).expect("create beta");
    // On case-insensitive systems this is the same `.git` folder; on Unix it
    // adds a separately named uppercase folder that must also be hidden.
    std::fs::create_dir_all(root.join(".GIT")).expect("create uppercase git folder");
    write(root, "excluded.txt", "excluded");
    write(root, "root.log", "log");
    write(root, "zeta.txt", "zeta");
    write(root, "alpha-file.txt", "alpha");
    write(root, ".hidden", "hidden");

    let files = files();
    let listing = files.listing();

    let visible = listing
        .list_directory(root, DirectoryQuery::default())
        .await
        .expect("list visible root");
    assert_eq!(
        paths(&visible),
        vec![
            "alpha",
            "beta",
            "empty",
            "src",
            ".gitignore",
            ".hidden",
            "alpha-file.txt",
            "zeta.txt",
        ]
    );
    assert!(visible.iter().all(|entry| !entry.ignored));
    let directories: Vec<bool> = visible.iter().map(|entry| entry.directory).collect();
    assert_eq!(
        directories,
        vec![true, true, true, true, false, false, false, false]
    );

    let all = listing
        .list_directory(
            root,
            DirectoryQuery {
                directory: String::new(),
                include_ignored: true,
            },
        )
        .await
        .expect("list all root entries");
    assert_eq!(
        paths(&all),
        vec![
            "alpha",
            "beta",
            "empty",
            "ignored",
            "src",
            ".gitignore",
            ".hidden",
            "alpha-file.txt",
            "excluded.txt",
            "root.log",
            "zeta.txt",
        ]
    );
    let ignored = all
        .iter()
        .find(|entry| entry.path == "ignored")
        .expect("ignored folder");
    assert!(ignored.directory);
    assert!(ignored.ignored);
    let empty = all
        .iter()
        .find(|entry| entry.path == "empty")
        .expect("empty folder");
    assert!(!empty.ignored);
    for path in ["excluded.txt", "root.log"] {
        let entry = all
            .iter()
            .find(|entry| entry.path == path)
            .unwrap_or_else(|| panic!("{path} entry"));
        assert!(entry.ignored, "{path} must be ignored");
    }
    assert!(all
        .iter()
        .all(|entry| !entry.path.eq_ignore_ascii_case(".git")));

    let source = listing
        .list_directory(
            root,
            DirectoryQuery {
                directory: "src".to_owned(),
                include_ignored: false,
            },
        )
        .await
        .expect("list src");
    assert_eq!(paths(&source), vec!["src/.gitignore", "src/main.ts"]);
    let source_all = listing
        .list_directory(
            root,
            DirectoryQuery {
                directory: "src".to_owned(),
                include_ignored: true,
            },
        )
        .await
        .expect("list src with ignored");
    assert_eq!(
        paths(&source_all),
        vec!["src/.gitignore", "src/cache.tmp", "src/main.ts"]
    );
    assert!(
        source_all
            .iter()
            .find(|entry| entry.path == "src/cache.tmp")
            .expect("cache")
            .ignored
    );
    assert!(
        !source_all
            .iter()
            .find(|entry| entry.path == "src/main.ts")
            .expect("main")
            .ignored
    );

    let ignored_view = listing
        .list_directory(
            root,
            DirectoryQuery {
                directory: "ignored".to_owned(),
                include_ignored: false,
            },
        )
        .await
        .expect("list ignored");
    assert!(ignored_view.is_empty());

    let ignored_view = listing
        .list_directory(
            root,
            DirectoryQuery {
                directory: "ignored".to_owned(),
                include_ignored: true,
            },
        )
        .await
        .expect("list ignored with ignored");
    assert_eq!(paths(&ignored_view), vec!["ignored/hidden.txt"]);
    assert!(ignored_view[0].ignored);

    let error = listing
        .list_directory(
            root,
            DirectoryQuery {
                directory: "missing".to_owned(),
                include_ignored: false,
            },
        )
        .await
        .expect_err("missing directory");
    assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");

    for invalid in ["../outside", ".git", ".git/info"] {
        let error = listing
            .list_directory(
                root,
                DirectoryQuery {
                    directory: invalid.to_owned(),
                    include_ignored: false,
                },
            )
            .await
            .expect_err("invalid directory");
        assert!(
            matches!(error, FilesError::InvalidPath { .. }),
            "{invalid}: {error:?}"
        );
    }
}

#[tokio::test]
async fn lists_directory_skips_links_inside_the_root() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "folder/file.txt", "content");
    link_directory(&root.join("folder"), &root.join("alias"));

    let entries = files()
        .listing()
        .list_directory(
            root,
            DirectoryQuery {
                directory: String::new(),
                include_ignored: true,
            },
        )
        .await
        .expect("list root");
    assert_eq!(paths(&entries), vec!["folder"]);
}

#[tokio::test]
async fn lists_directory_and_files_skip_external_links() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    let outside = outside_dir();
    write(outside.path(), "secret.txt", "secret");
    write(root, "visible.txt", "visible");
    link_directory(outside.path(), &root.join("escape"));

    let files = files();
    let listing = files.listing();

    let entries = listing
        .list_directory(
            root,
            DirectoryQuery {
                directory: String::new(),
                include_ignored: true,
            },
        )
        .await
        .expect("list root");
    assert_eq!(paths(&entries), vec!["visible.txt"]);

    let listed = listing
        .list_files(root, ListFilesQuery::default())
        .await
        .expect("list files");
    assert_eq!(listed, vec!["visible.txt"]);
    let listed = listing
        .list_files(
            root,
            ListFilesQuery {
                include_ignored: true,
            },
        )
        .await
        .expect("list all files");
    assert_eq!(listed, vec!["visible.txt"]);
}

fn write_ignore_tree(root: &Path, with_git: bool) {
    write(root, ".gitignore", "ignored/\n*.log\n");
    write(root, "nested/.gitignore", "generated/\n*.tmp\n");
    write(root, "keep.txt", "keep");
    write(root, "ignored/hidden.txt", "hidden");
    write(root, "root.log", "log");
    write(root, "nested/main.ts", "main");
    write(root, "nested/notes.md", "notes");
    write(root, "nested/generated/gen.ts", "generated");
    write(root, "nested/cache.tmp", "cache");
    write(root, ".hidden-file", "hidden");
    write(root, "excluded.txt", "excluded");
    if with_git {
        write(root, ".git/info/exclude", "excluded.txt\n");
        write(root, ".git/config", "data");
    }
}

#[tokio::test]
async fn lists_files_on_git_and_non_git_trees_with_ignore_files() {
    let directory = TempDir::new().expect("temp directory");
    let git_root = directory.path().join("with-git");
    let plain_root = directory.path().join("without-git");
    write_ignore_tree(&git_root, true);
    write_ignore_tree(&plain_root, false);

    let files = files();
    let listing = files.listing();

    let git_visible = listing
        .list_files(&git_root, ListFilesQuery::default())
        .await
        .expect("list git files");
    let expected_git_visible = vec![
        ".gitignore",
        ".hidden-file",
        "keep.txt",
        "nested/.gitignore",
        "nested/main.ts",
        "nested/notes.md",
    ];
    assert_eq!(git_visible, expected_git_visible);
    assert!(git_visible.iter().all(|path| !path.contains('\\')));

    let git_all = listing
        .list_files(
            &git_root,
            ListFilesQuery {
                include_ignored: true,
            },
        )
        .await
        .expect("list all git files");
    let expected_all = vec![
        ".gitignore",
        ".hidden-file",
        "excluded.txt",
        "ignored/hidden.txt",
        "keep.txt",
        "nested/.gitignore",
        "nested/cache.tmp",
        "nested/generated/gen.ts",
        "nested/main.ts",
        "nested/notes.md",
        "root.log",
    ];
    assert_eq!(git_all, expected_all);
    assert!(git_all.iter().all(|path| !path.contains('\\')));

    let plain_visible = listing
        .list_files(&plain_root, ListFilesQuery::default())
        .await
        .expect("list non-git files");
    let mut expected_plain_visible = expected_git_visible.clone();
    expected_plain_visible.insert(2, "excluded.txt");
    assert_eq!(plain_visible, expected_plain_visible);

    let plain_all = listing
        .list_files(
            &plain_root,
            ListFilesQuery {
                include_ignored: true,
            },
        )
        .await
        .expect("list all non-git files");
    assert_eq!(plain_all, expected_all);

    let missing = directory.path().join("missing");
    let error = listing
        .list_files(&missing, ListFilesQuery::default())
        .await
        .expect_err("missing root");
    assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");

    let not_directory = git_root.join("keep.txt");
    let error = listing
        .list_files(&not_directory, ListFilesQuery::default())
        .await
        .expect_err("root is a file");
    assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");
}

#[tokio::test]
async fn ignores_dot_ignore_files_prunes_non_git_noise_and_sorts_by_locale() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, ".ignore", "notes.txt\n");
    write(root, "notes.txt", "visible");
    write(root, "Zebra.ts", "z");
    write(root, "apple.ts", "a");
    write(root, "node_modules/pkg/index.js", "noise");
    write(root, "dist/app.js", "noise");
    write(root, "build/app.js", "noise");
    write(root, "coverage/lcov.info", "noise");
    write(root, ".venv/lib/python.py", "noise");
    write(root, "src/main.ts", "main");

    let files = files();
    let listing = files.listing();
    let listed = listing
        .list_files(root, ListFilesQuery::default())
        .await
        .expect("list non-git files");
    assert!(listed.contains(&"notes.txt".to_owned()), "{listed:?}");
    assert!(listed.contains(&"src/main.ts".to_owned()), "{listed:?}");
    assert_eq!(
        listed,
        vec![
            ".ignore",
            "Zebra.ts",
            "apple.ts",
            "notes.txt",
            "src/main.ts"
        ]
    );
    let listed_all = listing
        .list_files(
            root,
            ListFilesQuery {
                include_ignored: true,
            },
        )
        .await
        .expect("list all non-git files");
    assert!(listed_all
        .iter()
        .all(|path| !path.starts_with("node_modules/")
            && !path.starts_with("dist/")
            && !path.starts_with("build/")
            && !path.starts_with("coverage/")
            && !path.starts_with(".venv/")));

    let entries = listing
        .list_directory(root, DirectoryQuery::default())
        .await
        .expect("list root");
    let names: Vec<&str> = entries
        .iter()
        .filter(|entry| entry.path.ends_with(".ts"))
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(names, vec!["apple.ts", "Zebra.ts"]);

    std::fs::create_dir_all(root.join(".git")).expect("git folder");
    let listed_git = listing
        .list_files(root, ListFilesQuery::default())
        .await
        .expect("list git files");
    assert!(listed_git
        .iter()
        .any(|path| path == "node_modules/pkg/index.js"));
    assert!(listed_git.contains(&"notes.txt".to_owned()));
}

#[tokio::test]
async fn lists_files_skip_external_links_in_the_tree() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    let outside = outside_dir();
    write(outside.path(), "secret.txt", "secret");
    write(root, "keep.txt", "keep");
    link_directory(outside.path(), &root.join("escape"));

    let files = files();
    let listed = files
        .listing()
        .list_files(root, ListFilesQuery::default())
        .await
        .expect("list files");
    assert_eq!(listed, vec!["keep.txt"]);

    let listed = files
        .listing()
        .list_files(
            root,
            ListFilesQuery {
                include_ignored: true,
            },
        )
        .await
        .expect("list all files");
    assert_eq!(listed, vec!["keep.txt"]);
}

#[tokio::test]
async fn cloned_handles_share_the_module() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "file.txt", "content");

    let files = files();
    let clone = files.clone();
    let bytes = clone
        .reader()
        .read_file(root, "file.txt")
        .await
        .expect("read through clone");
    assert_eq!(bytes.path, "file.txt");
    assert!(matches!(bytes.content, CodeFileContent::Text { .. }));
    let listed = files
        .listing()
        .list_files(root, ListFilesQuery::default())
        .await
        .expect("list through original");
    assert_eq!(listed, vec!["file.txt"]);
}
