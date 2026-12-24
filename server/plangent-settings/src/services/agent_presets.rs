//! Built-in agent presets and seeding of the default catalog entries.

use std::collections::BTreeMap;

use crate::models::{
    preset_id_for_seeded_agent, AgentPreset, LayoutProfile, LayoutSlot, MainLayout, SettingsResult,
};
use crate::repositories::AgentsRepository;

fn slot(dir: &str, global: &str, file: &str, as_skill: bool) -> LayoutSlot {
    LayoutSlot {
        dir: dir.to_string(),
        global: global.to_string(),
        file: file.to_string(),
        as_skill,
        as_merged: false,
    }
}

fn claude_preset() -> AgentPreset {
    AgentPreset {
        id: "claude".to_string(),
        name: "Claude Code".to_string(),
        acp_command: "npx".to_string(),
        acp_args: vec![
            "--yes".to_string(),
            "@agentclientprotocol/claude-agent-acp@0.108.0".to_string(),
        ],
        env: BTreeMap::new(),
        command: "claude".to_string(),
        update_command: "npm update -g @anthropic-ai/claude-code".to_string(),
        layout_profile: Some(LayoutProfile {
            skills: Some(slot(
                ".claude/skills",
                "~/.claude/skills",
                "plangent-<slug>/SKILL.md",
                false,
            )),
            commands: Some(slot(
                ".claude/commands",
                "~/.claude/commands",
                "plangent-<slug>.md",
                false,
            )),
            main: Some(MainLayout {
                file: "CLAUDE.md".to_string(),
                global: "~/.claude/CLAUDE.md".to_string(),
            }),
        }),
    }
}

fn claude_api_preset(
    id: &str,
    name: &str,
    base_url: &str,
    model: &str,
    overrides: &[(&str, &str)],
) -> AgentPreset {
    let mut preset = claude_preset();
    preset.id = id.to_string();
    preset.name = name.to_string();
    preset.command.clear();
    preset.update_command.clear();
    let mut env = BTreeMap::new();
    env.insert("ANTHROPIC_BASE_URL".to_string(), base_url.to_string());
    for key in [
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ] {
        env.insert(key.to_string(), String::new());
    }
    env.insert("ANTHROPIC_MODEL".to_string(), model.to_string());
    for key in [
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_DEFAULT_FABLE_MODEL",
        "CLAUDE_CODE_SUBAGENT_MODEL",
    ] {
        env.insert(key.to_string(), model.to_string());
    }
    for (key, value) in overrides {
        env.insert((*key).to_string(), (*value).to_string());
    }
    preset.env = env;
    preset
}

/// All known agent presets in their stable declaration order.
pub fn agent_presets() -> Vec<AgentPreset> {
    let claude = claude_preset();
    let codex = AgentPreset {
        id: "codex".to_string(),
        name: "Codex CLI".to_string(),
        acp_command: "npx".to_string(),
        acp_args: vec![
            "--yes".to_string(),
            "@agentclientprotocol/codex-acp@2.7.0".to_string(),
        ],
        env: BTreeMap::new(),
        command: "codex".to_string(),
        update_command: "npm install -g @openai/codex@latest".to_string(),
        layout_profile: Some(LayoutProfile {
            skills: Some(slot(
                ".agents/skills",
                "~/.agents/skills",
                "plangent-<slug>/SKILL.md",
                false,
            )),
            commands: Some(slot(
                ".agents/skills",
                "~/.agents/skills",
                "plangent-<slug>/SKILL.md",
                true,
            )),
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.codex/AGENTS.md".to_string(),
            }),
        }),
    };
    let antigravity = AgentPreset {
        id: "antigravity".to_string(),
        name: "Gemini (Antigravity)".to_string(),
        acp_command: "agy".to_string(),
        acp_args: vec!["acp".to_string(), "--process-per-session".to_string()],
        env: BTreeMap::from([(
            "AGY_CLI_DISABLE_AUTO_UPDATE".to_string(),
            "true".to_string(),
        )]),
        command: "agy".to_string(),
        update_command: "agy update".to_string(),
        layout_profile: Some(LayoutProfile {
            skills: Some(slot(
                ".agents/skills",
                "~/.gemini/config/skills",
                "plangent-<slug>/SKILL.md",
                false,
            )),
            commands: Some(slot(
                ".agents/skills",
                "~/.gemini/config/skills",
                "plangent-<slug>/SKILL.md",
                true,
            )),
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.gemini/AGENTS.md".to_string(),
            }),
        }),
    };
    let qwen = AgentPreset {
        id: "qwen".to_string(),
        name: "Qwen Code".to_string(),
        acp_command: "qwen".to_string(),
        acp_args: vec!["--acp".to_string()],
        env: BTreeMap::new(),
        command: "qwen".to_string(),
        update_command: "npm install -g @qwen-code/qwen-code@latest".to_string(),
        layout_profile: Some(LayoutProfile {
            skills: Some(slot(
                ".qwen/skills",
                "~/.qwen/skills",
                "plangent-<slug>/SKILL.md",
                false,
            )),
            commands: Some(slot(
                ".qwen/skills",
                "~/.qwen/skills",
                "plangent-<slug>/SKILL.md",
                true,
            )),
            main: Some(MainLayout {
                file: "QWEN.md".to_string(),
                global: "~/.qwen/QWEN.md".to_string(),
            }),
        }),
    };
    let opencode = AgentPreset {
        id: "opencode".to_string(),
        name: "OpenCode".to_string(),
        acp_command: "opencode".to_string(),
        acp_args: vec!["acp".to_string()],
        env: BTreeMap::new(),
        command: "opencode".to_string(),
        update_command: "npm install -g @opencode/cli@latest".to_string(),
        layout_profile: Some(LayoutProfile {
            skills: Some(slot(
                ".opencode/skills",
                "~/.config/opencode/skills",
                "plangent-<slug>/SKILL.md",
                false,
            )),
            commands: Some(slot(
                ".opencode/commands",
                "~/.config/opencode/commands",
                "plangent-<slug>.md",
                false,
            )),
            main: Some(MainLayout {
                file: "AGENTS.md".to_string(),
                global: "~/.config/opencode/AGENTS.md".to_string(),
            }),
        }),
    };
    let gigacode = AgentPreset {
        id: "gigacode".to_string(),
        name: "GigaCode".to_string(),
        acp_command: "gigacode".to_string(),
        acp_args: vec!["--acp".to_string()],
        env: BTreeMap::new(),
        command: "gigacode".to_string(),
        update_command: String::new(),
        layout_profile: Some(LayoutProfile {
            skills: Some(slot(
                ".gigacode/skills",
                "~/.gigacode/skills",
                "plangent-<slug>/SKILL.md",
                false,
            )),
            commands: Some(slot(
                ".gigacode/skills",
                "~/.gigacode/skills",
                "plangent-<slug>/SKILL.md",
                true,
            )),
            main: Some(MainLayout {
                file: "GIGACODE.md".to_string(),
                global: "~/.gigacode/GIGACODE.md".to_string(),
            }),
        }),
    };
    let deepseek = claude_api_preset(
        "deepseek",
        "DeepSeek",
        "https://api.deepseek.com/anthropic",
        "deepseek-flash[1m]",
        &[
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", "deepseek-flash"),
            ("CLAUDE_CODE_SUBAGENT_MODEL", "deepseek-flash"),
            ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "786432"),
        ],
    );
    let glm = claude_api_preset(
        "glm",
        "GLM (Z.ai)",
        "https://api.z.ai/api/anthropic",
        "glm-5.4[1m]",
        &[
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", "glm-5.3[1m]"),
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", "glm-5.3[1m]"),
            ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "1000000"),
            ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", "1000000"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("DISABLE_TELEMETRY", "1"),
            ("API_TIMEOUT_MS", "3000000"),
        ],
    );
    let kimi = claude_api_preset(
        "kimi",
        "Kimi (Moonshot API)",
        "https://api.moonshot.ai/anthropic",
        "kimi-k3[1m]",
        &[
            ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "1000000"),
            ("CLAUDE_CODE_EFFORT_LEVEL", "max"),
        ],
    );
    let kimi_code = claude_api_preset(
        "kimi-code",
        "Kimi Code (подписка)",
        "https://api.kimi.ai/coding/",
        "k3.1-pro",
        &[
            ("CLAUDE_CODE_EFFORT_LEVEL", "high"),
            ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "262144"),
            ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", "262144"),
        ],
    );
    vec![
        claude,
        codex,
        antigravity,
        qwen,
        opencode,
        gigacode,
        deepseek,
        glm,
        kimi,
        kimi_code,
    ]
}

/// Preset that backs a seeded built-in agent id.
pub fn preset_for_agent_id(agent_id: &str) -> Option<AgentPreset> {
    let preset_id = preset_id_for_seeded_agent(agent_id)?;
    agent_presets()
        .into_iter()
        .find(|preset| preset.id == preset_id)
}

/// Seeds the built-in agents from the presets without overwriting existing
/// or soft-deleted records.
pub fn initialize_agent_presets(repo: &dyn AgentsRepository) -> SettingsResult<()> {
    repo.seed_presets(&agent_presets())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::memory_agents_repository;

    #[test]
    fn declares_all_ten_presets_in_order() {
        let presets = agent_presets();
        let ids: Vec<&str> = presets.iter().map(|preset| preset.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "claude",
                "codex",
                "antigravity",
                "qwen",
                "opencode",
                "gigacode",
                "deepseek",
                "glm",
                "kimi",
                "kimi-code",
            ]
        );
        for preset in &presets {
            assert!(!preset.name.is_empty(), "{}", preset.id);
            assert!(!preset.acp_command.is_empty(), "{}", preset.id);
            assert!(preset.layout_profile.is_some(), "{}", preset.id);
            preset
                .layout_profile
                .as_ref()
                .unwrap()
                .validate()
                .expect("preset layout is valid");
        }
    }

    #[test]
    fn built_in_layouts_match_the_agent_contracts() {
        let presets = agent_presets();
        let claude = presets.iter().find(|p| p.id == "claude").unwrap();
        assert_eq!(claude.name, "Claude Code");
        assert_eq!(claude.acp_command, "npx");
        assert_eq!(
            claude.acp_args,
            vec!["--yes", "@agentclientprotocol/claude-agent-acp@0.108.0"]
        );
        assert_eq!(claude.command, "claude");
        assert_eq!(
            claude.update_command,
            "npm update -g @anthropic-ai/claude-code"
        );
        let claude_layout = claude.layout_profile.as_ref().unwrap();
        assert_eq!(claude_layout.main.as_ref().unwrap().file, "CLAUDE.md");
        assert_eq!(
            claude_layout.skills.as_ref().unwrap().global,
            "~/.claude/skills"
        );

        let codex = presets.iter().find(|p| p.id == "codex").unwrap();
        assert_eq!(codex.acp_command, "npx");
        assert_eq!(
            codex.acp_args,
            vec!["--yes", "@agentclientprotocol/codex-acp@2.7.0"]
        );
        assert_eq!(codex.update_command, "npm install -g @openai/codex@latest");
        let codex_layout = codex.layout_profile.as_ref().unwrap();
        assert_eq!(codex_layout.main.as_ref().unwrap().file, "AGENTS.md");
        assert!(codex_layout.commands.as_ref().unwrap().as_skill);
        assert_eq!(
            codex_layout.commands.as_ref().unwrap().dir,
            ".agents/skills"
        );
        assert!(!codex_layout.skills.as_ref().unwrap().as_skill);

        let antigravity = presets.iter().find(|p| p.id == "antigravity").unwrap();
        assert_eq!(antigravity.acp_args, vec!["acp", "--process-per-session"]);
        assert_eq!(antigravity.update_command, "agy update");
        assert_eq!(
            antigravity
                .env
                .get("AGY_CLI_DISABLE_AUTO_UPDATE")
                .map(String::as_str),
            Some("true")
        );
        assert_eq!(
            antigravity
                .layout_profile
                .as_ref()
                .unwrap()
                .skills
                .as_ref()
                .unwrap()
                .global,
            "~/.gemini/config/skills"
        );
        assert_eq!(
            antigravity
                .layout_profile
                .as_ref()
                .unwrap()
                .main
                .as_ref()
                .unwrap()
                .file,
            "AGENTS.md"
        );

        let opencode = presets.iter().find(|p| p.id == "opencode").unwrap();
        assert_eq!(opencode.acp_command, "opencode");
        assert_eq!(opencode.acp_args, vec!["acp"]);
        assert_eq!(opencode.name, "OpenCode");
        assert_eq!(
            opencode.update_command,
            "npm install -g @opencode/cli@latest"
        );
        let opencode_layout = opencode.layout_profile.as_ref().unwrap();
        assert_eq!(opencode_layout.main.as_ref().unwrap().file, "AGENTS.md");
        assert_eq!(
            opencode_layout.skills.as_ref().unwrap().dir,
            ".opencode/skills"
        );
        assert_eq!(
            opencode_layout.commands.as_ref().unwrap().dir,
            ".opencode/commands"
        );
        assert_eq!(
            opencode_layout.commands.as_ref().unwrap().file,
            "plangent-<slug>.md"
        );

        let qwen = presets.iter().find(|p| p.id == "qwen").unwrap();
        assert_eq!(qwen.acp_args, vec!["--acp"]);
        assert_eq!(
            qwen.layout_profile
                .as_ref()
                .unwrap()
                .main
                .as_ref()
                .unwrap()
                .file,
            "QWEN.md"
        );
        let gigacode = presets.iter().find(|p| p.id == "gigacode").unwrap();
        assert_eq!(gigacode.update_command, "");
        assert_eq!(
            gigacode
                .layout_profile
                .as_ref()
                .unwrap()
                .main
                .as_ref()
                .unwrap()
                .file,
            "GIGACODE.md"
        );
    }

    #[test]
    fn provider_presets_inherit_claude_adapter_and_environment() {
        let presets = agent_presets();
        let claude = presets.iter().find(|p| p.id == "claude").unwrap();
        for id in ["deepseek", "glm", "kimi", "kimi-code"] {
            let preset = presets.iter().find(|p| p.id == id).unwrap();
            assert_eq!(preset.acp_command, claude.acp_command, "{id}");
            assert_eq!(preset.acp_args, claude.acp_args, "{id}");
            assert_eq!(preset.layout_profile, claude.layout_profile, "{id}");
            assert_eq!(preset.command, "", "{id}");
            assert_eq!(preset.update_command, "", "{id}");
            assert_eq!(
                preset.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
                Some(""),
                "{id}"
            );
            assert_eq!(
                preset.env.get("ANTHROPIC_API_KEY").map(String::as_str),
                Some(""),
                "{id}"
            );
            assert_eq!(
                preset
                    .env
                    .get("CLAUDE_CODE_OAUTH_TOKEN")
                    .map(String::as_str),
                Some(""),
                "{id}"
            );
        }

        let glm = presets.iter().find(|p| p.id == "glm").unwrap();
        assert_eq!(glm.name, "GLM (Z.ai)");
        assert_eq!(
            glm.env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("https://api.z.ai/api/anthropic")
        );
        assert_eq!(glm.env["ANTHROPIC_MODEL"], "glm-5.4[1m]");
        assert_eq!(glm.env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "glm-5.4[1m]");
        assert_eq!(glm.env["ANTHROPIC_DEFAULT_FABLE_MODEL"], "glm-5.4[1m]");
        assert_eq!(glm.env["CLAUDE_CODE_SUBAGENT_MODEL"], "glm-5.4[1m]");
        assert_eq!(glm.env["ANTHROPIC_DEFAULT_SONNET_MODEL"], "glm-5.3[1m]");
        assert_eq!(glm.env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "glm-5.3[1m]");
        assert_eq!(glm.env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "1000000");
        assert_eq!(glm.env["CLAUDE_CODE_MAX_CONTEXT_TOKENS"], "1000000");
        assert_eq!(glm.env["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"], "1");
        assert_eq!(glm.env["DISABLE_TELEMETRY"], "1");
        assert_eq!(glm.env["API_TIMEOUT_MS"], "3000000");

        let deepseek = presets.iter().find(|p| p.id == "deepseek").unwrap();
        assert_eq!(deepseek.name, "DeepSeek");
        assert_eq!(
            deepseek.env["ANTHROPIC_BASE_URL"],
            "https://api.deepseek.com/anthropic"
        );
        assert_eq!(deepseek.env["ANTHROPIC_MODEL"], "deepseek-flash[1m]");
        assert_eq!(
            deepseek.env["ANTHROPIC_DEFAULT_HAIKU_MODEL"],
            "deepseek-flash"
        );
        assert_eq!(deepseek.env["CLAUDE_CODE_SUBAGENT_MODEL"], "deepseek-flash");
        assert_eq!(deepseek.env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "786432");

        let kimi = presets.iter().find(|p| p.id == "kimi").unwrap();
        assert_eq!(kimi.name, "Kimi (Moonshot API)");
        assert_eq!(
            kimi.env["ANTHROPIC_BASE_URL"],
            "https://api.moonshot.ai/anthropic"
        );
        assert_eq!(kimi.env["ANTHROPIC_MODEL"], "kimi-k3[1m]");
        assert_eq!(kimi.env["ANTHROPIC_DEFAULT_FABLE_MODEL"], "kimi-k3[1m]");
        assert_eq!(kimi.env["CLAUDE_CODE_EFFORT_LEVEL"], "max");
        assert_eq!(kimi.env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "1000000");

        let kimi_code = presets.iter().find(|p| p.id == "kimi-code").unwrap();
        assert_eq!(kimi_code.name, "Kimi Code (подписка)");
        assert_eq!(
            kimi_code.env["ANTHROPIC_BASE_URL"],
            "https://api.kimi.ai/coding/"
        );
        assert_eq!(kimi_code.env["ANTHROPIC_MODEL"], "k3.1-pro");
        assert_eq!(kimi_code.env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "k3.1-pro");
        assert_eq!(kimi_code.env["CLAUDE_CODE_SUBAGENT_MODEL"], "k3.1-pro");
        assert_eq!(kimi_code.env["CLAUDE_CODE_EFFORT_LEVEL"], "high");
        assert_eq!(kimi_code.env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "262144");
        assert_eq!(kimi_code.env["CLAUDE_CODE_MAX_CONTEXT_TOKENS"], "262144");
    }

    #[test]
    fn preset_for_agent_id_maps_seeded_agents_only() {
        let presets = agent_presets();
        assert_eq!(
            preset_for_agent_id("agent-claude"),
            Some(presets.iter().find(|p| p.id == "claude").unwrap().clone())
        );
        assert_eq!(
            preset_for_agent_id("agent-codex"),
            Some(presets.iter().find(|p| p.id == "codex").unwrap().clone())
        );
        assert_eq!(preset_for_agent_id("claude"), None);
        assert_eq!(preset_for_agent_id("agent-custom"), None);
        assert_eq!(preset_for_agent_id(""), None);
    }

    #[test]
    fn initialize_agent_presets_seeds_builtins_without_overwriting() {
        let repo = memory_agents_repository();
        initialize_agent_presets(repo.as_ref()).expect("seed");
        let agents = repo.list(false).expect("list");
        assert_eq!(
            agents
                .iter()
                .map(|agent| agent.id.as_str())
                .collect::<Vec<_>>(),
            vec!["agent-claude", "agent-codex"]
        );
        let claude = &agents[0];
        assert_eq!(claude.name, "Claude Code");
        assert_eq!(claude.acp_command, "");
        assert!(claude.acp_args.is_empty());
        assert_eq!(claude.command, "claude");
        assert_eq!(
            claude.update_command,
            "npm update -g @anthropic-ai/claude-code"
        );
        assert_eq!(
            claude.layout_profile,
            preset_for_agent_id("agent-claude").unwrap().layout_profile
        );
        assert!(claude.active);
        assert!(!claude.use_proxy);

        let patch = crate::models::AgentPatch {
            name: Some("My Claude".to_string()),
            command: Some("custom-claude".to_string()),
            ..crate::models::AgentPatch::default()
        };
        repo.update("agent-claude", &patch).expect("update");
        repo.soft_delete("agent-codex").expect("soft delete");

        initialize_agent_presets(repo.as_ref()).expect("seed again");
        let active = repo.list(false).expect("list");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, "agent-claude");
        assert_eq!(active[0].name, "My Claude");
        assert_eq!(active[0].command, "custom-claude");
        let all = repo.list_all_including_deleted().expect("all");
        assert_eq!(all.len(), 2);
        let deleted = all.iter().find(|agent| agent.id == "agent-codex").unwrap();
        assert_eq!(deleted.name, "Codex CLI [deleted:agent-codex]");
        assert!(!deleted.active);
    }
}
