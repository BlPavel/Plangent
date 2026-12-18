//! Project launch-command discovery: bounded BFS over a project folder,
//! provider orchestration, stable ranking and global de-duplication.

mod mise;
mod providers;
mod util;

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexSet;
use plangent_utils::paths::normalize_lexically;

use crate::models::LaunchCommand;

use providers::{
    discover_cargo, discover_composer, discover_docker_compose, discover_dotnet, discover_go,
    discover_justfile, discover_jvm, discover_makefile, discover_package_json, discover_python,
    discover_ruby, discover_taskfile,
};
use util::{command_rank, label_for, CommandDraft, DirectoryContext};

const MAX_DEPTH: usize = 2;
const MAX_DIRECTORIES: usize = 60;
const MAX_COMMANDS: usize = 120;
const IGNORED_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "coverage",
    "vendor",
    ".venv",
    "venv",
    "env",
    "__pycache__",
    "tmp",
    "temp",
    "logs",
    "bin",
    "obj",
    "site-packages",
    ".next",
    ".nuxt",
    ".cache",
    ".turbo",
];

type Provider = fn(&DirectoryContext) -> Vec<CommandDraft>;

const PROVIDERS: [Provider; 12] = [
    discover_package_json,
    discover_cargo,
    discover_go,
    discover_python,
    discover_makefile,
    discover_justfile,
    discover_taskfile,
    discover_composer,
    discover_jvm,
    discover_dotnet,
    discover_ruby,
    discover_docker_compose,
];

fn might_have_mise(ctx: &DirectoryContext) -> bool {
    [
        "mise.toml",
        ".mise.toml",
        "mise.local.toml",
        ".mise.local.toml",
        "mise-tasks",
        ".mise-tasks",
        "mise",
        ".mise",
        ".config",
    ]
    .into_iter()
    .any(|name| ctx.files.contains(name) || ctx.dirs.contains(name))
}

fn resolve_root(root: &Path) -> PathBuf {
    if root.is_absolute() {
        normalize_lexically(root)
    } else {
        match std::env::current_dir() {
            Ok(current) => normalize_lexically(&current.join(root)),
            Err(_) => root.to_path_buf(),
        }
    }
}

fn scan_directories(root: &Path) -> Vec<DirectoryContext> {
    let mut result = Vec::new();
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), String::new(), 0usize));
    while !queue.is_empty() && result.len() < MAX_DIRECTORIES {
        let Some((abs, rel, depth)) = queue.pop_front() else {
            break;
        };
        let entries = match fs::read_dir(&abs) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut files = IndexSet::new();
        let mut dirs = BTreeSet::new();
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_file() {
                files.insert(name);
            } else if file_type.is_dir() {
                dirs.insert(name);
            }
        }
        if depth < MAX_DEPTH {
            for name in &dirs {
                if name.starts_with('.') || IGNORED_DIRS.contains(&name.as_str()) {
                    continue;
                }
                let child_rel = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                queue.push_back((abs.join(name), child_rel, depth + 1));
            }
        }
        result.push(DirectoryContext {
            root: root.to_path_buf(),
            dir: abs,
            rel,
            files,
            dirs,
        });
    }
    result
}

/// Returns the project launch commands found in `root` (main project folder
/// or a task workspace working folder).
pub fn list_launch_commands(root: &Path) -> Vec<LaunchCommand> {
    list_launch_commands_with_locale(root, None)
}

pub(crate) fn list_launch_commands_with_locale(
    root: &Path,
    locale: Option<&str>,
) -> Vec<LaunchCommand> {
    let resolved_root = resolve_root(root);
    let directories = scan_directories(&resolved_root);
    let mut commands = Vec::new();
    let mut seen = HashSet::new();
    for ctx in &directories {
        let mut drafts: Vec<CommandDraft> = Vec::new();
        if might_have_mise(ctx) {
            drafts.extend(mise::discover_mise(ctx, locale));
        }
        for provider in PROVIDERS {
            drafts.extend(provider(ctx));
        }
        drafts.sort_by_key(|draft| command_rank(&draft.name, &draft.command));
        for draft in drafts {
            let relative = draft.cwd.clone().unwrap_or_else(|| ctx.rel.clone());
            let id_relative = if relative.is_empty() {
                "."
            } else {
                relative.as_str()
            };
            let id = format!("{}:{}:{}", draft.provider, id_relative, draft.key);
            if !seen.insert(id.clone()) {
                continue;
            }
            let cwd = match &draft.cwd {
                Some(value) if !value.is_empty() => Some(value.clone()),
                Some(_) => None,
                None if !ctx.rel.is_empty() => Some(ctx.rel.clone()),
                None => None,
            };
            let description = draft.description.filter(|value| !value.is_empty());
            commands.push(LaunchCommand {
                id,
                name: label_for(&ctx.rel, &draft.name),
                command: draft.command,
                source: draft.provider,
                cwd,
                description,
            });
            if commands.len() >= MAX_COMMANDS {
                return commands;
            }
        }
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_scripts(dir: &Path, scripts: &[(&str, &str)]) {
        fs::create_dir_all(dir).unwrap();
        let mut scripts_map = serde_json::Map::new();
        for (name, command) in scripts {
            scripts_map.insert(
                (*name).to_string(),
                serde_json::Value::String((*command).to_string()),
            );
        }
        let mut root = serde_json::Map::new();
        root.insert(
            "scripts".to_string(),
            serde_json::Value::Object(scripts_map),
        );
        fs::write(
            dir.join("package.json"),
            serde_json::Value::Object(root).to_string(),
        )
        .unwrap();
    }

    fn names(commands: &[LaunchCommand]) -> Vec<String> {
        commands
            .iter()
            .map(|command| command.name.clone())
            .collect()
    }

    #[test]
    fn discovers_nested_commands_with_posix_cwd_and_stable_fields() {
        let root = tempfile::tempdir().unwrap();
        write_scripts(root.path(), &[("dev", "vite")]);
        write_scripts(&root.path().join("a"), &[("dev", "vite")]);
        write_scripts(&root.path().join("a").join("b"), &[("dev", "vite")]);
        write_scripts(
            &root.path().join("a").join("b").join("c"),
            &[("dev", "vite")],
        );

        let commands = list_launch_commands(root.path());
        assert_eq!(names(&commands), vec!["dev", "a: dev", "a/b: dev"]);
        let root_command = &commands[0];
        assert_eq!(root_command.id, "package.json:.:dev");
        assert_eq!(root_command.command, "npm run dev");
        assert_eq!(root_command.source, "package.json");
        assert_eq!(root_command.cwd, None);
        assert_eq!(root_command.description.as_deref(), Some("vite"));
        let nested = &commands[1];
        assert_eq!(nested.id, "package.json:a:dev");
        assert_eq!(nested.cwd.as_deref(), Some("a"));
        let deeper = &commands[2];
        assert_eq!(deeper.id, "package.json:a/b:dev");
        assert_eq!(deeper.cwd.as_deref(), Some("a/b"));
    }

    #[test]
    fn skips_ignored_and_hidden_directories() {
        let root = tempfile::tempdir().unwrap();
        write_scripts(root.path(), &[("root", "echo root")]);
        write_scripts(
            &root.path().join("node_modules").join("pkg"),
            &[("ignored", "x")],
        );
        write_scripts(&root.path().join(".hidden"), &[("hidden", "x")]);
        write_scripts(&root.path().join("target"), &[("target", "x")]);
        write_scripts(&root.path().join("visible"), &[("visible", "x")]);

        let commands = list_launch_commands(root.path());
        assert_eq!(names(&commands), vec!["root", "visible: visible"]);
    }

    #[test]
    fn limits_directory_scan_to_sixty_directories() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..65 {
            let dir = root.path().join(format!("d{index:03}"));
            write_scripts(&dir, &[("dev", "vite")]);
        }
        let commands = list_launch_commands(root.path());
        assert_eq!(commands.len(), 59);
        assert_eq!(commands.first().unwrap().name, "d000: dev");
        assert_eq!(commands.last().unwrap().name, "d058: dev");
        assert!(commands.iter().all(|command| command.name != "d059: dev"));
    }

    #[test]
    fn stops_at_one_hundred_twenty_commands() {
        let root = tempfile::tempdir().unwrap();
        let scripts: Vec<(String, String)> = (0..130)
            .map(|index| (format!("task{index:03}"), "echo value".to_string()))
            .collect();
        let refs: Vec<(&str, &str)> = scripts
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        write_scripts(root.path(), &refs);
        let commands = list_launch_commands(root.path());
        assert_eq!(commands.len(), 120);
        assert_eq!(commands.first().unwrap().name, "task000");
        assert_eq!(commands.last().unwrap().name, "task119");
    }

    #[test]
    fn ranks_commands_stably_within_and_across_providers() {
        let root = tempfile::tempdir().unwrap();
        write_scripts(
            root.path(),
            &[
                ("start", "node server.js"),
                ("dev", "vite"),
                ("test", "node --test"),
                ("build", "vite build"),
            ],
        );
        fs::write(
            root.path().join("Cargo.toml"),
            "[package]\nname = \"app\"\n",
        )
        .unwrap();
        let commands = list_launch_commands(root.path());
        assert_eq!(
            names(&commands),
            vec![
                "start",
                "dev",
                "test",
                "build",
                "cargo run",
                "cargo test",
                "cargo build",
            ]
        );
    }

    #[test]
    fn deduplicates_commands_globally_by_id() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("justfile"),
            "dev:\n\techo one\ndev:\n\techo two\n",
        )
        .unwrap();
        let commands = list_launch_commands(root.path());
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].id, "justfile:.:dev");
        assert_eq!(commands[0].name, "just dev");
        assert_eq!(commands[0].command, "just dev");
        assert_eq!(commands[0].source, "justfile");
        assert_eq!(commands[0].cwd, None);
    }

    #[test]
    fn omits_empty_description_fields() {
        let root = tempfile::tempdir().unwrap();
        write_scripts(root.path(), &[("quiet", "   ")]);
        let commands = list_launch_commands(root.path());
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].description, None);
    }

    #[test]
    fn returns_empty_for_missing_root() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        assert!(list_launch_commands(&missing).is_empty());
    }

    #[test]
    fn discovers_mise_tasks_with_source_id_and_description() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("mise.toml"),
            "[tasks.dev]\ndescription = \"Start dev\"\n\n[tasks.hidden]\nhide = true\n",
        )
        .unwrap();

        let commands = list_launch_commands(root.path());
        assert_eq!(commands.len(), 1);
        let command = &commands[0];
        assert_eq!(command.id, "mise:.:dev");
        assert_eq!(command.name, "dev");
        assert_eq!(command.command, "mise run dev");
        assert_eq!(command.source, "mise");
        assert_eq!(command.cwd, None);
        assert_eq!(command.description.as_deref(), Some("Start dev"));
    }

    #[test]
    fn calls_mise_before_other_providers_for_equal_rank() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("mise.toml"),
            "[tasks.deploy]\nrun = \"echo deploy\"\n",
        )
        .unwrap();
        write_scripts(root.path(), &[("ship", "echo ship")]);
        fs::write(root.path().join("Makefile"), "release:\n\techo release\n").unwrap();

        let commands = list_launch_commands(root.path());
        assert_eq!(names(&commands), vec!["deploy", "ship", "make release"]);
    }

    #[test]
    fn might_have_mise_detects_config_and_task_markers() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("package.json"), "{}").unwrap();
        let plain = scan_directories(root.path()).remove(0);
        assert!(!might_have_mise(&plain));

        fs::write(root.path().join(".mise.toml"), "[tasks]\n").unwrap();
        let with_mise = scan_directories(root.path()).remove(0);
        assert!(might_have_mise(&with_mise));

        fs::remove_file(root.path().join(".mise.toml")).unwrap();
        fs::create_dir(root.path().join(".config")).unwrap();
        let with_config = scan_directories(root.path()).remove(0);
        assert!(might_have_mise(&with_config));
    }
}
