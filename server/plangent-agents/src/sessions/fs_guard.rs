//! Symlink-safe filesystem target resolution for ACP `fs/*` callbacks.
//!
//! The link chain is resolved exactly once before authorization; after the
//! developer approves, the same physical path is read or written. Swapping a
//! link while waiting for approval therefore cannot redirect the operation.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// Joins a request path to the session working directory (`path.resolve`).
pub fn resolve_request_path(cwd: &Path, request_path: &str) -> PathBuf {
    let requested = Path::new(request_path);
    if requested.is_absolute() {
        lexical_normalize(requested)
    } else {
        lexical_normalize(&cwd.join(requested))
    }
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

/// Resolves all existing ancestors through symlinks and appends the remaining
/// non-existing path components, matching the Node `resolvePhysicalTarget`
/// helper. Fails on I/O errors other than `NotFound`/`NotADirectory`.
pub fn resolve_physical_target(target: &Path) -> std::io::Result<PathBuf> {
    let resolved = if target.is_absolute() {
        lexical_normalize(target)
    } else {
        lexical_normalize(&std::env::current_dir()?.join(target))
    };
    let mut ancestor = resolved.clone();
    let mut suffix: Vec<OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&ancestor) {
            Ok(real) => {
                let mut result = real;
                for part in suffix.iter().rev() {
                    result.push(part);
                }
                return Ok(result);
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.kind() == std::io::ErrorKind::NotADirectory =>
            {
                let parent = match ancestor.parent() {
                    Some(parent) if parent != ancestor => parent.to_path_buf(),
                    _ => return Ok(resolved),
                };
                if let Some(name) = ancestor.file_name() {
                    suffix.push(name.to_os_string());
                }
                ancestor = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_paths_are_resolved_against_the_session_cwd() {
        let cwd = Path::new("/tmp/work");
        assert_eq!(
            resolve_request_path(cwd, "src/main.rs"),
            PathBuf::from("/tmp/work/src/main.rs")
        );
        assert_eq!(
            resolve_request_path(cwd, "../outside.txt"),
            PathBuf::from("/tmp/outside.txt")
        );
        assert_eq!(
            resolve_request_path(cwd, "/etc/hosts"),
            PathBuf::from("/etc/hosts")
        );
    }

    #[test]
    fn existing_symlink_resolves_to_physical_target_and_missing_children_keep_suffix() {
        let temp = tempfile::tempdir().expect("temp dir");
        let real_dir = temp.path().join("real");
        std::fs::create_dir_all(&real_dir).expect("real dir");
        let real_file = real_dir.join("data.txt");
        std::fs::write(&real_file, "secret").expect("write file");
        let link = temp.path().join("link.txt");
        if try_symlink_file(&real_file, &link) {
            let resolved = resolve_physical_target(&link).expect("resolve link");
            assert_eq!(
                resolved,
                std::fs::canonicalize(&real_file).expect("canonical file")
            );
        }
        let missing = resolve_physical_target(&temp.path().join("real/missing/new.txt"))
            .expect("resolve missing");
        assert!(missing.ends_with(Path::new("real/missing/new.txt")));
        assert_eq!(
            missing,
            std::fs::canonicalize(&real_dir)
                .expect("canonical dir")
                .join("missing")
                .join("new.txt")
        );
    }

    #[cfg(unix)]
    fn try_symlink_file(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn try_symlink_file(target: &Path, link: &Path) -> bool {
        std::os::windows::fs::symlink_file(target, link).is_ok()
    }

    #[cfg(not(any(unix, windows)))]
    fn try_symlink_file(_target: &Path, _link: &Path) -> bool {
        false
    }
}
