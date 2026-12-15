//! Safe bounded reads and classification of working tree files.

use std::io;
use std::path::Path;

use plangent_utils::paths::resolve_code_path;
use tokio::fs::File;
use tokio::io::AsyncReadExt;

use crate::api::Files;
use crate::contract::{
    CodeFile, CodeFileContent, FilesError, FilesResult, ReadBytesOutcome, Reader,
};

/// Implementation of bounded reads and content classification.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FileReader;

impl Reader for FileReader {
    async fn read_bytes(
        &self,
        root: &Path,
        target: &str,
        max_bytes: u64,
    ) -> FilesResult<ReadBytesOutcome> {
        read_bytes(root, target, max_bytes).await
    }

    async fn read_file(&self, root: &Path, target: &str) -> FilesResult<CodeFile> {
        read_file(root, target).await
    }

    fn is_binary(&self, bytes: &[u8]) -> bool {
        is_binary(bytes)
    }

    fn image_mime(&self, path: &str) -> Option<&'static str> {
        image_mime(path)
    }
}

async fn read_bytes(root: &Path, target: &str, max_bytes: u64) -> FilesResult<ReadBytesOutcome> {
    let resolved = resolve_code_path(root, target, false)?;
    let mut file = match File::open(&resolved.full).await {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            // On Windows opening a directory fails with access denied before the
            // handle is available; report it as a non-regular file, like Unix.
            if tokio::fs::metadata(&resolved.full)
                .await
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
            {
                return Err(FilesError::NotAFile);
            }
            return Err(map_io_error(error, "File not found"));
        }
        Err(error) => return Err(map_io_error(error, "File not found")),
    };

    let metadata = file
        .metadata()
        .await
        .map_err(|error| map_io_error(error, "File not found"))?;
    if !metadata.is_file() {
        return Err(FilesError::NotAFile);
    }

    let path = resolved.relative;
    let size = metadata.len();
    if size > max_bytes {
        return Ok(ReadBytesOutcome::TooLarge { path, size });
    }

    // Read at most `max_bytes + 1` bytes from the open descriptor: one spare
    // byte detects growth after the metadata check.
    let max_usize = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let limit = max_usize.saturating_add(1);
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    while bytes.len() < limit {
        let remaining = limit - bytes.len();
        let to_read = remaining.min(chunk.len());
        let read = file
            .read(&mut chunk[..to_read])
            .await
            .map_err(|error| map_io_error(error, "File not found"))?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }

    if bytes.len() > max_usize {
        return Ok(ReadBytesOutcome::TooLarge {
            path,
            size: bytes.len() as u64,
        });
    }

    let size = bytes.len() as u64;
    Ok(ReadBytesOutcome::Bytes { path, size, bytes })
}

async fn read_file(root: &Path, target: &str) -> FilesResult<CodeFile> {
    match read_bytes(root, target, Files::MAX_FILE_SIZE).await? {
        ReadBytesOutcome::TooLarge { path, size } => Ok(CodeFile {
            path,
            size,
            content: CodeFileContent::TooLarge,
        }),
        ReadBytesOutcome::Bytes { path, size, bytes } => {
            let content = if let Some(mime) = image_mime(&path) {
                CodeFileContent::Image {
                    mime: mime.to_owned(),
                }
            } else if is_binary(&bytes) {
                CodeFileContent::Binary
            } else {
                match String::from_utf8(bytes) {
                    Ok(content) => CodeFileContent::Text { content },
                    Err(_) => CodeFileContent::Binary,
                }
            };
            Ok(CodeFile {
                path,
                size,
                content,
            })
        }
    }
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

fn image_mime(path: &str) -> Option<&'static str> {
    let extension = Path::new(path).extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("png") {
        Some("image/png")
    } else if extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg") {
        Some("image/jpeg")
    } else if extension.eq_ignore_ascii_case("svg") {
        Some("image/svg+xml")
    } else if extension.eq_ignore_ascii_case("gif") {
        Some("image/gif")
    } else if extension.eq_ignore_ascii_case("webp") {
        Some("image/webp")
    } else {
        None
    }
}

fn map_io_error(error: io::Error, not_found_message: &str) -> FilesError {
    if FilesError::is_access_denied(&error) {
        return FilesError::PermissionDenied {
            message: error.to_string(),
        };
    }
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => FilesError::NotFound {
            message: not_found_message.to_owned(),
        },
        _ => FilesError::Io {
            message: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn reader() -> FileReader {
        FileReader
    }

    #[test]
    fn detects_binary_content_by_nul_and_utf8() {
        assert!(!reader().is_binary(b""));
        assert!(!reader().is_binary(b"plain text\r\n"));
        assert!(!reader().is_binary("чай".as_bytes()));
        assert!(reader().is_binary(b"text\0with nul"));
        assert!(reader().is_binary(&[0xff, 0xfe]));
    }

    #[test]
    fn maps_image_extensions_case_insensitively() {
        assert_eq!(reader().image_mime("image.png"), Some("image/png"));
        assert_eq!(reader().image_mime("dir/PHOTO.JPG"), Some("image/jpeg"));
        assert_eq!(reader().image_mime("photo.JpEg"), Some("image/jpeg"));
        assert_eq!(reader().image_mime("vector.SVG"), Some("image/svg+xml"));
        assert_eq!(reader().image_mime("animation.gif"), Some("image/gif"));
        assert_eq!(reader().image_mime("picture.webp"), Some("image/webp"));
        assert_eq!(reader().image_mime("notes.txt"), None);
        assert_eq!(reader().image_mime("README"), None);
        assert_eq!(reader().image_mime(".png"), None);
    }

    #[test]
    fn maps_io_error_kinds() {
        assert!(matches!(
            map_io_error(io::Error::from(io::ErrorKind::NotFound), "File not found"),
            FilesError::NotFound { .. }
        ));
        assert!(matches!(
            map_io_error(
                io::Error::from(io::ErrorKind::NotADirectory),
                "File not found"
            ),
            FilesError::NotFound { .. }
        ));
        assert!(matches!(
            map_io_error(
                io::Error::from(io::ErrorKind::PermissionDenied),
                "File not found"
            ),
            FilesError::PermissionDenied { .. }
        ));
        assert!(matches!(
            map_io_error(io::Error::other("boom"), "File not found"),
            FilesError::Io { .. }
        ));
    }

    #[tokio::test]
    async fn read_bytes_bounds_size_and_reports_missing_paths() {
        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        std::fs::write(root.join("file.txt"), b"12345").expect("write file");

        match reader()
            .read_bytes(root, "file.txt", 5)
            .await
            .expect("read")
        {
            ReadBytesOutcome::Bytes { path, size, bytes } => {
                assert_eq!(path, "file.txt");
                assert_eq!(size, 5);
                assert_eq!(bytes, b"12345");
            }
            ReadBytesOutcome::TooLarge { .. } => panic!("file fits the limit"),
        }

        match reader()
            .read_bytes(root, "file.txt", 4)
            .await
            .expect("read")
        {
            ReadBytesOutcome::TooLarge { path, size } => {
                assert_eq!(path, "file.txt");
                assert_eq!(size, 5);
            }
            ReadBytesOutcome::Bytes { .. } => panic!("file exceeds the limit"),
        }

        let error = reader()
            .read_bytes(root, "missing.txt", 10)
            .await
            .expect_err("missing file");
        assert!(matches!(error, FilesError::NotFound { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn read_file_classifies_content_and_rejects_non_files() {
        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        std::fs::write(root.join("text.txt"), "one\r\nчай").expect("write");
        std::fs::write(root.join("image.PNG"), [0u8, 1, 2]).expect("write");
        std::fs::write(root.join("binary.bin"), [0xff, 0xfe]).expect("write");
        std::fs::create_dir(root.join(".git")).expect("git directory");
        std::fs::write(root.join(".git/config"), "data").expect("write");
        std::fs::create_dir(root.join("folder")).expect("folder");

        let text = reader().read_file(root, "text.txt").await.expect("text");
        assert_eq!(text.path, "text.txt");
        assert_eq!(text.size, "one\r\nчай".len() as u64);
        assert!(matches!(
            text.content,
            CodeFileContent::Text { ref content } if content == "one\r\nчай"
        ));

        let image = reader().read_file(root, "image.PNG").await.expect("image");
        assert!(matches!(
            image.content,
            CodeFileContent::Image { ref mime } if mime == "image/png"
        ));

        let binary = reader()
            .read_file(root, "binary.bin")
            .await
            .expect("binary");
        assert!(matches!(binary.content, CodeFileContent::Binary));

        let error = reader()
            .read_file(root, "folder")
            .await
            .expect_err("directory");
        assert!(matches!(error, FilesError::NotAFile), "{error:?}");

        let error = reader()
            .read_file(root, ".git/config")
            .await
            .expect_err("git path");
        assert!(matches!(error, FilesError::InvalidPath { .. }), "{error:?}");

        let error = reader()
            .read_file(root, "../outside")
            .await
            .expect_err("escape");
        assert!(matches!(error, FilesError::InvalidPath { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn read_file_reports_too_large_files() {
        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        let size = Files::MAX_FILE_SIZE + 1;
        std::fs::write(root.join("large.txt"), vec![b'x'; size as usize]).expect("write");

        let file = reader().read_file(root, "large.txt").await.expect("read");
        assert_eq!(file.path, "large.txt");
        assert_eq!(file.size, size);
        assert!(matches!(file.content, CodeFileContent::TooLarge));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reports_permission_denied_when_the_os_enforces_it() {
        use std::os::unix::fs::PermissionsExt;

        let directory = TempDir::new().expect("temp directory");
        let root = directory.path();
        let file = root.join("locked.txt");
        std::fs::write(&file, "secret").expect("write");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000))
            .expect("remove permissions");

        let result = reader().read_file(root, "locked.txt").await;
        let restored = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644));
        restored.expect("restore permissions");

        // Running as root bypasses file permissions; only check enforced denials.
        if let Err(error) = result {
            assert!(
                matches!(error, FilesError::PermissionDenied { .. }),
                "{error:?}"
            );
        }
    }
}
