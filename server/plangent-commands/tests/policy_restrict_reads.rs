//! Integration tests for read-scope restrictions and `WriteScopeRule`.

use std::fs;
use std::path::Path;

use plangent_commands::{
    evaluate_fs_operation, evaluate_permission, DecisionOutcome, DecisionReasonKind,
    EvaluateFsRequest, EvaluatePermissionRequest, FolderScope, FsOperationKind, PermissionPolicy,
    ToolCallContext, WriteScopeRule,
};
use serde_json::json;
use tempfile::TempDir;

fn path_text(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn folder_scope(
    root: &Path,
    writable: &[&Path],
    read_only: &[&Path],
    restrict_reads: bool,
) -> FolderScope {
    FolderScope {
        root: Some(path_text(root)),
        writable: writable.iter().map(|path| path_text(path)).collect(),
        read_only: read_only.iter().map(|path| path_text(path)).collect(),
        restrict_writes: false,
        restrict_reads,
    }
}

fn permission_request(
    policy: PermissionPolicy,
    tool_call: ToolCallContext,
    scope: Option<FolderScope>,
) -> EvaluatePermissionRequest {
    EvaluatePermissionRequest {
        policy,
        tool_call,
        scope,
        role: None,
        redirect_commands: false,
        is_application_tool: false,
        rules: Vec::new(),
        cwd: None,
        write_scope: None,
    }
}

fn fs_request(
    policy: PermissionPolicy,
    operation: FsOperationKind,
    path: &Path,
    scope: Option<FolderScope>,
) -> EvaluateFsRequest {
    EvaluateFsRequest {
        policy,
        operation,
        path: path_text(path),
        scope,
        role: None,
        rules: Vec::new(),
        write_scope: None,
    }
}

fn execute_tool(command: &str) -> ToolCallContext {
    ToolCallContext {
        kind: Some("execute".to_string()),
        title: Some("Shell command".to_string()),
        raw_input: json!({ "command": command }),
        locations: Vec::new(),
        diff_paths: Vec::new(),
    }
}

fn read_tool(path: &str) -> ToolCallContext {
    ToolCallContext {
        kind: Some("read".to_string()),
        title: Some("Read file".to_string()),
        raw_input: json!({ "file_path": path }),
        locations: vec![path.to_string()],
        diff_paths: Vec::new(),
    }
}

fn search_tool(path: Option<&str>) -> ToolCallContext {
    let raw_input = match path {
        Some(path) => json!({ "pattern": "secret", "path": path }),
        None => json!({ "pattern": "secret" }),
    };
    ToolCallContext {
        kind: Some("search".to_string()),
        title: Some("Search".to_string()),
        raw_input,
        locations: Vec::new(),
        diff_paths: Vec::new(),
    }
}

fn write_tool(kind: &str, path: &str) -> ToolCallContext {
    ToolCallContext {
        kind: Some(kind.to_string()),
        title: Some("Edit file".to_string()),
        raw_input: json!({}),
        locations: vec![path.to_string()],
        diff_paths: if kind == "edit" {
            vec![path.to_string()]
        } else {
            Vec::new()
        },
    }
}

fn try_symlink_dir(source: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, link).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(source, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(source)
            .output()
            .is_ok_and(|output| output.status.success())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source, link);
        false
    }
}

fn require_symlink_dir_or_skip(source: &Path, link: &Path, test: &str) -> bool {
    if try_symlink_dir(source, link) {
        return true;
    }
    if std::env::var_os("PLANGENT_ALLOW_SYMLINK_SKIP").is_some() {
        eprintln!(
            "SKIPPED {test}: symlink creation is unavailable and PLANGENT_ALLOW_SYMLINK_SKIP is set"
        );
        return false;
    }
    panic!(
        "{test} requires symlink support; set PLANGENT_ALLOW_SYMLINK_SKIP=1 to explicitly skip the physical boundary check"
    );
}

fn setup_roots() -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
    let directory = TempDir::new().expect("temp directory");
    let base = directory.path().to_path_buf();
    let workspace = base.join("workspace");
    let outside = base.join("outside");
    fs::create_dir_all(&workspace).expect("create workspace");
    fs::create_dir_all(&outside).expect("create outside folder");
    fs::write(workspace.join("readme.md"), "inside").expect("write inside file");
    fs::write(outside.join("secret.txt"), "outside").expect("write outside file");
    (directory, workspace, outside)
}

#[test]
fn restrict_reads_denies_native_read_and_search_outside_roots() {
    let (_directory, workspace, outside) = setup_roots();
    let scope = folder_scope(&workspace, &[], &[], true);

    for path in [
        path_text(&workspace.join("readme.md")),
        "readme.md".to_string(),
    ] {
        let request = permission_request(
            PermissionPolicy::AllowAll,
            read_tool(&path),
            Some(scope.clone()),
        );
        let decision = evaluate_permission(&request).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Allow, "{path}");
    }

    for path in [
        "../outside/secret.txt".to_string(),
        path_text(&outside.join("secret.txt")),
    ] {
        let request = permission_request(
            PermissionPolicy::AllowAll,
            read_tool(&path),
            Some(scope.clone()),
        );
        let decision = evaluate_permission(&request).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny, "{path}");
        assert_eq!(
            decision.reason_kind,
            DecisionReasonKind::OutsideScope,
            "{path}"
        );
    }

    let inside_search = permission_request(
        PermissionPolicy::AllowAll,
        search_tool(Some(".")),
        Some(scope.clone()),
    );
    assert_eq!(
        evaluate_permission(&inside_search)
            .expect("decision")
            .outcome,
        DecisionOutcome::Allow
    );
    let default_search = permission_request(
        PermissionPolicy::AllowAll,
        search_tool(None),
        Some(scope.clone()),
    );
    assert_eq!(
        evaluate_permission(&default_search)
            .expect("decision")
            .outcome,
        DecisionOutcome::Allow
    );

    let outside_path = path_text(&outside);
    for path in ["../outside", outside_path.as_str()] {
        let outside_search = permission_request(
            PermissionPolicy::AllowAll,
            search_tool(Some(path)),
            Some(scope.clone()),
        );
        let decision = evaluate_permission(&outside_search).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny, "{path}");
        assert_eq!(
            decision.reason_kind,
            DecisionReasonKind::OutsideScope,
            "{path}"
        );
    }
}

#[test]
fn restrict_reads_allows_root_writable_and_read_only_roots() {
    let directory = TempDir::new().expect("temp directory");
    let base = directory.path();
    let root = base.join("root");
    let writable = base.join("writable");
    let read_only = base.join("read-only");
    let outside = base.join("outside");
    for folder in [&root, &writable, &read_only, &outside] {
        fs::create_dir_all(folder).expect("create folder");
    }
    let root_file = root.join("root.txt");
    let writable_file = writable.join("writable.txt");
    let read_only_file = read_only.join("docs.txt");
    let outside_file = outside.join("secret.txt");
    for file in [&root_file, &writable_file, &read_only_file, &outside_file] {
        fs::write(file, "content").expect("write file");
    }
    let scope = folder_scope(&root, &[&writable], &[&read_only], true);

    for file in [&root_file, &writable_file, &read_only_file] {
        let request = permission_request(
            PermissionPolicy::AllowAll,
            read_tool(&path_text(file)),
            Some(scope.clone()),
        );
        assert_eq!(
            evaluate_permission(&request).expect("decision").outcome,
            DecisionOutcome::Allow,
            "native read {}",
            file.display()
        );

        let fs_request = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Read,
            file,
            Some(scope.clone()),
        );
        assert_eq!(
            evaluate_fs_operation(&fs_request)
                .expect("decision")
                .outcome,
            DecisionOutcome::Allow,
            "fs read {}",
            file.display()
        );

        let command = format!("cat '{}'", path_text(file));
        let shell_request = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool(&command),
            Some(scope.clone()),
        );
        assert_eq!(
            evaluate_permission(&shell_request)
                .expect("decision")
                .outcome,
            DecisionOutcome::Allow,
            "plain read {command}"
        );
    }

    let outside_native = permission_request(
        PermissionPolicy::AllowAll,
        read_tool(&path_text(&outside_file)),
        Some(scope.clone()),
    );
    let decision = evaluate_permission(&outside_native).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

    let outside_fs = fs_request(
        PermissionPolicy::AllowAll,
        FsOperationKind::Read,
        &outside_file,
        Some(scope.clone()),
    );
    let decision = evaluate_fs_operation(&outside_fs).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

    let outside_command = format!("cat '{}'", path_text(&outside_file));
    let outside_shell = permission_request(
        PermissionPolicy::AllowAll,
        execute_tool(&outside_command),
        Some(scope.clone()),
    );
    let decision = evaluate_permission(&outside_shell).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
}

#[test]
fn restrict_reads_blocks_symlink_escape() {
    let (_directory, workspace, outside) = setup_roots();
    let link = workspace.join("escape");
    if !require_symlink_dir_or_skip(&outside, &link, "restrict_reads_blocks_symlink_escape") {
        return;
    }
    let scope = folder_scope(&workspace, &[], &[], true);
    let escaped_file = link.join("secret.txt");

    let native = permission_request(
        PermissionPolicy::AllowAll,
        read_tool(&path_text(&escaped_file)),
        Some(scope.clone()),
    );
    let decision = evaluate_permission(&native).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

    let fs = fs_request(
        PermissionPolicy::AllowAll,
        FsOperationKind::Read,
        &escaped_file,
        Some(scope.clone()),
    );
    let decision = evaluate_fs_operation(&fs).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

    let shell = permission_request(
        PermissionPolicy::AllowAll,
        execute_tool(&format!("cat '{}'", path_text(&escaped_file))),
        Some(scope.clone()),
    );
    let decision = evaluate_permission(&shell).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

    let search = permission_request(
        PermissionPolicy::AllowAll,
        search_tool(Some(&path_text(&link))),
        Some(scope),
    );
    let decision = evaluate_permission(&search).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
}

#[test]
fn restrict_reads_false_keeps_existing_behavior() {
    let (_directory, workspace, outside) = setup_roots();
    let scope = folder_scope(&workspace, &[], &[], false);
    let outside_file = path_text(&outside.join("secret.txt"));

    let native = permission_request(
        PermissionPolicy::AllowAll,
        read_tool(&outside_file),
        Some(scope.clone()),
    );
    assert_eq!(
        evaluate_permission(&native).expect("decision").outcome,
        DecisionOutcome::Allow
    );

    let fs = fs_request(
        PermissionPolicy::AllowAll,
        FsOperationKind::Read,
        &outside.join("secret.txt"),
        Some(scope.clone()),
    );
    assert_eq!(
        evaluate_fs_operation(&fs).expect("decision").outcome,
        DecisionOutcome::Allow
    );

    let shell = permission_request(
        PermissionPolicy::AllowAll,
        execute_tool(&format!("cat '{outside_file}'")),
        Some(scope.clone()),
    );
    assert_eq!(
        evaluate_permission(&shell).expect("decision").outcome,
        DecisionOutcome::Allow
    );

    let search = permission_request(
        PermissionPolicy::AllowAll,
        search_tool(Some(&path_text(&outside))),
        Some(scope.clone()),
    );
    assert_eq!(
        evaluate_permission(&search).expect("decision").outcome,
        DecisionOutcome::Allow
    );

    let ask = permission_request(PermissionPolicy::Ask, read_tool(&outside_file), Some(scope));
    let decision = evaluate_permission(&ask).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Ask);
    assert_eq!(decision.reason_kind, DecisionReasonKind::Policy);
}

#[test]
fn write_scope_standard_preserves_existing_write_behavior() {
    let directory = TempDir::new().expect("temp directory");
    let base = directory.path();
    let repo = base.join("repo");
    let outside = base.join("outside");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&outside).expect("create outside");
    let base_scope = folder_scope(&repo, &[&repo], &[], false);

    for write_scope in [None, Some(WriteScopeRule::Standard)] {
        let mut inside = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "inside.ts"),
            Some(base_scope.clone()),
        );
        inside.write_scope = write_scope;
        assert_eq!(
            evaluate_permission(&inside).expect("decision").outcome,
            DecisionOutcome::Allow,
            "{write_scope:?}"
        );

        let mut delete = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("delete", "inside.ts"),
            Some(base_scope.clone()),
        );
        delete.write_scope = write_scope;
        assert_eq!(
            evaluate_permission(&delete).expect("decision").outcome,
            DecisionOutcome::Allow,
            "{write_scope:?}"
        );

        let mut outside_edit = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", &path_text(&outside.join("outside.ts"))),
            Some(base_scope.clone()),
        );
        outside_edit.write_scope = write_scope;
        let decision = evaluate_permission(&outside_edit).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Ask, "{write_scope:?}");
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
    }

    let shell_write = format!(
        "Set-Content -LiteralPath '{}' -Value 'updated'",
        path_text(&repo.join("file.txt"))
    );
    let mut shell = permission_request(
        PermissionPolicy::AllowEdits,
        execute_tool(&shell_write),
        Some(base_scope),
    );
    shell.write_scope = Some(WriteScopeRule::Standard);
    assert_eq!(
        evaluate_permission(&shell).expect("decision").outcome,
        DecisionOutcome::Allow
    );
}

#[test]
fn write_scope_root_only_restricts_writes_to_session_root() {
    let directory = TempDir::new().expect("temp directory");
    let base = directory.path();
    let repo = base.join("repo");
    let outside = base.join("outside");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&outside).expect("create outside");
    let repo_scope = folder_scope(&repo, &[&repo], &[], false);
    let link = repo.join("escape");
    let link_created = try_symlink_dir(&outside, &link);

    for (role, write_scope) in [
        (None, Some(WriteScopeRule::RootOnly)),
        (Some("code-fixer"), None),
    ] {
        let mut inside = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "inside.ts"),
            Some(repo_scope.clone()),
        );
        inside.role = role.map(str::to_string);
        inside.write_scope = write_scope;
        assert_eq!(
            evaluate_permission(&inside).expect("decision").outcome,
            DecisionOutcome::Allow,
            "{role:?} {write_scope:?}"
        );

        let mut outside_edit = permission_request(
            PermissionPolicy::AllowAll,
            write_tool("edit", "../outside/outside.ts"),
            Some(repo_scope.clone()),
        );
        outside_edit.role = role.map(str::to_string);
        outside_edit.write_scope = write_scope;
        let decision = evaluate_permission(&outside_edit).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

        let mut fs_inside = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Write,
            &repo.join("inside.ts"),
            Some(repo_scope.clone()),
        );
        fs_inside.role = role.map(str::to_string);
        fs_inside.write_scope = write_scope;
        assert_eq!(
            evaluate_fs_operation(&fs_inside).expect("decision").outcome,
            DecisionOutcome::Allow
        );

        let mut fs_outside = fs_request(
            PermissionPolicy::AllowAll,
            FsOperationKind::Write,
            &outside.join("outside.ts"),
            Some(repo_scope.clone()),
        );
        fs_outside.role = role.map(str::to_string);
        fs_outside.write_scope = write_scope;
        let decision = evaluate_fs_operation(&fs_outside).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

        let shell_write = format!(
            "Set-Content -LiteralPath '{}' -Value 'updated'",
            path_text(&repo.join("file.txt"))
        );
        let mut shell = permission_request(
            PermissionPolicy::AllowAll,
            execute_tool(&shell_write),
            Some(repo_scope.clone()),
        );
        shell.role = role.map(str::to_string);
        shell.write_scope = write_scope;
        let decision = evaluate_permission(&shell).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(
            decision.reason_kind,
            DecisionReasonKind::ShellFileWriteRefused
        );

        if link_created {
            let escaped = link.join("escaped.ts");
            let mut symlink_edit = permission_request(
                PermissionPolicy::AllowAll,
                write_tool("edit", &path_text(&escaped)),
                Some(repo_scope.clone()),
            );
            symlink_edit.role = role.map(str::to_string);
            symlink_edit.write_scope = write_scope;
            let decision = evaluate_permission(&symlink_edit).expect("decision");
            assert_eq!(decision.outcome, DecisionOutcome::Deny);
            assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
        }
    }
}

#[test]
fn write_scope_root_only_no_delete_move_denies_mutation_tools() {
    let directory = TempDir::new().expect("temp directory");
    let base = directory.path();
    let repo = base.join("repo");
    let outside = base.join("outside");
    fs::create_dir_all(&repo).expect("create repo");
    fs::create_dir_all(&outside).expect("create outside");
    let repo_scope = folder_scope(&repo, &[&repo], &[], false);

    for (role, write_scope, policy) in [
        (
            None,
            Some(WriteScopeRule::RootOnlyNoDeleteMove),
            PermissionPolicy::AllowAll,
        ),
        (
            Some("conflict-resolver"),
            None,
            PermissionPolicy::AllowEdits,
        ),
    ] {
        let mut inside = permission_request(
            policy,
            write_tool("edit", "inside.ts"),
            Some(repo_scope.clone()),
        );
        inside.role = role.map(str::to_string);
        inside.write_scope = write_scope;
        assert_eq!(
            evaluate_permission(&inside).expect("decision").outcome,
            DecisionOutcome::Allow,
            "{role:?} {write_scope:?}"
        );

        let mut outside_edit = permission_request(
            policy,
            write_tool("edit", &path_text(&outside.join("outside.ts"))),
            Some(repo_scope.clone()),
        );
        outside_edit.role = role.map(str::to_string);
        outside_edit.write_scope = write_scope;
        let decision = evaluate_permission(&outside_edit).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);

        for kind in ["delete", "move"] {
            let mut mutation = permission_request(
                policy,
                write_tool(kind, "inside.ts"),
                Some(repo_scope.clone()),
            );
            mutation.role = role.map(str::to_string);
            mutation.write_scope = write_scope;
            let decision = evaluate_permission(&mutation).expect("decision");
            assert_eq!(decision.outcome, DecisionOutcome::Deny, "{kind}");
        }

        let shell_write = format!(
            "Set-Content -LiteralPath '{}' -Value 'updated'",
            path_text(&repo.join("file.txt"))
        );
        let mut shell =
            permission_request(policy, execute_tool(&shell_write), Some(repo_scope.clone()));
        shell.role = role.map(str::to_string);
        shell.write_scope = write_scope;
        let decision = evaluate_permission(&shell).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(
            decision.reason_kind,
            DecisionReasonKind::ShellFileWriteRefused
        );

        let mut fs_inside = fs_request(
            policy,
            FsOperationKind::Write,
            &repo.join("inside.ts"),
            Some(repo_scope.clone()),
        );
        fs_inside.role = role.map(str::to_string);
        fs_inside.write_scope = write_scope;
        assert_eq!(
            evaluate_fs_operation(&fs_inside).expect("decision").outcome,
            DecisionOutcome::Allow
        );

        let mut fs_outside = fs_request(
            policy,
            FsOperationKind::Write,
            &outside.join("outside.ts"),
            Some(repo_scope.clone()),
        );
        fs_outside.role = role.map(str::to_string);
        fs_outside.write_scope = write_scope;
        let decision = evaluate_fs_operation(&fs_outside).expect("decision");
        assert_eq!(decision.outcome, DecisionOutcome::Deny);
        assert_eq!(decision.reason_kind, DecisionReasonKind::OutsideScope);
    }

    let mut conflict_shell = permission_request(
        PermissionPolicy::AllowEdits,
        execute_tool("npm install"),
        Some(repo_scope),
    );
    conflict_shell.role = Some("conflict-resolver".to_string());
    let decision = evaluate_permission(&conflict_shell).expect("decision");
    assert_eq!(decision.outcome, DecisionOutcome::Deny);
    assert_eq!(decision.reason_kind, DecisionReasonKind::Policy);
}
