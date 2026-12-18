//! Public API integration tests of project launch-command discovery.

use std::fs;
use std::path::Path;

use plangent_commands::{list_launch_commands, Commands, LaunchCommand};
use serde_json::Value;
use tempfile::TempDir;

fn write(root: &Path, relative: &str, contents: impl AsRef<[u8]>) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(full, contents).expect("write file");
}

fn write_executable(root: &Path, relative: &str, contents: &str) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(&full, contents).expect("write file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&full).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&full, permissions).expect("set permissions");
    }
    #[cfg(not(unix))]
    {
        let _ = full;
    }
}

fn by_id<'a>(commands: &'a [LaunchCommand], id: &str) -> &'a LaunchCommand {
    commands
        .iter()
        .find(|command| command.id == id)
        .unwrap_or_else(|| panic!("missing command {id}: {:?}", ids(commands)))
}

fn ids(commands: &[LaunchCommand]) -> Vec<&str> {
    commands.iter().map(|command| command.id.as_str()).collect()
}

#[test]
fn discovers_multilingual_monorepo_with_mise_and_nested_packages() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(
        root,
        "package.json",
        serde_json::json!({
            "name": "app",
            "scripts": {
                "dev": "vite",
                "test": "node --test",
                "build": "vite build",
                "typecheck": "tsc --noEmit"
            }
        })
        .to_string(),
    );
    write(root, "pnpm-lock.yaml", "lockfileVersion: 9\n");
    write(
        root,
        "packages/web/package.json",
        serde_json::json!({
            "scripts": {
                "dev": "nuxt dev",
                "test": "vitest"
            }
        })
        .to_string(),
    );
    write(
        root,
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write(root, "go.mod", "module example.com/app\n\ngo 1.23\n");
    write(root, "main.go", "package main\n\nfunc main() {}\n");
    write(
        root,
        "Makefile",
        ".PHONY: build test\nbuild:\n\tgo build ./...\ntest:\n\tgo test ./...\n",
    );
    write(
        root,
        "composer.json",
        serde_json::json!({ "scripts": { "lint": "phpcs" } }).to_string(),
    );
    write(
        root,
        "mise.toml",
        [
            "min_version = \"2025.1.0\"",
            "",
            "[tasks.dev]",
            "description = \"Start dev server\"",
            "run = \"npm run dev\"",
            "",
            "[tasks.hidden]",
            "hide = true",
            "run = \"echo hidden\"",
            "",
            "[tasks.check]",
            "run = [\"echo a\", \"echo b\"]",
            "",
            "[tasks]",
            "hello = \"echo hello\"",
            "inline = { run = \"echo inline\", description = \"Inline task\" }",
            "",
        ]
        .join("\n"),
    );
    write(
        root,
        "mise.local.toml",
        "[tasks.dev]\ndescription = \"Local dev server\"\n",
    );
    write_executable(
        root,
        "mise-tasks/db/migrate.sh",
        "#!/usr/bin/env bash\n#MISE description=\"Migrate database\"\necho migrate\n",
    );
    write_executable(
        root,
        "mise-tasks/db/_default.sh",
        "#!/usr/bin/env bash\n#MISE description=\"Default db\"\necho db\n",
    );
    write_executable(
        root,
        "mise-tasks/_default.sh",
        "#!/usr/bin/env bash\necho root default\n",
    );

    let commands = list_launch_commands(root);

    let dev = by_id(&commands, "package.json:.:dev");
    assert_eq!(dev.name, "dev");
    assert_eq!(dev.command, "pnpm run dev");
    assert_eq!(dev.source, "package.json");
    assert_eq!(dev.cwd, None);
    assert_eq!(dev.description.as_deref(), Some("vite"));

    let nested_dev = by_id(&commands, "package.json:packages/web:dev");
    assert_eq!(nested_dev.name, "packages/web: dev");
    assert_eq!(nested_dev.command, "pnpm run dev");
    assert_eq!(nested_dev.source, "package.json");
    assert_eq!(nested_dev.cwd.as_deref(), Some("packages/web"));
    assert_eq!(nested_dev.description.as_deref(), Some("nuxt dev"));
    let nested_test = by_id(&commands, "package.json:packages/web:test");
    assert_eq!(nested_test.command, "pnpm run test");
    assert_eq!(nested_test.source, "package.json");
    assert_eq!(nested_test.cwd.as_deref(), Some("packages/web"));

    let cargo_run = by_id(&commands, "Cargo.toml:.:run");
    assert_eq!(cargo_run.name, "cargo run");
    assert_eq!(cargo_run.command, "cargo run");
    assert_eq!(by_id(&commands, "Cargo.toml:.:test").command, "cargo test");

    let go_run = by_id(&commands, "go.mod:.:run");
    assert_eq!(go_run.name, "go run");
    assert_eq!(go_run.command, "go run .");
    assert_eq!(by_id(&commands, "go.mod:.:test").command, "go test ./...");

    let make_build = by_id(&commands, "Makefile:.:build");
    assert_eq!(make_build.name, "make build");
    assert_eq!(make_build.command, "make build");

    let composer_lint = by_id(&commands, "composer.json:.:lint");
    assert_eq!(composer_lint.name, "composer lint");
    assert_eq!(composer_lint.command, "composer run lint");

    let mise: Vec<&LaunchCommand> = commands
        .iter()
        .filter(|command| command.source == "mise")
        .collect();
    let mise_task = |name: &str| {
        mise.iter()
            .find(|command| command.name == name)
            .unwrap_or_else(|| panic!("missing mise task {name}"))
    };

    let mise_dev = mise_task("dev");
    assert_eq!(mise_dev.id, "mise:.:dev");
    assert_eq!(mise_dev.command, "mise run dev");
    assert_eq!(mise_dev.description.as_deref(), Some("Local dev server"));
    assert_eq!(mise_dev.cwd, None);
    assert!(!mise.iter().any(|command| command.name == "hidden"));
    assert_eq!(mise_task("check").command, "mise run check");
    assert_eq!(mise_task("hello").command, "mise run hello");
    assert_eq!(
        mise_task("inline").description.as_deref(),
        Some("Inline task")
    );
    let migrate = mise_task("db:migrate");
    assert_eq!(migrate.id, "mise:.:db:migrate");
    assert_eq!(migrate.command, "mise run db:migrate");
    assert_eq!(migrate.description.as_deref(), Some("Migrate database"));
    let default_db = mise_task("db");
    assert_eq!(default_db.id, "mise:.:db");
    assert_eq!(default_db.command, "mise run db");
    assert_eq!(default_db.description.as_deref(), Some("Default db"));
    assert!(mise.iter().all(|command| command.name != "_default"));

    let position = |id: &str| {
        commands
            .iter()
            .position(|command| command.id == id)
            .unwrap_or_else(|| panic!("missing command {id}"))
    };
    assert!(
        position("package.json:.:dev") < position("package.json:.:build"),
        "run commands come first"
    );
}

#[test]
fn orders_numeric_js_keys_in_package_and_composer_pipelines() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(
        root,
        "package.json",
        r#"{"scripts":{"10":"echo ten","2":"echo two"}}"#,
    );
    write(
        root,
        "composer.json",
        r#"{"scripts":{"10":"echo ten","2":"echo two"}}"#,
    );

    let commands = list_launch_commands(root);
    assert_eq!(
        ids(&commands),
        vec![
            "package.json:.:2",
            "package.json:.:10",
            "composer.json:.:2",
            "composer.json:.:10",
        ]
    );
    assert_eq!(by_id(&commands, "package.json:.:2").command, "npm run 2");
    assert_eq!(by_id(&commands, "package.json:.:10").command, "npm run 10");
    assert_eq!(
        by_id(&commands, "composer.json:.:2").command,
        "composer run 2"
    );
    assert_eq!(
        by_id(&commands, "composer.json:.:10").command,
        "composer run 10"
    );
}

#[test]
fn truncates_package_descriptions_by_utf16_units_in_full_pipeline() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(
        root,
        "package.json",
        serde_json::json!({
            "scripts": {
                "emoji": "😀".repeat(120),
                "boundary": format!("{}😀", "a".repeat(199))
            }
        })
        .to_string(),
    );

    let commands = list_launch_commands(root);
    let emoji = by_id(&commands, "package.json:.:emoji");
    assert_eq!(
        emoji.description.as_deref(),
        Some("😀".repeat(100).as_str())
    );
    assert_eq!(
        emoji
            .description
            .as_deref()
            .expect("emoji description")
            .encode_utf16()
            .count(),
        200
    );

    let boundary = by_id(&commands, "package.json:.:boundary");
    assert_eq!(
        boundary.description.as_deref(),
        Some("a".repeat(199).as_str())
    );
    assert_eq!(
        boundary
            .description
            .as_deref()
            .expect("boundary description")
            .len(),
        199
    );
}

#[test]
fn walks_two_levels_with_posix_cwds_and_skips_ignored_and_hidden_directories() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(
        root,
        "package.json",
        serde_json::json!({ "scripts": { "root": "echo root" } }).to_string(),
    );
    write(
        root,
        "visible/package.json",
        serde_json::json!({ "scripts": { "visible": "echo visible" } }).to_string(),
    );
    write(
        root,
        "visible/deep/package.json",
        serde_json::json!({ "scripts": { "deep": "echo deep" } }).to_string(),
    );
    write(
        root,
        "visible/deep/too/package.json",
        serde_json::json!({ "scripts": { "too": "echo too" } }).to_string(),
    );
    write(
        root,
        "node_modules/pkg/package.json",
        serde_json::json!({ "scripts": { "ignored": "x" } }).to_string(),
    );
    write(
        root,
        "target/package.json",
        serde_json::json!({ "scripts": { "target": "x" } }).to_string(),
    );
    write(
        root,
        ".hidden/package.json",
        serde_json::json!({ "scripts": { "hidden": "x" } }).to_string(),
    );

    let commands = list_launch_commands(root);
    assert_eq!(
        ids(&commands),
        vec![
            "package.json:.:root",
            "package.json:visible:visible",
            "package.json:visible/deep:deep",
        ]
    );
    assert_eq!(
        commands
            .iter()
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>(),
        vec!["root", "visible: visible", "visible/deep: deep"]
    );
    assert_eq!(by_id(&commands, "package.json:.:root").cwd, None);
    assert_eq!(
        by_id(&commands, "package.json:visible:visible")
            .cwd
            .as_deref(),
        Some("visible")
    );
    assert_eq!(
        by_id(&commands, "package.json:visible/deep:deep")
            .cwd
            .as_deref(),
        Some("visible/deep")
    );
    assert!(commands
        .iter()
        .filter_map(|command| command.cwd.as_deref())
        .all(|cwd| !cwd.contains('\\')));
}

#[test]
fn limits_directory_scan_to_sixty_directories() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    for index in 0..65 {
        write(
            root,
            &format!("d{index:03}/package.json"),
            serde_json::json!({ "scripts": { "dev": "vite" } }).to_string(),
        );
    }

    let commands = list_launch_commands(root);
    assert_eq!(commands.len(), 59);
    assert_eq!(commands.first().expect("first command").name, "d000: dev");
    assert_eq!(commands.last().expect("last command").name, "d058: dev");
    assert!(commands.iter().all(|command| command.name != "d059: dev"));
    assert!(commands.iter().all(|command| command.name != "d064: dev"));
}

#[test]
fn limits_commands_to_one_hundred_twenty_through_public_facade() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    let mut scripts = serde_json::Map::new();
    for index in 0..130 {
        scripts.insert(
            format!("task{index:03}"),
            Value::String("echo value".to_string()),
        );
    }
    let mut package = serde_json::Map::new();
    package.insert("scripts".to_string(), Value::Object(scripts));
    write(root, "package.json", Value::Object(package).to_string());

    let commands = Commands::list_launch_commands(root);
    assert_eq!(commands.len(), 120);
    assert_eq!(commands.first().expect("first command").name, "task000");
    assert_eq!(commands.last().expect("last command").name, "task119");
    assert!(commands.iter().all(|command| command.name != "task120"));
}

#[test]
fn deduplicates_commands_globally_by_id() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "justfile", "dev:\n\techo one\ndev:\n\techo two\n");

    let commands = list_launch_commands(root);
    assert_eq!(commands.len(), 1);
    let command = &commands[0];
    assert_eq!(command.id, "justfile:.:dev");
    assert_eq!(command.name, "just dev");
    assert_eq!(command.command, "just dev");
    assert_eq!(command.source, "justfile");
    assert_eq!(command.cwd, None);
}

#[test]
fn serializes_launch_commands_without_null_optional_fields() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    write(root, "composer.json", r#"{"scripts":{"lint":"phpcs"}}"#);
    write(
        root,
        "packages/web/package.json",
        serde_json::json!({ "scripts": { "dev": "nuxt dev" } }).to_string(),
    );
    write(root, "tools/Makefile", "build:\n\techo build\n");

    let commands = list_launch_commands(root);
    assert_eq!(commands.len(), 3);
    let text = serde_json::to_string(&commands).expect("serialize commands");
    assert!(!text.contains("null"), "{text}");

    assert_eq!(
        serde_json::to_string(by_id(&commands, "composer.json:.:lint")).unwrap(),
        r#"{"id":"composer.json:.:lint","name":"composer lint","command":"composer run lint","source":"composer.json"}"#
    );
    assert_eq!(
        serde_json::to_string(by_id(&commands, "Makefile:tools:build")).unwrap(),
        r#"{"id":"Makefile:tools:build","name":"tools: make build","command":"make build","source":"Makefile","cwd":"tools"}"#
    );
    assert_eq!(
        serde_json::to_string(by_id(&commands, "package.json:packages/web:dev")).unwrap(),
        r#"{"id":"package.json:packages/web:dev","name":"packages/web: dev","command":"npm run dev","source":"package.json","cwd":"packages/web","description":"nuxt dev"}"#
    );

    let array = serde_json::to_value(&commands).unwrap();
    let array = array.as_array().expect("JSON array");
    assert_eq!(array.len(), commands.len());
    let object_for = |id: &str| {
        let index = commands
            .iter()
            .position(|command| command.id == id)
            .unwrap_or_else(|| panic!("missing command {id}"));
        array[index].as_object().expect("JSON object")
    };

    let composer = object_for("composer.json:.:lint");
    assert!(!composer.contains_key("cwd"));
    assert!(!composer.contains_key("description"));
    let make = object_for("Makefile:tools:build");
    assert_eq!(make["cwd"], "tools");
    assert!(!make.contains_key("description"));
    let package = object_for("package.json:packages/web:dev");
    assert_eq!(package["cwd"], "packages/web");
    assert_eq!(package["description"], "nuxt dev");

    let restored: Vec<LaunchCommand> = serde_json::from_str(&text).expect("round trip");
    assert_eq!(restored, commands);
}

#[test]
fn resolves_root_through_nonexistent_parent_component() {
    let directory = TempDir::new().expect("temp directory");
    let repo = directory.path().join("repo");
    write(&repo, "package.json", r#"{"scripts":{"dev":"vite"}}"#);

    let root = directory.path().join("missing/../repo");
    let commands = Commands::list_launch_commands(&root);
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].id, "package.json:.:dev");
}

#[test]
fn returns_empty_for_missing_root_and_facade_matches_free_function() {
    let directory = TempDir::new().expect("temp directory");
    let root = directory.path();
    let missing = root.join("does-not-exist");
    assert!(list_launch_commands(&missing).is_empty());
    assert!(Commands::list_launch_commands(&missing).is_empty());
    assert_eq!(
        serde_json::to_string(&list_launch_commands(&missing)).unwrap(),
        "[]"
    );

    write(root, "composer.json", r#"{"scripts":{"lint":"phpcs"}}"#);
    let via_facade = Commands::list_launch_commands(root);
    let via_function = list_launch_commands(root);
    assert_eq!(via_facade.len(), 1);
    assert_eq!(via_facade, via_function);
}
