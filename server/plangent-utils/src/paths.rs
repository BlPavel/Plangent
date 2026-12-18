//! Path containment, normalization and validation inside a working tree root.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::os::HostOs;

#[derive(Debug, Error)]
pub enum PathError {
    /// Путь содержит `\0`, выходит за пределы корня, ведёт через внешний симлинк
    /// или нарушает запрет на сегменты (например, `.git`).
    #[error("{message}")]
    InvalidPath { message: String },
    /// Корень не существует или не является директорией.
    #[error("{message}")]
    NotFound { message: String },
    /// Нет прав на чтение метаданных или проход через родительский каталог (HTTP 403).
    #[error("{message}")]
    PermissionDenied { message: String },
    /// Ошибка файловой системы при чтении метаданных или `canonicalize`.
    #[error("{message}")]
    Io { message: String },
}

pub type PathResult<T> = Result<T, PathError>;

/// Канонизированный корень рабочего дерева (без Windows verbatim-префикса `\\?\`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RootPath(PathBuf);

impl RootPath {
    /// Проверяет, что путь существует и является директорией, канонизирует и нормализует его.
    pub fn resolve(path: &Path) -> PathResult<Self> {
        canonical_root(path).map(Self)
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// Проверенный путь внутри корня.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPath {
    /// Абсолютный путь на ФС в хостовом формате (без `\\?\` на Windows).
    pub full: PathBuf,
    /// Относительный путь в POSIX-формате (`/`), пустая строка для самого корня.
    pub relative: String,
}

/// Снимает Windows verbatim-префикс `\\?\` и `\\?\UNC\` (no-op на Unix).
pub fn to_host_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

/// Сравнивает два пути с учётом правил регистра текущей ОС (`HostOs::current()`).
pub fn same_path(left: &Path, right: &Path) -> bool {
    let left = to_host_path(left);
    let right = to_host_path(right);
    if HostOs::current().is_case_insensitive_paths() {
        let left: Vec<String> = left
            .components()
            .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        let right: Vec<String> = right
            .components()
            .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        left == right
    } else {
        left.components().eq(right.components())
    }
}

/// Разрешает `target` внутри `root`: запрещает `\0`, проверяет лексический containment
/// и `realpath` ближайшего существующего предка. Допускает корень и несуществующий лист.
pub fn resolve_contained_path(root: &Path, target: &str) -> PathResult<ResolvedPath> {
    if target.contains('\0') {
        return Err(PathError::InvalidPath {
            message: "Invalid project path".to_string(),
        });
    }

    let base = canonical_root(root)?;
    let cleaned = target.replace('\\', "/");
    let target = normalize_lexically(&base.join(cleaned));

    let relative = relative_posix(&target, &base).ok_or_else(outside_error)?;

    let mut ancestor = target.clone();
    loop {
        match fs::symlink_metadata(&ancestor) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => match ancestor.parent() {
                Some(parent) if parent != ancestor => ancestor = parent.to_path_buf(),
                _ => return Err(outside_error()),
            },
            Err(error) => return Err(path_io_error(error)),
        }
    }

    let real_ancestor = fs::canonicalize(&ancestor).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => PathError::NotFound {
            message: format!("Path not found: {}", ancestor.display()),
        },
        _ => path_io_error(error),
    })?;
    let real_ancestor = to_host_path(&real_ancestor);
    if relative_posix(&real_ancestor, &base).is_none() {
        return Err(outside_error());
    }

    Ok(ResolvedPath {
        full: target,
        relative,
    })
}

/// Разрешает путь для чтения кода: поверх `resolve_contained_path` запрещает сегмент `.git`
/// (без учёта регистра) и пустой относительный путь, если `allow_root == false`.
pub fn resolve_code_path(root: &Path, target: &str, allow_root: bool) -> PathResult<ResolvedPath> {
    let resolved = resolve_contained_path(root, target)?;
    if !allow_root && resolved.relative.is_empty() {
        return Err(invalid_code_path());
    }
    if resolved
        .relative
        .split('/')
        .any(|segment| segment.to_lowercase() == ".git")
    {
        return Err(invalid_code_path());
    }
    Ok(resolved)
}

fn outside_error() -> PathError {
    PathError::InvalidPath {
        message: "Path outside project".to_string(),
    }
}

fn invalid_code_path() -> PathError {
    PathError::InvalidPath {
        message: "Invalid code path".to_string(),
    }
}

fn canonical_root(root: &Path) -> PathResult<PathBuf> {
    let metadata = fs::metadata(root).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => PathError::NotFound {
            message: format!("Project root not found: {}", root.display()),
        },
        _ => path_io_error(error),
    })?;
    if !metadata.is_dir() {
        return Err(PathError::NotFound {
            message: format!("Project root is not a directory: {}", root.display()),
        });
    }
    let canonical = fs::canonicalize(root).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => PathError::NotFound {
            message: format!("Project root not found: {}", root.display()),
        },
        _ => path_io_error(error),
    })?;
    Ok(to_host_path(&canonical))
}

fn path_io_error(error: io::Error) -> PathError {
    if is_access_denied(&error) {
        return PathError::PermissionDenied {
            message: error.to_string(),
        };
    }
    PathError::Io {
        message: error.to_string(),
    }
}

fn is_access_denied(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        // ERROR_SHARING_VIOLATION: another process holds the path without sharing.
        if error.raw_os_error() == Some(32) {
            return true;
        }
    }
    false
}

/// Collapses dot and parent components of a rooted path without querying the filesystem.
pub fn normalize_lexically(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn relative_posix(target: &Path, base: &Path) -> Option<String> {
    let target_components: Vec<Component<'_>> = target.components().collect();
    let base_components: Vec<Component<'_>> = base.components().collect();
    if target_components.len() < base_components.len() {
        return None;
    }

    let case_insensitive = HostOs::current().is_case_insensitive_paths();
    for (target_component, base_component) in target_components.iter().zip(base_components.iter()) {
        if !component_eq(*target_component, *base_component, case_insensitive) {
            return None;
        }
    }

    let mut relative = Vec::new();
    for component in &target_components[base_components.len()..] {
        match component {
            Component::Normal(name) => relative.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(relative.join("/"))
}

fn component_eq(left: Component<'_>, right: Component<'_>, case_insensitive: bool) -> bool {
    if case_insensitive {
        left.as_os_str().to_string_lossy().to_lowercase()
            == right.as_os_str().to_string_lossy().to_lowercase()
    } else {
        left.as_os_str() == right.as_os_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_paths_inside_root() {
        let root = tempfile::tempdir().unwrap();
        let canonical_root = to_host_path(&fs::canonicalize(root.path()).unwrap());
        let resolved = resolve_contained_path(root.path(), "nested/missing.txt").unwrap();
        assert_eq!(resolved.relative, "nested/missing.txt");
        assert!(resolved.full.starts_with(&canonical_root));

        let root_path = resolve_contained_path(root.path(), "").unwrap();
        assert_eq!(root_path.relative, "");
        assert!(same_path(&root_path.full, &canonical_root));
    }

    #[test]
    fn rejects_escapes_and_nul() {
        let root = tempfile::tempdir().unwrap();
        for target in ["../outside", "..\\outside", "a/../../outside"] {
            let error = resolve_contained_path(root.path(), target).unwrap_err();
            assert!(matches!(error, PathError::InvalidPath { .. }));
        }
        let error = resolve_contained_path(root.path(), "bad\0path").unwrap_err();
        assert!(matches!(error, PathError::InvalidPath { .. }));
    }

    #[test]
    fn maps_permission_errors_to_permission_denied() {
        assert!(matches!(
            path_io_error(io::Error::from(io::ErrorKind::PermissionDenied)),
            PathError::PermissionDenied { .. }
        ));
        assert!(matches!(
            path_io_error(io::Error::other("boom")),
            PathError::Io { .. }
        ));
    }

    #[test]
    fn rejects_missing_root() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing");
        assert!(matches!(
            RootPath::resolve(&missing),
            Err(PathError::NotFound { .. })
        ));
        let file = root.path().join("file.txt");
        fs::write(&file, "x").unwrap();
        assert!(matches!(
            resolve_contained_path(&file, "x"),
            Err(PathError::NotFound { .. })
        ));
    }

    #[test]
    fn code_paths_forbid_git_and_root() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            resolve_code_path(root.path(), "", false),
            Err(PathError::InvalidPath { .. })
        ));
        assert!(resolve_code_path(root.path(), "", true).is_ok());
        assert!(matches!(
            resolve_code_path(root.path(), ".git/config", true),
            Err(PathError::InvalidPath { .. })
        ));
        assert!(matches!(
            resolve_code_path(root.path(), "nested/.GIT/HEAD", true),
            Err(PathError::InvalidPath { .. })
        ));
        assert!(resolve_code_path(root.path(), "src/main.rs", false).is_ok());
    }

    #[test]
    fn relative_path_is_posix() {
        let root = tempfile::tempdir().unwrap();
        let resolved = resolve_code_path(root.path(), "a/b/c.rs", false).unwrap();
        assert_eq!(resolved.relative, "a/b/c.rs");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
        let error = resolve_contained_path(root.path(), "escape/missing.txt").unwrap_err();
        assert!(matches!(error, PathError::InvalidPath { .. }));
    }

    #[cfg(windows)]
    #[test]
    fn strips_windows_verbatim_prefix() {
        assert_eq!(
            to_host_path(Path::new(r"\\?\C:\work\tree")),
            PathBuf::from(r"C:\work\tree")
        );
        assert_eq!(
            to_host_path(Path::new(r"\\?\UNC\server\share\tree")),
            PathBuf::from(r"\\server\share\tree")
        );
    }

    #[cfg(windows)]
    #[test]
    fn same_path_is_case_insensitive_on_windows() {
        assert!(same_path(
            Path::new(r"C:\Work\Tree"),
            Path::new(r"c:\work\tree")
        ));
        assert!(!same_path(
            Path::new(r"C:\Work\Tree"),
            Path::new(r"C:\Work\Other")
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn same_path_is_case_sensitive_on_unix() {
        assert!(same_path(Path::new("/Work/Tree"), Path::new("/Work/Tree")));
        assert!(!same_path(Path::new("/Work/Tree"), Path::new("/work/tree")));
    }

    #[test]
    fn serializes_resolved_path_in_camel_case() {
        let resolved = ResolvedPath {
            full: PathBuf::from("/work/tree/a.rs"),
            relative: "a.rs".to_string(),
        };
        let json = serde_json::to_string(&resolved).unwrap();
        assert!(json.contains("\"full\""));
        assert!(json.contains("\"relative\""));
    }
}
