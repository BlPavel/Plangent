//! Pinned ACP adapter resolution and installation into `data/adapters/`.
//!
//! `npx --yes pkg@1.2.3` keeps multiple wrapper processes and asks the registry
//! on every start. Pinned adapters are installed once into the data folder and
//! started through `node <installed bin>` directly; anything else (unpinned, a
//! non-npx launcher, or a failed install) still goes through the original
//! command.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;

use crate::acp::process::run_captured;
use crate::acp::process::tail_chars;

/// Parsed pinned `npx` package reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedAdapter {
    /// npm package name (optionally scoped).
    pub package: String,
    /// Version pinned after `@`.
    pub version: String,
    /// Remaining arguments after the package spec.
    pub rest: Vec<String>,
}

/// Validates an npm package name: optional `@scope/name` with safe segments
/// and no path separators/backslashes/dots traversal.
pub fn valid_package_name(name: &str) -> bool {
    fn valid_segment(segment: &str) -> bool {
        !segment.is_empty()
            && segment != "."
            && segment != ".."
            && segment.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | '~')
            })
    }
    if let Some(rest) = name.strip_prefix('@') {
        let mut parts = rest.split('/');
        let Some(scope) = parts.next() else {
            return false;
        };
        let Some(package) = parts.next() else {
            return false;
        };
        parts.next().is_none() && valid_segment(scope) && valid_segment(package)
    } else {
        !name.contains('/') && !name.contains('@') && valid_segment(name)
    }
}

/// Validates a version/tag token accepted by managed npm installs
/// (`latest`, `1.2.3`, `^1.0.0` is intentionally rejected because only plain
/// token characters are accepted by the original regex).
pub fn valid_install_version(version: &str) -> bool {
    let mut chars = version.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    chars.all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '+' | '-')
    })
}

fn basename(command: &str) -> &str {
    command.rsplit(['/', '\\']).next().unwrap_or(command)
}

fn npx_name(command: &str) -> bool {
    let name = basename(command.trim());
    name.eq_ignore_ascii_case("npx") || name.eq_ignore_ascii_case("npx.cmd")
}

/// Parses `npx --yes <package>@<numeric-version> [rest]`.
pub fn pinned_adapter(command: &str, args: &[String]) -> Option<PinnedAdapter> {
    if !npx_name(command) {
        return None;
    }
    if !matches!(args.first().map(String::as_str), Some("--yes") | Some("-y")) {
        return None;
    }
    let spec = args.get(1)?;
    let split_at = spec.rfind('@')?;
    if split_at == 0 {
        return None;
    }
    let package = &spec[..split_at];
    let version = &spec[split_at + 1..];
    if !valid_package_name(package) || !valid_install_version(version) {
        return None;
    }
    let first = version.chars().next()?;
    if !first.is_ascii_digit() {
        return None;
    }
    Some(PinnedAdapter {
        package: package.to_string(),
        version: version.to_string(),
        rest: args[2..].to_vec(),
    })
}

/// The package's JS bin inside an install folder, or `None` when it is missing
/// or not a node script.
pub fn bin_entry(dir: &Path, package: &str) -> Option<PathBuf> {
    let package_dir = dir.join("node_modules").join(package);
    let manifest = std::fs::read_to_string(package_dir.join("package.json")).ok()?;
    let parsed: Value = serde_json::from_str(&manifest).ok()?;
    let short_name = package.rsplit('/').next().unwrap_or(package);
    let bin_value = parsed.get("bin")?;
    let relative = match bin_value {
        Value::String(path) => Some(path.clone()),
        Value::Object(map) => map
            .get(short_name)
            .and_then(Value::as_str)
            .or_else(|| map.values().find_map(Value::as_str))
            .map(str::to_string),
        _ => None,
    }?;
    let relative_path = Path::new(&relative);
    if relative_path.is_absolute()
        || relative_path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::Prefix(_)))
    {
        return None;
    }
    let file = package_dir.join(relative_path);
    let lower = file.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(".js") || lower.ends_with(".mjs") || lower.ends_with(".cjs") {
        return file.is_file().then_some(file);
    }
    let head = std::fs::read_to_string(&file).ok()?;
    let first_line = head.lines().next().unwrap_or("");
    let shebang_node = first_line.starts_with("#!")
        && first_line
            .split(|character: char| !character.is_ascii_alphanumeric())
            .any(|word| word == "node");
    (shebang_node && file.is_file()).then_some(file)
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

fn adapter_dir(data_dir: &Path, spec: &PinnedAdapter) -> PathBuf {
    let root = data_dir.join("adapters");
    let folder = format!("{}@", spec.package.replace('/', "+"));
    root.join(format!("{folder}{}", spec.version))
}

async fn install_pinned(
    spec: &PinnedAdapter,
    env: &BTreeMap<String, String>,
    data_dir: &Path,
) -> Result<PathBuf, String> {
    let dir = adapter_dir(data_dir, spec);
    if let Some(entry) = bin_entry(&dir, &spec.package) {
        return Ok(entry);
    }
    let root = data_dir.join("adapters");
    std::fs::create_dir_all(&root)
        .map_err(|error| format!("Не удалось создать папку адаптеров: {error}"))?;
    // Installed next to the final folder and renamed only when complete, so a
    // crash never leaves a half install.
    let temp = PathBuf::from(format!(
        "{}.tmp-{}-{}",
        dir.display(),
        std::process::id(),
        now_millis()
    ));
    std::fs::create_dir_all(&temp)
        .map_err(|error| format!("Не удалось создать временную папку адаптера: {error}"))?;
    let result: Result<(), String> = async {
        let args = vec![
            "install".to_string(),
            "--prefix".to_string(),
            temp.display().to_string(),
            "--no-save".to_string(),
            "--no-package-lock".to_string(),
            "--no-audit".to_string(),
            "--no-fund".to_string(),
            "--omit=dev".to_string(),
            "--loglevel=error".to_string(),
            format!("{}@{}", spec.package, spec.version),
        ];
        let output = run_captured(
            "npm",
            &args,
            env,
            Some(&std::env::temp_dir()),
            Duration::from_secs(300),
            "npm install не уложился в 5 минут",
        )
        .await?;
        if output.code != Some(0) {
            let code = output
                .code
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_string());
            return Err(format!(
                "npm install завершился ({code}). {}",
                tail_chars(output.stderr.trim(), 2000)
            ));
        }
        if bin_entry(&temp, &spec.package).is_none() {
            return Err(format!(
                "В пакете {} нет node-скрипта для запуска",
                spec.package
            ));
        }
        if let Err(error) = std::fs::rename(&temp, &dir) {
            if bin_entry(&dir, &spec.package).is_none() {
                return Err(format!("Не удалось установить адаптер: {error}"));
            }
        }
        Ok(())
    }
    .await;
    let _ = std::fs::remove_dir_all(&temp);
    result?;
    bin_entry(&dir, &spec.package)
        .ok_or_else(|| format!("В пакете {} нет node-скрипта для запуска", spec.package))
}

type InstallLocks = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;

fn install_locks() -> &'static InstallLocks {
    static LOCKS: OnceLock<InstallLocks> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Resolves a configured adapter launch: for pinned `npx` packages installs
/// the exact version under `data/adapters/` and returns
/// `node <installed bin> [rest]`; otherwise keeps the original command (also
/// as fallback when installation fails).
pub async fn resolve_adapter(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    data_dir: &Path,
) -> (String, Vec<String>) {
    let Some(spec) = pinned_adapter(command, args) else {
        return (command.to_string(), args.to_vec());
    };
    let key = format!("{}|{}@{}", data_dir.display(), spec.package, spec.version);
    let lock = {
        let mut locks = install_locks().lock().expect("adapter install locks mutex");
        Arc::clone(
            locks
                .entry(key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    };
    let _guard = lock.lock().await;
    let dir = adapter_dir(data_dir, &spec);
    if let Some(entry) = bin_entry(&dir, &spec.package) {
        let mut resolved_args = vec![entry.to_string_lossy().into_owned()];
        resolved_args.extend(spec.rest);
        return ("node".to_string(), resolved_args);
    }
    match install_pinned(&spec, env, data_dir).await {
        Ok(entry) => {
            let mut resolved_args = vec![entry.to_string_lossy().into_owned()];
            resolved_args.extend(spec.rest);
            ("node".to_string(), resolved_args)
        }
        Err(_) => (command.to_string(), args.to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn pinned_adapter_parses_only_safe_npx_specs() {
        let parsed = pinned_adapter(
            "npx",
            &args(&[
                "--yes",
                "@agentclientprotocol/codex-acp@2.7.0",
                "--flag",
                "value",
            ]),
        )
        .expect("pinned");
        assert_eq!(parsed.package, "@agentclientprotocol/codex-acp");
        assert_eq!(parsed.version, "2.7.0");
        assert_eq!(parsed.rest, args(&["--flag", "value"]));

        assert!(pinned_adapter("npx.cmd", &args(&["-y", "codex@1.2.3-beta.1"])).is_some());

        for (command, values) in [
            ("агент.py", vec!["--yes", "codex@1.2.3"]),
            ("custom", vec!["--yes", "codex@1.2.3"]),
            ("npx", vec!["codex@1.2.3"]),
            ("npx", vec!["--yes", "codex@latest"]),
            ("npx", vec!["--yes", "codex@^1.2.3"]),
            ("npx", vec!["--yes", "codex@1.2.3;rm"]),
            ("npx", vec!["--yes", "../evil@1.2.3"]),
            ("npx", vec!["--yes", "@../evil/pkg@1.2.3"]),
            ("npx", vec!["--yes", "@scope/../pkg@1.2.3"]),
            ("npx", vec!["--yes", "codex@1.2.3 && echo hi"]),
        ] {
            assert!(
                pinned_adapter(command, &args(&values)).is_none(),
                "{command} {values:?}"
            );
        }
    }

    #[test]
    fn bin_entry_requires_a_node_script_manifest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let package_dir = dir.path().join("node_modules").join("@scope").join("pkg");
        std::fs::create_dir_all(&package_dir).expect("package dir");
        std::fs::write(
            package_dir.join("package.json"),
            r#"{"bin":{"pkg":"bin/cli.js"}}"#,
        )
        .expect("manifest");
        std::fs::create_dir_all(package_dir.join("bin")).expect("bin dir");
        std::fs::write(package_dir.join("bin/cli.js"), "process.exit(0)\n").expect("script");
        let entry = bin_entry(dir.path(), "@scope/pkg").expect("entry");
        assert!(entry.ends_with("cli.js"));

        std::fs::write(
            dir.path().join("node_modules/@scope/pkg/package.json"),
            r#"{"bin":"../outside.js"}"#,
        )
        .expect("bad manifest");
        assert!(bin_entry(dir.path(), "@scope/pkg").is_none());
    }
}
