//! Manifest providers for project launch-command discovery.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::util::{
    is_directory, is_file, js_object_entries_order, quote_arg, read_json, read_text,
    truncate_utf16, CommandDraft, DirectoryContext,
};

const LOCKFILE_MANAGERS: [(&str, &str); 6] = [
    ("pnpm-lock.yaml", "pnpm"),
    ("yarn.lock", "yarn"),
    ("bun.lockb", "bun"),
    ("bun.lock", "bun"),
    ("package-lock.json", "npm"),
    ("npm-shrinkwrap.json", "npm"),
];

const PYTHON_MANIFESTS: [&str; 7] = [
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "setup.cfg",
    "Pipfile",
    "tox.ini",
    "pytest.ini",
];

static CARGO_PACKAGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*\[package\]").expect("valid regex"));
static CARGO_BIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*\[\[bin\]\]").expect("valid regex"));
static MAKE_TARGET_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*:").expect("valid regex"));
static JUST_RECIPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([A-Za-z_][A-Za-z0-9_-]*)(?:\s+[^:]*)?\s*:").expect("valid regex")
});
static TASKFILE_TASKS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^tasks\s*:\s*(?:#.*)?$").expect("valid regex"));
static TASKFILE_TASK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\s+)([A-Za-z0-9_.:-]+)\s*:\s*(?:#.*)?$").expect("valid regex"));
static DOTNET_OUTPUT_TYPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)<OutputType>\s*(?:Exe|WinExe)\s*</OutputType>").expect("valid regex")
});
static RUBY_TASK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*task\s+['"]?([A-Za-z0-9_:-]+)['"]?"#).expect("valid regex"));

fn simple_draft(key: &str, provider: &str, name: &str, command: &str) -> CommandDraft {
    CommandDraft {
        key: key.to_string(),
        provider: provider.to_string(),
        name: name.to_string(),
        command: command.to_string(),
        description: None,
        cwd: None,
    }
}

fn resolve_package_manager(ctx: &DirectoryContext, pkg: &Value) -> String {
    if let Some(manager) = pkg.get("packageManager").and_then(Value::as_str) {
        let name = manager.split('@').next().unwrap_or("").trim();
        if matches!(name, "npm" | "pnpm" | "yarn" | "bun") {
            return name.to_string();
        }
    }
    let mut current = ctx.dir.clone();
    loop {
        for (file, manager) in LOCKFILE_MANAGERS {
            if is_file(&current.join(file)) {
                return manager.to_string();
            }
        }
        if current == ctx.root {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if !parent.starts_with(&ctx.root) {
            break;
        }
        current = parent.to_path_buf();
    }
    "npm".to_string()
}

pub(crate) fn discover_package_json(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    if !ctx.files.contains("package.json") {
        return Vec::new();
    }
    let Some(pkg) = read_json::<Value>(&ctx.dir.join("package.json")) else {
        return Vec::new();
    };
    let Some(scripts) = pkg.get("scripts").and_then(Value::as_object) else {
        return Vec::new();
    };
    let manager = resolve_package_manager(ctx, &pkg);
    js_object_entries_order(scripts)
        .into_iter()
        .filter_map(|(script, script_command)| {
            let script_command = script_command.as_str()?;
            if script.trim().is_empty() {
                return None;
            }
            Some(CommandDraft {
                key: script.clone(),
                provider: "package.json".to_string(),
                name: script.clone(),
                command: format!("{manager} run {}", quote_arg(script)),
                description: Some(truncate_utf16(script_command.trim(), 200)),
                cwd: None,
            })
        })
        .collect()
}

pub(crate) fn discover_cargo(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    if !ctx.files.contains("Cargo.toml") {
        return Vec::new();
    }
    let Some(manifest) = read_text(&ctx.dir.join("Cargo.toml")) else {
        return Vec::new();
    };
    let package_crate = CARGO_PACKAGE_RE.is_match(&manifest);
    let bin_crate =
        CARGO_BIN_RE.is_match(&manifest) || is_file(&ctx.dir.join("src").join("main.rs"));
    let mut drafts = Vec::new();
    if package_crate || bin_crate {
        drafts.push(simple_draft("run", "Cargo.toml", "cargo run", "cargo run"));
    }
    drafts.push(simple_draft(
        "test",
        "Cargo.toml",
        "cargo test",
        "cargo test",
    ));
    drafts.push(simple_draft(
        "build",
        "Cargo.toml",
        "cargo build",
        "cargo build",
    ));
    drafts
}

pub(crate) fn discover_go(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    if !ctx.files.contains("go.mod") {
        return Vec::new();
    }
    let mut drafts = Vec::new();
    if ctx.files.contains("main.go") || ctx.dirs.contains("cmd") {
        drafts.push(simple_draft("run", "go.mod", "go run", "go run ."));
    }
    drafts.push(simple_draft("test", "go.mod", "go test", "go test ./..."));
    drafts.push(simple_draft(
        "build",
        "go.mod",
        "go build",
        "go build ./...",
    ));
    drafts
}

pub(crate) fn discover_python(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    let has_manifest = PYTHON_MANIFESTS
        .iter()
        .any(|file| ctx.files.contains(*file));
    let has_manage = ctx.files.contains("manage.py");
    if !has_manifest
        && !has_manage
        && !ctx.files.contains("main.py")
        && !ctx.files.contains("app.py")
    {
        return Vec::new();
    }
    let mut drafts = Vec::new();
    if has_manage {
        drafts.push(CommandDraft {
            key: "manage:runserver".to_string(),
            provider: "manage.py".to_string(),
            name: "runserver".to_string(),
            command: "python manage.py runserver".to_string(),
            description: Some("python manage.py runserver".to_string()),
            cwd: None,
        });
        drafts.push(CommandDraft {
            key: "manage:test".to_string(),
            provider: "manage.py".to_string(),
            name: "test".to_string(),
            command: "python manage.py test".to_string(),
            description: Some("python manage.py test".to_string()),
            cwd: None,
        });
    }
    let has_tests_dir = is_directory(&ctx.dir.join("tests"));
    if has_manifest || has_tests_dir {
        let test_file = PYTHON_MANIFESTS
            .iter()
            .copied()
            .find(|file| ctx.files.contains(*file))
            .unwrap_or(if has_manage { "manage.py" } else { "tests" });
        drafts.push(simple_draft("pytest", test_file, "pytest", "pytest"));
    }
    for entry in ["main.py", "app.py"] {
        if ctx.files.contains(entry) {
            let name = format!("python {entry}");
            drafts.push(simple_draft(entry, entry, &name, &name));
        }
    }
    if ctx.files.contains("uv.lock") {
        if let Some(pytest) = drafts.iter_mut().find(|draft| draft.key == "pytest") {
            pytest.command = "uv run pytest".to_string();
            pytest.provider = "uv.lock".to_string();
        }
    }
    drafts
}

fn parse_make_targets(text: &str) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some(captures) = MAKE_TARGET_RE.captures(line) else {
            continue;
        };
        let matched = captures.get(0).expect("capture exists");
        if line[matched.end()..].starts_with('=') {
            continue;
        }
        let target = &captures[1];
        if matches!(target, "include" | "define" | "endef") {
            continue;
        }
        if targets.iter().any(|existing| existing.as_str() == target) {
            continue;
        }
        targets.push(target.to_string());
        if targets.len() >= 30 {
            break;
        }
    }
    targets
}

pub(crate) fn discover_makefile(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    let Some(file) = ["GNUmakefile", "Makefile", "makefile"]
        .into_iter()
        .find(|name| ctx.files.contains(*name))
    else {
        return Vec::new();
    };
    let Some(text) = read_text(&ctx.dir.join(file)) else {
        return Vec::new();
    };
    parse_make_targets(&text)
        .into_iter()
        .map(|target| {
            let name = format!("make {target}");
            let command = format!("make {}", quote_arg(&target));
            simple_draft(&target, file, &name, &command)
        })
        .collect()
}

pub(crate) fn discover_justfile(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    let Some(file) = ["justfile", "Justfile", ".justfile"]
        .into_iter()
        .find(|name| ctx.files.contains(*name))
    else {
        return Vec::new();
    };
    let Some(text) = read_text(&ctx.dir.join(file)) else {
        return Vec::new();
    };
    let mut drafts = Vec::new();
    for line in text.lines() {
        let Some(captures) = JUST_RECIPE_RE.captures(line) else {
            continue;
        };
        let matched = captures.get(0).expect("capture exists");
        if line[matched.end()..].starts_with('=') {
            continue;
        }
        let recipe = &captures[1];
        if matches!(recipe, "alias" | "export") {
            continue;
        }
        let name = format!("just {recipe}");
        let command = format!("just {}", quote_arg(recipe));
        drafts.push(simple_draft(recipe, file, &name, &command));
        if drafts.len() >= 30 {
            break;
        }
    }
    drafts
}

pub(crate) fn discover_taskfile(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    let Some(file) = [
        "Taskfile.yml",
        "Taskfile.yaml",
        "taskfile.yml",
        "taskfile.yaml",
    ]
    .into_iter()
    .find(|name| ctx.files.contains(*name)) else {
        return Vec::new();
    };
    let Some(text) = read_text(&ctx.dir.join(file)) else {
        return Vec::new();
    };
    let mut tasks: Vec<String> = Vec::new();
    let mut in_tasks = false;
    let mut indent = 0usize;
    for raw in text.lines() {
        let is_top_level = raw.chars().next().is_some_and(|ch| !ch.is_whitespace());
        if is_top_level {
            in_tasks = TASKFILE_TASKS_RE.is_match(raw);
            indent = 0;
            continue;
        }
        if !in_tasks {
            continue;
        }
        let Some(captures) = TASKFILE_TASK_RE.captures(raw) else {
            continue;
        };
        let current_indent = captures[1].chars().count();
        if indent == 0 {
            indent = current_indent;
        }
        if current_indent == indent {
            let task = &captures[2];
            if !tasks.iter().any(|existing| existing == task) {
                tasks.push(task.to_string());
            }
        }
    }
    tasks.truncate(30);
    tasks
        .into_iter()
        .map(|task| {
            let name = format!("task {task}");
            let command = format!("task {}", quote_arg(&task));
            simple_draft(&task, file, &name, &command)
        })
        .collect()
}

pub(crate) fn discover_composer(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    if !ctx.files.contains("composer.json") {
        return Vec::new();
    }
    let Some(composer) = read_json::<Value>(&ctx.dir.join("composer.json")) else {
        return Vec::new();
    };
    let Some(scripts) = composer.get("scripts").and_then(Value::as_object) else {
        return Vec::new();
    };
    js_object_entries_order(scripts)
        .into_iter()
        .filter_map(|(script, _)| {
            if script.trim().is_empty() {
                return None;
            }
            let name = format!("composer {script}");
            let command = format!("composer run {}", quote_arg(script));
            Some(simple_draft(script, "composer.json", &name, &command))
        })
        .collect()
}

pub(crate) fn discover_jvm(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    let mut drafts = Vec::new();
    if ctx.files.contains("pom.xml") {
        let wrapper = if cfg!(windows) { "mvnw.cmd" } else { "./mvnw" };
        let wrapper_file = if cfg!(windows) { "mvnw.cmd" } else { "mvnw" };
        let mvn = if ctx.files.contains(wrapper_file) {
            wrapper
        } else {
            "mvn"
        };
        drafts.push(simple_draft(
            "test",
            "pom.xml",
            "mvn test",
            &format!("{mvn} test"),
        ));
        drafts.push(simple_draft(
            "package",
            "pom.xml",
            "mvn package",
            &format!("{mvn} package"),
        ));
    }
    let Some(gradle_file) = [
        "build.gradle.kts",
        "build.gradle",
        "settings.gradle.kts",
        "settings.gradle",
    ]
    .into_iter()
    .find(|name| ctx.files.contains(*name)) else {
        return drafts;
    };
    let win_wrapper = if ctx.files.contains("gradlew.bat") {
        Some("gradlew.bat")
    } else {
        None
    };
    let unix_wrapper = if ctx.files.contains("gradlew") {
        Some("./gradlew")
    } else {
        None
    };
    let wrapper = if cfg!(windows) {
        win_wrapper
    } else {
        unix_wrapper
    };
    let gradle = wrapper.unwrap_or("gradle");
    drafts.push(simple_draft(
        "test",
        gradle_file,
        "gradle test",
        &format!("{gradle} test"),
    ));
    drafts.push(simple_draft(
        "build",
        gradle_file,
        "gradle build",
        &format!("{gradle} build"),
    ));
    drafts
}

pub(crate) fn discover_dotnet(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    let sln = ctx
        .files
        .iter()
        .find(|name| name.to_lowercase().ends_with(".sln"))
        .cloned();
    let projects: Vec<String> = ctx
        .files
        .iter()
        .filter(|name| name.to_lowercase().ends_with(".csproj"))
        .cloned()
        .collect();
    if sln.is_none() && projects.is_empty() {
        return Vec::new();
    }
    let provider = sln.unwrap_or_else(|| projects[0].clone());
    let mut drafts = vec![
        simple_draft("build", &provider, "dotnet build", "dotnet build"),
        simple_draft("test", &provider, "dotnet test", "dotnet test"),
    ];
    let mut runnable = ctx.files.contains("Program.cs");
    if !runnable {
        for project in &projects {
            let Some(text) = read_text(&ctx.dir.join(project)) else {
                continue;
            };
            if DOTNET_OUTPUT_TYPE_RE.is_match(&text) {
                runnable = true;
                break;
            }
        }
    }
    if runnable {
        drafts.insert(
            0,
            simple_draft("run", &provider, "dotnet run", "dotnet run"),
        );
    }
    drafts
}

pub(crate) fn discover_ruby(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    if !ctx.files.contains("Rakefile") {
        return Vec::new();
    }
    let Some(text) = read_text(&ctx.dir.join("Rakefile")) else {
        return Vec::new();
    };
    let bundler = if ctx.files.contains("Gemfile") {
        "bundle exec "
    } else {
        ""
    };
    let mut names: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(captures) = RUBY_TASK_RE.captures(line) {
            let name = &captures[1];
            if !names.iter().any(|existing| existing == name) {
                names.push(name.to_string());
            }
        }
        if names.len() >= 30 {
            break;
        }
    }
    names
        .into_iter()
        .map(|name| {
            let display = format!("rake {name}");
            let command = format!("{bundler}rake {}", quote_arg(&name));
            simple_draft(&name, "Rakefile", &display, &command)
        })
        .collect()
}

pub(crate) fn discover_docker_compose(ctx: &DirectoryContext) -> Vec<CommandDraft> {
    let Some(file) = [
        "compose.yaml",
        "compose.yml",
        "docker-compose.yml",
        "docker-compose.yaml",
    ]
    .into_iter()
    .find(|name| ctx.files.contains(*name)) else {
        return Vec::new();
    };
    vec![
        simple_draft("up", file, "docker compose up", "docker compose up"),
        simple_draft("down", file, "docker compose down", "docker compose down"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::util::{CommandDraft, DirectoryContext};
    use indexmap::IndexSet;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    fn context(root: &Path, dir: &Path, rel: &str) -> DirectoryContext {
        let mut files = IndexSet::new();
        let mut dirs = BTreeSet::new();
        if let Ok(entries) = fs::read_dir(dir) {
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
        }
        DirectoryContext {
            root: root.to_path_buf(),
            dir: dir.to_path_buf(),
            rel: rel.to_string(),
            files,
            dirs,
        }
    }

    fn root_context(root: &Path) -> DirectoryContext {
        context(root, root, "")
    }

    fn keys(drafts: &[CommandDraft]) -> Vec<&str> {
        drafts.iter().map(|draft| draft.key.as_str()).collect()
    }

    #[test]
    fn package_json_discovers_scripts_with_manager_and_js_key_order() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("package.json"),
            r#"{"scripts":{"dev":"vite","test":"node --test","build":"vite build","typecheck":"tsc --noEmit"}}"#,
        )
        .unwrap();
        fs::write(dir.path().join("pnpm-lock.yaml"), "lockfileVersion: 9\n").unwrap();
        let drafts = discover_package_json(&root_context(dir.path()));
        let find = |key: &str| drafts.iter().find(|draft| draft.key == key).unwrap();
        assert_eq!(find("dev").provider, "package.json");
        assert_eq!(find("dev").name, "dev");
        assert_eq!(find("dev").command, "pnpm run dev");
        assert_eq!(find("dev").description.as_deref(), Some("vite"));
        assert_eq!(keys(&drafts), vec!["dev", "test", "build", "typecheck"]);
    }

    #[test]
    fn package_json_resolves_package_manager_from_field_and_parent_lockfile() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("pnpm-lock.yaml"), "").unwrap();
        let nested = dir.path().join("packages").join("web");
        fs::create_dir_all(&nested).unwrap();
        fs::write(
            nested.join("package.json"),
            r#"{"scripts":{"dev":"nuxt dev"}}"#,
        )
        .unwrap();
        let parent_ctx = context(dir.path(), &nested, "packages/web");
        assert_eq!(
            discover_package_json(&parent_ctx)[0].command,
            "pnpm run dev"
        );

        fs::write(
            dir.path().join("package.json"),
            r#"{"packageManager":"yarn@4.0.0","scripts":{"dev":"vite"}}"#,
        )
        .unwrap();
        let override_ctx = root_context(dir.path());
        assert_eq!(
            discover_package_json(&override_ctx)[0].command,
            "yarn run dev"
        );
    }

    #[test]
    fn package_json_orders_array_index_keys_and_truncates_descriptions() {
        let dir = tempfile::tempdir().unwrap();
        let content = serde_json::json!({
            "scripts": {
                "10": "echo ten",
                "2": "echo two",
                "emoji": "😀".repeat(120),
                "boundary": format!("{}😀", "a".repeat(199)),
                "skip": 42,
                " ": "ignored"
            }
        });
        fs::write(dir.path().join("package.json"), content.to_string()).unwrap();
        let drafts = discover_package_json(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["2", "10", "emoji", "boundary"]);
        let emoji = drafts.iter().find(|draft| draft.key == "emoji").unwrap();
        assert_eq!(emoji.description, Some("😀".repeat(100)));
        let boundary = drafts.iter().find(|draft| draft.key == "boundary").unwrap();
        assert_eq!(boundary.description, Some("a".repeat(199)));
    }

    #[test]
    fn cargo_provider_detects_packages_binaries_and_tests() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let drafts = discover_cargo(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["run", "test", "build"]);
        assert_eq!(drafts[0].provider, "Cargo.toml");
        assert_eq!(drafts[0].name, "cargo run");
        assert_eq!(drafts[0].command, "cargo run");
        assert_eq!(drafts[1].command, "cargo test");
        assert_eq!(drafts[2].command, "cargo build");

        let lib_dir = tempfile::tempdir().unwrap();
        fs::write(lib_dir.path().join("Cargo.toml"), "[lib]\n").unwrap();
        assert_eq!(
            keys(&discover_cargo(&root_context(lib_dir.path()))),
            vec!["test", "build"]
        );
        fs::create_dir_all(lib_dir.path().join("src")).unwrap();
        fs::write(lib_dir.path().join("src").join("main.rs"), "fn main() {}\n").unwrap();
        assert_eq!(
            keys(&discover_cargo(&root_context(lib_dir.path()))),
            vec!["run", "test", "build"]
        );

        let bin_dir = tempfile::tempdir().unwrap();
        fs::write(
            bin_dir.path().join("Cargo.toml"),
            "[[bin]]\nname = \"app\"\n",
        )
        .unwrap();
        assert_eq!(
            keys(&discover_cargo(&root_context(bin_dir.path()))),
            vec!["run", "test", "build"]
        );
    }

    #[test]
    fn go_provider_detects_run_from_main_or_cmd() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("go.mod"), "module example.com/app\n").unwrap();
        let drafts = discover_go(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["test", "build"]);
        assert_eq!(drafts[0].provider, "go.mod");
        assert_eq!(drafts[0].name, "go test");
        assert_eq!(drafts[0].command, "go test ./...");
        assert_eq!(drafts[1].name, "go build");
        assert_eq!(drafts[1].command, "go build ./...");

        fs::write(dir.path().join("main.go"), "package main\n").unwrap();
        let drafts = discover_go(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["run", "test", "build"]);
        assert_eq!(drafts[0].command, "go run .");

        fs::remove_file(dir.path().join("main.go")).unwrap();
        fs::create_dir(dir.path().join("cmd")).unwrap();
        assert_eq!(keys(&discover_go(&root_context(dir.path())))[0], "run");
    }

    #[test]
    fn python_provider_handles_manage_uv_lock_tests_and_scripts() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("manage.py"), "print('x')\n").unwrap();
        fs::create_dir(dir.path().join("tests")).unwrap();
        let drafts = discover_python(&root_context(dir.path()));
        assert_eq!(
            keys(&drafts),
            vec!["manage:runserver", "manage:test", "pytest"]
        );
        assert_eq!(drafts[0].provider, "manage.py");
        assert_eq!(drafts[0].name, "runserver");
        assert_eq!(drafts[0].command, "python manage.py runserver");
        assert_eq!(
            drafts[0].description.as_deref(),
            Some("python manage.py runserver")
        );
        assert_eq!(drafts[1].name, "test");
        assert_eq!(drafts[1].command, "python manage.py test");
        assert_eq!(drafts[2].provider, "manage.py");
        assert_eq!(drafts[2].command, "pytest");

        let uv_dir = tempfile::tempdir().unwrap();
        fs::write(uv_dir.path().join("pyproject.toml"), "[project]\n").unwrap();
        fs::write(uv_dir.path().join("uv.lock"), "").unwrap();
        fs::write(uv_dir.path().join("main.py"), "print('main')\n").unwrap();
        fs::write(uv_dir.path().join("app.py"), "print('app')\n").unwrap();
        let drafts = discover_python(&root_context(uv_dir.path()));
        assert_eq!(keys(&drafts), vec!["pytest", "main.py", "app.py"]);
        let pytest = drafts.iter().find(|draft| draft.key == "pytest").unwrap();
        assert_eq!(pytest.provider, "uv.lock");
        assert_eq!(pytest.command, "uv run pytest");
        assert_eq!(drafts[1].provider, "main.py");
        assert_eq!(drafts[1].command, "python main.py");
        assert_eq!(drafts[2].provider, "app.py");
        assert_eq!(drafts[2].command, "python app.py");

        let tests_dir = tempfile::tempdir().unwrap();
        fs::write(tests_dir.path().join("main.py"), "print('x')\n").unwrap();
        fs::create_dir(tests_dir.path().join("tests")).unwrap();
        let drafts = discover_python(&root_context(tests_dir.path()));
        let pytest = drafts.iter().find(|draft| draft.key == "pytest").unwrap();
        assert_eq!(pytest.provider, "tests");
        assert_eq!(pytest.command, "pytest");

        let empty_dir = tempfile::tempdir().unwrap();
        assert!(discover_python(&root_context(empty_dir.path())).is_empty());
    }

    #[test]
    fn makefile_provider_skips_assignment_and_directive_targets() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Makefile"),
            "include: other.mk\ndefine: block\nendef: done\nVAR := 1\nbuild: deps\n\ttouch x\ntest: build\nbuild: again\n",
        )
        .unwrap();
        let drafts = discover_makefile(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["build", "test"]);
        assert_eq!(drafts[0].provider, "Makefile");
        assert_eq!(drafts[0].name, "make build");
        assert_eq!(drafts[0].command, "make build");
        assert_eq!(drafts[1].name, "make test");
        assert_eq!(drafts[1].command, "make test");

        fs::write(dir.path().join("GNUmakefile"), "all:\n\t@true\n").unwrap();
        let drafts = discover_makefile(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["all"]);
        assert_eq!(drafts[0].provider, "GNUmakefile");
    }

    #[test]
    fn justfile_provider_skips_aliases_exports_and_assignments() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("justfile"),
            "alias b := build\nexport FOO := \"bar\"\nbuild:\n\techo build\ntest filter=\"x\": build\nVAR := \"y\"\n",
        )
        .unwrap();
        let drafts = discover_justfile(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["build", "test"]);
        assert_eq!(drafts[0].provider, "justfile");
        assert_eq!(drafts[0].name, "just build");
        assert_eq!(drafts[0].command, "just build");
        assert_eq!(drafts[1].name, "just test");
        assert_eq!(drafts[1].command, "just test");
    }

    #[test]
    fn taskfile_provider_reads_tasks_section() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Taskfile.yml"),
            "version: '3'\ntasks: # tasks section\n  build:\n    cmds:\n      - echo build\n  test:\n    desc: test\nother:\n  ignored: true\n",
        )
        .unwrap();
        let drafts = discover_taskfile(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["build", "test"]);
        assert_eq!(drafts[0].provider, "Taskfile.yml");
        assert_eq!(drafts[0].name, "task build");
        assert_eq!(drafts[0].command, "task build");
        assert_eq!(drafts[1].name, "task test");
        assert_eq!(drafts[1].command, "task test");
    }

    #[test]
    fn composer_provider_orders_scripts_and_skips_empty_keys() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("composer.json"),
            r#"{"scripts":{"lint":"phpcs","10":"echo ten","2":"echo two"," ":"ignored"}}"#,
        )
        .unwrap();
        let drafts = discover_composer(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["2", "10", "lint"]);
        let lint = drafts.iter().find(|draft| draft.key == "lint").unwrap();
        assert_eq!(lint.provider, "composer.json");
        assert_eq!(lint.name, "composer lint");
        assert_eq!(lint.command, "composer run lint");
        assert!(lint.description.is_none());

        fs::write(dir.path().join("composer.json"), "{broken").unwrap();
        assert!(discover_composer(&root_context(dir.path())).is_empty());
    }

    #[test]
    fn jvm_provider_uses_platform_wrappers_for_maven_and_gradle() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("pom.xml"), "<project/>").unwrap();
        let drafts = discover_jvm(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["test", "package"]);
        assert_eq!(drafts[0].provider, "pom.xml");
        assert_eq!(drafts[0].name, "mvn test");
        assert_eq!(drafts[0].command, "mvn test");
        assert_eq!(drafts[1].name, "mvn package");
        assert_eq!(drafts[1].command, "mvn package");

        fs::write(dir.path().join("mvnw"), "").unwrap();
        fs::write(dir.path().join("mvnw.cmd"), "").unwrap();
        let drafts = discover_jvm(&root_context(dir.path()));
        let expected_mvn = if cfg!(windows) {
            "mvnw.cmd test"
        } else {
            "./mvnw test"
        };
        assert_eq!(drafts[0].command, expected_mvn);
        assert_eq!(drafts[0].name, "mvn test");

        fs::remove_file(dir.path().join("pom.xml")).unwrap();
        fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let drafts = discover_jvm(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["test", "build"]);
        assert_eq!(drafts[0].provider, "build.gradle.kts");
        assert_eq!(drafts[0].name, "gradle test");
        assert_eq!(drafts[0].command, "gradle test");

        fs::write(dir.path().join("gradlew"), "").unwrap();
        fs::write(dir.path().join("gradlew.bat"), "").unwrap();
        let drafts = discover_jvm(&root_context(dir.path()));
        let expected_gradle = if cfg!(windows) {
            "gradlew.bat test"
        } else {
            "./gradlew test"
        };
        assert_eq!(drafts[0].command, expected_gradle);
        assert_eq!(
            drafts[1].command,
            if cfg!(windows) {
                "gradlew.bat build"
            } else {
                "./gradlew build"
            }
        );
    }

    #[test]
    fn dotnet_provider_uses_first_solution_or_project_in_read_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = root_context(dir.path());
        ctx.files.extend(["Z.csproj", "A.csproj"].map(String::from));
        assert_eq!(discover_dotnet(&ctx)[0].provider, "Z.csproj");

        ctx.files.extend(["Z.sln", "A.sln"].map(String::from));
        assert_eq!(discover_dotnet(&ctx)[0].provider, "Z.sln");
    }

    #[test]
    fn dotnet_provider_detects_runnable_projects_and_output_type() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("App.csproj"), "<Project></Project>").unwrap();
        let drafts = discover_dotnet(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["build", "test"]);
        assert_eq!(drafts[0].provider, "App.csproj");
        assert_eq!(drafts[0].name, "dotnet build");
        assert_eq!(drafts[0].command, "dotnet build");
        assert_eq!(drafts[1].name, "dotnet test");
        assert_eq!(drafts[1].command, "dotnet test");

        fs::write(
            dir.path().join("App.csproj"),
            "<Project><PropertyGroup><OutputType> WinExe </OutputType></PropertyGroup></Project>",
        )
        .unwrap();
        let drafts = discover_dotnet(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["run", "build", "test"]);
        assert_eq!(drafts[0].provider, "App.csproj");
        assert_eq!(drafts[0].name, "dotnet run");
        assert_eq!(drafts[0].command, "dotnet run");

        fs::write(dir.path().join("App.csproj"), "<Project></Project>").unwrap();
        fs::write(dir.path().join("Program.cs"), "Console.WriteLine();\n").unwrap();
        let drafts = discover_dotnet(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["run", "build", "test"]);
    }

    #[test]
    fn ruby_provider_uses_rake_and_bundle_exec_with_gemfile() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Rakefile"),
            "task 'build' do\nend\n  task test\n task 'db:migrate'\ntask build\n",
        )
        .unwrap();
        let drafts = discover_ruby(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["build", "test", "db:migrate"]);
        assert_eq!(drafts[0].provider, "Rakefile");
        assert_eq!(drafts[0].name, "rake build");
        assert_eq!(drafts[0].command, "rake build");
        assert_eq!(drafts[1].command, "rake test");

        fs::write(
            dir.path().join("Gemfile"),
            "source 'https://rubygems.org'\n",
        )
        .unwrap();
        let drafts = discover_ruby(&root_context(dir.path()));
        assert_eq!(drafts[0].command, "bundle exec rake build");
        assert_eq!(drafts[1].command, "bundle exec rake test");
        assert_eq!(drafts[2].command, "bundle exec rake db:migrate");
    }

    #[test]
    fn docker_compose_provider_discovers_up_and_down() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("docker-compose.yml"), "services: {}\n").unwrap();
        let drafts = discover_docker_compose(&root_context(dir.path()));
        assert_eq!(keys(&drafts), vec!["up", "down"]);
        assert_eq!(drafts[0].provider, "docker-compose.yml");
        assert_eq!(drafts[0].name, "docker compose up");
        assert_eq!(drafts[0].command, "docker compose up");
        assert_eq!(drafts[1].name, "docker compose down");
        assert_eq!(drafts[1].command, "docker compose down");
    }
}
