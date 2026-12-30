use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use plangent_agent_instructions::{
    AgentInstructions, AgentInstructionsError, AgentLayoutDescriptor, InstructionExportItem,
    InstructionKind, InstructionScope, LayoutProfile, LayoutSlot, MainLayout, ProjectExcludeTarget,
};
use plangent_git::Git;

fn instructions() -> AgentInstructions {
    AgentInstructions::new(Git::default())
}

fn run_git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(path: &Path) {
    fs::create_dir_all(path).expect("repo folder");
    run_git(path, &["init", "-b", "main"]);
}

fn exclude_path(repo: &Path) -> PathBuf {
    repo.join(".git").join("info").join("exclude")
}

fn write_exclude(repo: &Path, content: &str) {
    let exclude = exclude_path(repo);
    fs::create_dir_all(exclude.parent().expect("info folder")).expect("info folder");
    fs::write(exclude, content).expect("write exclude");
}

fn read_exclude(repo: &Path) -> String {
    fs::read_to_string(exclude_path(repo)).expect("read exclude")
}

fn layout_profile(
    skills_dir: &str,
    commands_dir: &str,
    global_root: &Path,
    main_file: &str,
) -> LayoutProfile {
    LayoutProfile {
        skills: Some(LayoutSlot {
            dir: skills_dir.to_string(),
            global: global_root.join("skills").to_string_lossy().into_owned(),
            file: "plangent-<slug>/SKILL.md".to_string(),
            as_skill: false,
            as_merged: false,
        }),
        commands: Some(LayoutSlot {
            dir: commands_dir.to_string(),
            global: global_root.join("commands").to_string_lossy().into_owned(),
            file: "plangent-<slug>.md".to_string(),
            as_skill: false,
            as_merged: false,
        }),
        main: Some(MainLayout {
            file: main_file.to_string(),
            global: global_root.join(main_file).to_string_lossy().into_owned(),
        }),
    }
}

fn descriptor(
    id: &str,
    name: &str,
    active: bool,
    profile: Option<LayoutProfile>,
) -> AgentLayoutDescriptor {
    AgentLayoutDescriptor {
        agent_id: id.to_string(),
        agent_name: name.to_string(),
        active,
        layout_profile: profile,
    }
}

fn item(
    kind: InstructionKind,
    scope: InstructionScope,
    slug: &str,
    description: &str,
    body: &str,
    roots: Vec<PathBuf>,
) -> InstructionExportItem {
    InstructionExportItem {
        slug: slug.to_string(),
        name: format!("Name {slug}"),
        description: description.to_string(),
        kind,
        scope,
        enabled: true,
        agent_filter: Vec::new(),
        default_body: body.to_string(),
        overrides: BTreeMap::new(),
        frontmatter: serde_json::json!({}),
        target_roots: roots,
    }
}

fn manifest_path(root: &Path) -> PathBuf {
    let mut os = root.as_os_str().to_os_string();
    os.push(".instructions.json");
    PathBuf::from(os)
}

fn create_dir_symlink(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

#[test]
fn sync_unsync_and_rollback_cycle_restores_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let global = temp.path().join("global");
    fs::create_dir_all(&root).unwrap();
    let profile = layout_profile(".agent/skills", ".agent/commands", &global, "AGENTS.md");
    let active = vec![descriptor("agent-1", "Agent One", true, Some(profile))];
    let instructions = instructions();
    let items = vec![
        item(
            InstructionKind::Skill,
            InstructionScope::Project,
            "demo",
            "Demo skill",
            "Skill body",
            vec![root.clone()],
        ),
        item(
            InstructionKind::Command,
            InstructionScope::Project,
            "cmd",
            "",
            "Command body",
            vec![root.clone()],
        ),
        item(
            InstructionKind::Main,
            InstructionScope::Project,
            "rules",
            "",
            "Rule line",
            vec![root.clone()],
        ),
    ];

    let backups = instructions.sync_items_files(&items, &active).unwrap();
    assert_eq!(backups.len(), 3);
    assert!(backups
        .iter()
        .all(|entry| entry.previous_bytes_base64.is_none()));

    let skill_path = root.join(".agent/skills/plangent-demo/SKILL.md");
    let command_path = root.join(".agent/commands/plangent-cmd.md");
    let main_path = root.join("AGENTS.md");
    assert_eq!(
        fs::read_to_string(&skill_path).unwrap(),
        "---\nname: demo\ndescription: Demo skill\n---\n\nSkill body"
    );
    assert_eq!(fs::read_to_string(&command_path).unwrap(), "Command body");
    let main = fs::read_to_string(&main_path).unwrap();
    assert_eq!(
        main,
        "<!-- plangent:rules:start -->\nRule line\n<!-- plangent:rules:end -->\n"
    );

    let unsync_backups = instructions
        .unsync_item_files(&items[0], &active, None)
        .unwrap();
    assert!(!skill_path.exists());
    assert!(!root.join(".agent/skills/plangent-demo").exists());
    assert_eq!(unsync_backups.len(), 1);
    assert!(unsync_backups[0].previous_bytes_base64.is_some());

    instructions.rollback_files(&unsync_backups).unwrap();
    assert_eq!(
        fs::read_to_string(&skill_path).unwrap(),
        "---\nname: demo\ndescription: Demo skill\n---\n\nSkill body"
    );

    instructions.rollback_files(&backups).unwrap();
    assert!(!skill_path.exists());
    assert!(!command_path.exists());
    assert!(!main_path.exists());
}

#[test]
fn unsync_item_files_with_backups_captures_removed_and_edited_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let global = temp.path().join("global");
    fs::create_dir_all(&root).unwrap();
    let profile = layout_profile(".agent/skills", ".agent/commands", &global, "AGENTS.md");
    let active = vec![descriptor("agent-1", "Agent One", true, Some(profile))];
    let instructions = instructions();

    let skill = item(
        InstructionKind::Skill,
        InstructionScope::Project,
        "demo",
        "Demo skill",
        "Skill body",
        vec![root.clone()],
    );
    let main = item(
        InstructionKind::Main,
        InstructionScope::Project,
        "rules",
        "",
        "Rule line",
        vec![root.clone()],
    );
    let main_path = root.join("AGENTS.md");
    fs::write(&main_path, "Custom line\n").unwrap();

    instructions
        .sync_items_files(&[skill.clone(), main.clone()], &active)
        .unwrap();
    let skill_path = root.join(".agent/skills/plangent-demo/SKILL.md");
    assert!(skill_path.exists());
    assert!(fs::read_to_string(&main_path)
        .unwrap()
        .contains("Rule line"));

    let skill_backups = instructions
        .unsync_item_files_with_backups(&skill, &active, None)
        .unwrap();
    assert!(!skill_path.exists());
    assert_eq!(skill_backups.len(), 1);
    assert!(skill_backups[0].previous_bytes_base64.is_some());

    let main_backups = instructions
        .unsync_item_files_with_backups(&main, &active, None)
        .unwrap();
    assert_eq!(main_backups.len(), 1);
    assert!(main_backups[0].previous_bytes_base64.is_some());
    assert!(main_path.exists());
    let remaining = fs::read_to_string(&main_path).unwrap();
    assert!(remaining.contains("Custom line"));
    assert!(!remaining.contains("Rule line"));

    instructions.rollback_files(&main_backups).unwrap();
    assert!(fs::read_to_string(&main_path)
        .unwrap()
        .contains("Rule line"));
    instructions.rollback_files(&skill_backups).unwrap();
    assert!(skill_path.exists());
}

#[test]
fn sync_items_files_rolls_back_first_file_when_second_write_fails() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let active = vec![descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &temp.path().join("global"),
            "AGENTS.md",
        )),
    )];
    let instructions = instructions();

    let first_path = root.join(".agent/skills/plangent-first/SKILL.md");
    fs::create_dir_all(first_path.parent().unwrap()).unwrap();
    fs::write(&first_path, "original first content").unwrap();
    let blocker = root.join(".agent/skills/plangent-second");
    fs::write(&blocker, "not a directory").unwrap();

    let items = vec![
        item(
            InstructionKind::Skill,
            InstructionScope::Project,
            "first",
            "First",
            "new first",
            vec![root.clone()],
        ),
        item(
            InstructionKind::Skill,
            InstructionScope::Project,
            "second",
            "Second",
            "new second",
            vec![root.clone()],
        ),
    ];

    let error = instructions.sync_items_files(&items, &active).unwrap_err();
    assert!(
        matches!(error, AgentInstructionsError::Io { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(
        fs::read_to_string(&first_path).unwrap(),
        "original first content"
    );
    assert!(!root.join(".agent/skills/plangent-second/SKILL.md").exists());
    assert_eq!(fs::read_to_string(&blocker).unwrap(), "not a directory");
}

#[test]
fn unsync_item_files_rolls_back_first_deletion_when_second_delete_fails() {
    let temp = tempfile::tempdir().unwrap();
    let root1 = temp.path().join("project-1");
    let root2 = temp.path().join("project-2");
    fs::create_dir_all(&root1).unwrap();
    fs::create_dir_all(&root2).unwrap();
    let active = vec![descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &temp.path().join("global"),
            "AGENTS.md",
        )),
    )];
    let instructions = instructions();
    let skill = item(
        InstructionKind::Skill,
        InstructionScope::Project,
        "demo",
        "Demo",
        "Skill body",
        vec![root1.clone(), root2.clone()],
    );
    instructions
        .sync_items_files(std::slice::from_ref(&skill), &active)
        .unwrap();

    let first_path = root1.join(".agent/skills/plangent-demo/SKILL.md");
    let second_path = root2.join(".agent/skills/plangent-demo/SKILL.md");
    fs::remove_file(&second_path).unwrap();
    fs::create_dir(&second_path).unwrap();

    let error = instructions
        .unsync_item_files(&skill, &active, None)
        .unwrap_err();
    assert!(
        matches!(error, AgentInstructionsError::Io { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(
        fs::read_to_string(&first_path).unwrap(),
        "---\nname: demo\ndescription: Demo\n---\n\nSkill body"
    );
    assert!(second_path.is_dir());
}

#[test]
fn sync_workspace_rolls_back_first_file_when_second_write_fails() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("worktree");
    fs::create_dir_all(&root).unwrap();
    let active = vec![descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &temp.path().join("global"),
            "AGENTS.md",
        )),
    )];
    let instructions = instructions();

    let first_path = root.join(".agent/skills/plangent-first/SKILL.md");
    fs::create_dir_all(first_path.parent().unwrap()).unwrap();
    fs::write(&first_path, "original first content").unwrap();
    let blocker = root.join(".agent/skills/plangent-second");
    fs::write(&blocker, "not a directory").unwrap();

    let items = vec![
        item(
            InstructionKind::Skill,
            InstructionScope::Project,
            "first",
            "First",
            "new first",
            vec![root.clone()],
        ),
        item(
            InstructionKind::Skill,
            InstructionScope::Project,
            "second",
            "Second",
            "new second",
            vec![root.clone()],
        ),
    ];

    let error = instructions
        .sync_workspace(&root, &items, &active)
        .unwrap_err();
    assert!(
        matches!(error, AgentInstructionsError::Io { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(
        fs::read_to_string(&first_path).unwrap(),
        "original first content"
    );
    assert!(!root.join(".agent/skills/plangent-second/SKILL.md").exists());
}

#[tokio::test]
async fn sync_all_writes_active_agents_cleans_orphans_and_updates_excludes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    init_repo(&root);
    write_exclude(&root, "# developer rule\n*.local\n");
    let global = temp.path().join("global");
    let active_agent = descriptor(
        "active",
        "Active",
        true,
        Some(layout_profile(
            ".active/skills",
            ".active/commands",
            &global,
            "AGENTS.md",
        )),
    );
    let inactive_agent = descriptor(
        "inactive",
        "Inactive",
        false,
        Some(layout_profile(
            ".inactive/skills",
            ".inactive/commands",
            &global,
            "INACTIVE.md",
        )),
    );
    let deleted_agent = descriptor(
        "deleted",
        "Deleted",
        false,
        Some(layout_profile(
            ".deleted/skills",
            ".deleted/commands",
            &global,
            "DELETED.md",
        )),
    );

    let orphans = [
        root.join(".active/skills/plangent-orphan/SKILL.md"),
        root.join(".inactive/skills/plangent-old/SKILL.md"),
        root.join(".deleted/skills/plangent-gone/SKILL.md"),
    ];
    for orphan in &orphans {
        fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        fs::write(orphan, "orphan").unwrap();
    }
    let user_skill = root.join(".active/skills/user-skill/SKILL.md");
    fs::create_dir_all(user_skill.parent().unwrap()).unwrap();
    fs::write(&user_skill, "user skill").unwrap();
    let user_notes = root.join(".inactive/skills/notes.txt");
    fs::create_dir_all(user_notes.parent().unwrap()).unwrap();
    fs::write(&user_notes, "notes").unwrap();

    let mut items = vec![
        item(
            InstructionKind::Skill,
            InstructionScope::Project,
            "keep",
            "Keep desc",
            "Keep body",
            vec![root.clone()],
        ),
        item(
            InstructionKind::Main,
            InstructionScope::Project,
            "rules",
            "",
            "Main rules",
            vec![root.clone()],
        ),
    ];
    let mut disabled = item(
        InstructionKind::Skill,
        InstructionScope::Project,
        "disabled",
        "Disabled",
        "Disabled body",
        vec![root.clone()],
    );
    disabled.enabled = false;
    items.push(disabled);

    let instructions = AgentInstructions::new(Git::default());
    let projects = vec![ProjectExcludeTarget {
        repo_path: root.clone(),
        hide_from_git: true,
        has_project_main: true,
    }];
    instructions
        .sync_all(
            &items,
            &[active_agent.clone(), inactive_agent, deleted_agent],
            &projects,
        )
        .await
        .unwrap();

    let kept_skill = root.join(".active/skills/plangent-keep/SKILL.md");
    assert_eq!(
        fs::read_to_string(&kept_skill).unwrap(),
        "---\nname: keep\ndescription: Keep desc\n---\n\nKeep body"
    );
    assert!(!root
        .join(".active/skills/plangent-disabled/SKILL.md")
        .exists());
    let main = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(main.contains("<!-- plangent:rules:start -->\nMain rules\n<!-- plangent:rules:end -->"));

    for orphan in &orphans {
        assert!(!orphan.exists(), "orphan must be removed: {orphan:?}");
        assert!(
            !orphan.parent().unwrap().exists(),
            "empty orphan directory must be removed: {:?}",
            orphan.parent()
        );
    }
    assert_eq!(fs::read_to_string(&user_skill).unwrap(), "user skill");
    assert_eq!(fs::read_to_string(&user_notes).unwrap(), "notes");

    let content = read_exclude(&root);
    assert!(content.contains("# developer rule\n*.local"));
    assert!(content
        .contains("# >>> plangent\n.plangent/\n.active/skills/plangent-*\n.active/commands/plangent-*\nAGENTS.md\n# <<< plangent"));

    // The updated exclude block is derived only from active layouts.
    let updated_agent = descriptor(
        "active",
        "Active",
        true,
        Some(layout_profile(
            ".next/skills",
            ".next/commands",
            &global,
            "AGENTS.md",
        )),
    );
    let next_instructions = AgentInstructions::new(Git::default());
    next_instructions
        .sync_excludes(&projects, &[updated_agent])
        .await
        .unwrap();
    let content = read_exclude(&root);
    assert!(content.contains("# developer rule\n*.local"));
    assert!(content
        .contains("# >>> plangent\n.plangent/\n.next/skills/plangent-*\n.next/commands/plangent-*\nAGENTS.md\n# <<< plangent"));
    assert!(!content.contains(".active/skills/plangent-*"));
}

#[tokio::test]
async fn sync_excludes_applies_and_removes_managed_block() {
    let temp = tempfile::tempdir().unwrap();
    let hidden = temp.path().join("hidden");
    let repo = temp.path().join("repo");
    init_repo(&hidden);
    init_repo(&repo);
    write_exclude(
        &repo,
        "# developer rule\n\n# >>> plangent\n.old-entry/\n# <<< plangent\n",
    );
    let active = vec![descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &temp.path().join("global"),
            "CLAUDE.md",
        )),
    )];
    let instructions = AgentInstructions::new(Git::default());
    instructions
        .sync_excludes(
            &[
                ProjectExcludeTarget {
                    repo_path: hidden.clone(),
                    hide_from_git: true,
                    has_project_main: false,
                },
                ProjectExcludeTarget {
                    repo_path: repo.clone(),
                    hide_from_git: false,
                    has_project_main: true,
                },
            ],
            &active,
        )
        .await
        .unwrap();
    let content = read_exclude(&hidden);
    assert!(content.contains(
        "# >>> plangent\n.plangent/\n.agent/skills/plangent-*\n.agent/commands/plangent-*\n# <<< plangent"
    ));
    let removed = read_exclude(&repo);
    assert!(removed.contains("# developer rule"));
    assert!(!removed.contains("# >>> plangent"));
    assert!(!removed.contains(".old-entry/"));
}

#[tokio::test]
async fn sync_excludes_skips_plain_directory_without_git() {
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    fs::create_dir_all(&plain).unwrap();
    let active = vec![descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &temp.path().join("global"),
            "CLAUDE.md",
        )),
    )];
    instructions()
        .sync_excludes(
            &[ProjectExcludeTarget {
                repo_path: plain.clone(),
                hide_from_git: true,
                has_project_main: false,
            }],
            &active,
        )
        .await
        .unwrap();
    assert!(!plain.join(".git").exists());
}

#[tokio::test]
async fn sync_excludes_propagates_real_io_errors() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    init_repo(&repo);
    let exclude = exclude_path(&repo);
    if exclude.exists() {
        fs::remove_file(&exclude).unwrap();
    }
    fs::create_dir_all(&exclude).unwrap();
    let active = vec![descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &temp.path().join("global"),
            "CLAUDE.md",
        )),
    )];
    let error = instructions()
        .sync_excludes(
            &[ProjectExcludeTarget {
                repo_path: repo,
                hide_from_git: true,
                has_project_main: false,
            }],
            &active,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, AgentInstructionsError::Io { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn remove_agent_files_removes_only_plangent_entries() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let global = temp.path().join("global");
    let agent = descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &global,
            "AGENTS.md",
        )),
    );
    let owned = [
        root.join(".agent/skills/plangent-a/SKILL.md"),
        root.join(".agent/commands/plangent-b.md"),
        global.join("skills/plangent-c/SKILL.md"),
        global.join("commands/plangent-d.md"),
    ];
    for path in &owned {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "owned").unwrap();
    }
    let user_files = [
        root.join(".agent/skills/user/SKILL.md"),
        root.join(".agent/commands/keep.md"),
        global.join("skills/user.md"),
    ];
    for path in &user_files {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "user").unwrap();
    }
    let instructions = instructions();
    instructions
        .remove_agent_files(&agent, std::slice::from_ref(&root))
        .unwrap();
    for path in &owned {
        assert!(!path.exists(), "owned file must be removed: {path:?}");
    }
    assert!(!root.join(".agent/skills/plangent-a").exists());
    assert!(!global.join("skills/plangent-c").exists());
    for path in &user_files {
        assert_eq!(fs::read_to_string(path).unwrap(), "user");
    }
}

#[test]
fn remove_agent_files_removes_old_main_sections_and_keeps_active_ones() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let global = temp.path().join("global");
    let agent = descriptor(
        "agent-1",
        "Agent One",
        true,
        Some(layout_profile(
            ".agent/skills",
            ".agent/commands",
            &global,
            "AGENTS.md",
        )),
    );
    let main_path = root.join("AGENTS.md");
    fs::write(
        &main_path,
        "Intro\n\n<!-- plangent:rules:start -->\nOld main\n<!-- plangent:rules:end -->\n\n\
         <!-- plangent:command-run:start -->\nOld command\n<!-- plangent:command-run:end -->\n\n\
         <!-- plangent:skill-keep:start -->\nKeep skill\n<!-- plangent:skill-keep:end -->\n\nOutro\n",
    )
    .unwrap();
    let global_main = global.join("AGENTS.md");
    fs::create_dir_all(&global).unwrap();
    fs::write(
        &global_main,
        "Global user\n<!-- plangent:rules:start -->\nGlobal old\n<!-- plangent:rules:end -->\n",
    )
    .unwrap();
    let mut keep = HashMap::new();
    keep.insert(main_path.clone(), HashSet::from(["skill-keep".to_string()]));
    let instructions = instructions();
    instructions
        .remove_agent_files_keeping(&agent, std::slice::from_ref(&root), &keep)
        .unwrap();
    let content = fs::read_to_string(&main_path).unwrap();
    assert!(content.contains("Intro"));
    assert!(content.contains("Outro"));
    assert!(content.contains(
        "<!-- plangent:skill-keep:start -->\nKeep skill\n<!-- plangent:skill-keep:end -->"
    ));
    assert!(!content.contains("plangent:rules"));
    assert!(!content.contains("plangent:command-run"));
    let global_content = fs::read_to_string(&global_main).unwrap();
    assert_eq!(global_content, "Global user\n");
}

#[test]
fn workspace_overlay_prepare_restore_and_changed_flag() {
    let temp = tempfile::tempdir().unwrap();
    let project_repo = temp.path().join("project");
    let worktree = temp.path().join("worktree");
    let global = temp.path().join("global");
    fs::create_dir_all(project_repo.join(".agent/skills/local")).unwrap();
    fs::create_dir_all(&worktree).unwrap();
    fs::write(project_repo.join("AGENTS.md"), "Local project rules\n").unwrap();
    fs::write(
        project_repo.join(".agent/skills/local/SKILL.md"),
        "Local skill",
    )
    .unwrap();
    fs::write(project_repo.join(".env"), "DO_NOT_COPY").unwrap();
    fs::write(worktree.join("AGENTS.md"), "Rules from MR commit\n").unwrap();
    fs::write(worktree.join("code.txt"), "MR code").unwrap();
    let profile = layout_profile(".agent/skills", ".agent/commands", &global, "AGENTS.md");
    let active = vec![descriptor("agent-1", "Agent One", true, Some(profile))];
    let instructions = instructions();
    let skill = item(
        InstructionKind::Skill,
        InstructionScope::Project,
        "lib-skill",
        "Lib skill",
        "Library skill",
        vec![project_repo.clone()],
    );
    let rules = item(
        InstructionKind::Main,
        InstructionScope::Project,
        "lib-rules",
        "",
        "Library rules",
        vec![project_repo.clone()],
    );
    let global_skill = item(
        InstructionKind::Skill,
        InstructionScope::Global,
        "global-skill",
        "Global",
        "Global body",
        Vec::new(),
    );
    let manifest = manifest_path(&worktree);

    let changed = instructions
        .prepare_workspace_overlay(
            &project_repo,
            &worktree,
            &[skill.clone(), rules.clone(), global_skill.clone()],
            &active,
        )
        .unwrap();
    assert!(changed);
    assert!(manifest.exists());
    let main = fs::read_to_string(worktree.join("AGENTS.md")).unwrap();
    assert!(main.contains("Local project rules"));
    assert!(main.contains(
        "<!-- plangent:lib-rules:start -->\nLibrary rules\n<!-- plangent:lib-rules:end -->"
    ));
    assert_eq!(
        fs::read_to_string(worktree.join(".agent/skills/plangent-lib-skill/SKILL.md")).unwrap(),
        "---\nname: lib-skill\ndescription: Lib skill\n---\n\nLibrary skill"
    );
    assert_eq!(
        fs::read_to_string(worktree.join(".agent/skills/local/SKILL.md")).unwrap(),
        "Local skill"
    );
    assert!(!worktree.join(".env").exists());
    assert_eq!(
        fs::read_to_string(worktree.join("code.txt")).unwrap(),
        "MR code"
    );
    assert!(!global.join("skills/plangent-global-skill").exists());

    let unchanged = instructions
        .prepare_workspace_overlay(
            &project_repo,
            &worktree,
            &[skill.clone(), rules.clone(), global_skill],
            &active,
        )
        .unwrap();
    assert!(!unchanged);

    let mut updated_skill = skill.clone();
    updated_skill.default_body = "Updated library skill".to_string();
    let updated = instructions
        .prepare_workspace_overlay(
            &project_repo,
            &worktree,
            &[updated_skill, rules.clone()],
            &active,
        )
        .unwrap();
    assert!(updated);
    assert_eq!(
        fs::read_to_string(worktree.join(".agent/skills/plangent-lib-skill/SKILL.md")).unwrap(),
        "---\nname: lib-skill\ndescription: Lib skill\n---\n\nUpdated library skill"
    );

    let removed_skill = instructions
        .prepare_workspace_overlay(&project_repo, &worktree, &[rules], &active)
        .unwrap();
    assert!(removed_skill);
    assert!(!worktree
        .join(".agent/skills/plangent-lib-skill/SKILL.md")
        .exists());
    assert!(!worktree.join(".agent/skills/plangent-lib-skill").exists());
    assert!(worktree.join(".agent/skills/local/SKILL.md").exists());

    instructions.restore_workspace_overlay(&worktree).unwrap();
    assert!(!manifest.exists());
    assert_eq!(
        fs::read_to_string(worktree.join("AGENTS.md")).unwrap(),
        "Rules from MR commit\n"
    );
    assert_eq!(
        fs::read_to_string(worktree.join("code.txt")).unwrap(),
        "MR code"
    );
    assert!(!worktree.join(".agent").exists());
    // A second restore without a manifest is a no-op.
    instructions.restore_workspace_overlay(&worktree).unwrap();
}

#[test]
fn workspace_overlay_conflicts_on_external_edit_and_rejects_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let project_repo = temp.path().join("project");
    let worktree = temp.path().join("worktree");
    let global = temp.path().join("global");
    fs::create_dir_all(&project_repo).unwrap();
    fs::create_dir_all(&worktree).unwrap();
    fs::write(project_repo.join("AGENTS.md"), "Local project rules\n").unwrap();
    fs::write(worktree.join("AGENTS.md"), "Rules from MR commit\n").unwrap();
    let profile = layout_profile(".agent/skills", ".agent/commands", &global, "AGENTS.md");
    let active = vec![descriptor("agent-1", "Agent One", true, Some(profile))];
    let instructions = instructions();
    let items = vec![
        item(
            InstructionKind::Skill,
            InstructionScope::Project,
            "lib-skill",
            "Lib skill",
            "Library skill",
            vec![project_repo.clone()],
        ),
        item(
            InstructionKind::Main,
            InstructionScope::Project,
            "lib-rules",
            "",
            "Library rules",
            vec![project_repo.clone()],
        ),
    ];
    instructions
        .prepare_workspace_overlay(&project_repo, &worktree, &items, &active)
        .unwrap();
    let installed_main = worktree.join("AGENTS.md");
    fs::write(&installed_main, "External edit\n").unwrap();
    let manifest = manifest_path(&worktree);
    let error = instructions
        .restore_workspace_overlay(&worktree)
        .unwrap_err();
    assert!(
        matches!(error, AgentInstructionsError::Conflict { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(
        fs::read_to_string(&installed_main).unwrap(),
        "External edit\n"
    );
    assert!(manifest.exists());
    let prepare_error = instructions
        .prepare_workspace_overlay(&project_repo, &worktree, &items, &active)
        .unwrap_err();
    assert!(matches!(
        prepare_error,
        AgentInstructionsError::Conflict { .. }
    ));

    let temp2 = tempfile::tempdir().unwrap();
    let project2 = temp2.path().join("project");
    let worktree2 = temp2.path().join("worktree");
    let outside = temp2.path().join("outside");
    fs::create_dir_all(&project2).unwrap();
    fs::create_dir_all(&worktree2).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let link = worktree2.join(".agent");
    if !create_dir_symlink(&outside, &link) {
        return;
    }
    let error = instructions
        .prepare_workspace_overlay(&project2, &worktree2, &items, &active)
        .unwrap_err();
    assert!(
        matches!(error, AgentInstructionsError::Validation { .. }),
        "unexpected error: {error}"
    );
    assert!(error.to_string().contains("cannot follow links"));
}
