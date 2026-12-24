//! Agent CLI lifecycle: install plans, command availability, managed npm CLI
//! installation/update, pinned adapter resolution and update command parsing.
//!
//! Automatic installation runs only plain `npm install/update -g <package>`
//! commands without a shell; arbitrary update commands stay behind the explicit
//! «Обновить» action. Managed CLI packages are installed into
//! `data/agent-cli/`.

pub mod install;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::watch;

pub use crate::acp::launch::{launch_command_for, launch_signature_for};
pub use crate::acp::process::{
    executable_name, is_command_available, run_captured, tail_chars, CapturedOutput,
};
pub use crate::proxy::env::{agent_cli_path, cli_bin_dirs};
pub use crate::proxy::ProxyGateway;
pub use crate::repositories::{AgentConfigLookup, AgentSessionsRepository};
pub use install::{pinned_adapter, resolve_adapter, PinnedAdapter};

use crate::acp::launch::LaunchEnv;
use crate::cli::install::{valid_install_version, valid_package_name};
use crate::models::{
    AgentCliStatus, AgentInstallSpec, AgentRuntimeConfig, AgentUpdateResult, AgentsError,
    AgentsResult,
};

/// Parsed managed npm install specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedNpmSpec {
    /// npm package name.
    pub package: String,
    /// Version or dist-tag (`latest` by default).
    pub version: String,
}

impl ManagedNpmSpec {
    /// `package@version` spec passed to npm.
    pub fn spec(&self) -> String {
        format!("{}@{}", self.package, self.version)
    }
}

/// Parameters of an automatic CLI installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInstallPlan {
    /// npm package name.
    pub package: String,
    /// Package version or dist-tag.
    pub version: String,
    /// Executable name provided by the package.
    pub bin: String,
    /// Command Plangent launches.
    pub command: String,
}

fn parse_package_spec(token: &str) -> Option<(String, String)> {
    let split = if let Some(rest) = token.strip_prefix('@') {
        rest.find('@').map(|index| index + 1)
    } else {
        token.find('@')
    };
    let (package, version) = match split {
        Some(index) => (&token[..index], &token[index + 1..]),
        None => (token, "latest"),
    };
    if !valid_package_name(package) || !valid_install_version(version) {
        return None;
    }
    Some((package.to_string(), version.to_string()))
}

fn npm_install(command: &str) -> Option<ManagedNpmSpec> {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    if tokens.len() != 4 {
        return None;
    }
    if !tokens[0].eq_ignore_ascii_case("npm") {
        return None;
    }
    if !tokens[1].eq_ignore_ascii_case("install") && !tokens[1].eq_ignore_ascii_case("update") {
        return None;
    }
    if tokens[2] != "-g" && tokens[2] != "--global" {
        return None;
    }
    let (package, version) = parse_package_spec(tokens[3])?;
    Some(ManagedNpmSpec { package, version })
}

/// The managed npm install spec of an update command; `None` when the command
/// is not a plain global npm install.
pub fn managed_npm_spec(command: &str) -> Option<String> {
    npm_install(command).map(|spec| spec.spec())
}

/// Automatic install plan of an agent; `None` for npx adapters, custom update
/// commands and unsafe/malformed commands.
pub fn agent_install_plan(config: &AgentRuntimeConfig) -> Option<AgentInstallPlan> {
    let launch = launch_command_for(config);
    if launch.0.trim().is_empty() || executable_name(&launch.0) == "npx" {
        return None;
    }
    let spec = npm_install(&config.update_command)?;
    let bin = if config.command.trim().is_empty() {
        executable_name(&launch.0)
    } else {
        config.command.trim().to_string()
    };
    Some(AgentInstallPlan {
        package: spec.package,
        version: spec.version,
        bin,
        command: launch.0,
    })
}

/// Builds the `agent_cli_missing` error with the install plan of an agent.
pub fn missing_cli_error(config: &AgentRuntimeConfig, command: &str) -> AgentsError {
    let install = agent_install_plan(config).map(|plan| AgentInstallSpec {
        package: format!("{}@{}", plan.package, plan.version),
        command: command.to_string(),
        bin: plan.bin,
    });
    AgentsError::cli_missing(command.to_string(), install)
}

/// Parses an exact npm package reference (`[@scope/]name@1.2.3[-pre]`) used
/// for pinned ACP adapters and update checks.
pub fn pinned_package_arg(argument: &str) -> Option<(String, String)> {
    let split = argument.rfind('@')?;
    if split == 0 {
        return None;
    }
    let package = &argument[..split];
    let version = &argument[split + 1..];
    if !valid_package_name(package) || !valid_exact_semver(version) {
        return None;
    }
    Some((package.to_string(), version.to_string()))
}

fn valid_exact_semver(version: &str) -> bool {
    let (core, prerelease) = match version.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (version, None),
    };
    let numbers: Vec<&str> = core.split('.').collect();
    if numbers.len() != 3
        || numbers
            .iter()
            .any(|part| part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    match prerelease {
        Some(prerelease) => {
            !prerelease.is_empty()
                && prerelease.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
                })
        }
        None => true,
    }
}

fn numeric_version(version: &str) -> [u64; 3] {
    let core = version.split('-').next().unwrap_or(version);
    let mut parts = [0_u64; 3];
    for (index, part) in core.split('.').take(3).enumerate() {
        parts[index] = part.parse::<u64>().unwrap_or(0);
    }
    parts
}

/// Whether `candidate` is a newer semver than `current`. A release is newer
/// than its prerelease.
pub fn newer_version(candidate: &str, current: &str) -> bool {
    let left = numeric_version(candidate);
    let right = numeric_version(current);
    for index in 0..3 {
        if left[index] != right[index] {
            return left[index] > right[index];
        }
    }
    !candidate.contains('-') && current.contains('-')
}

#[derive(Debug, Clone)]
struct CliState {
    state: String,
    error: Option<String>,
}

type InstallJob = watch::Receiver<Option<Result<(), String>>>;

struct CliInner {
    configs: Arc<dyn AgentConfigLookup>,
    repository: Arc<dyn AgentSessionsRepository>,
    env: LaunchEnv,
    data_dir: PathBuf,
    states: Mutex<HashMap<String, CliState>>,
    jobs: Mutex<HashMap<String, InstallJob>>,
}

/// Service implementing CLI status, installation and update workflows.
#[derive(Clone)]
pub struct CliService {
    inner: Arc<CliInner>,
}

async fn install_cli_package(
    data_dir: &Path,
    spec: &str,
    env: &BTreeMap<String, String>,
) -> Result<String, String> {
    let prefix = data_dir.join("agent-cli");
    let args = vec![
        "install".to_string(),
        "--global".to_string(),
        "--prefix".to_string(),
        prefix.display().to_string(),
        "--no-audit".to_string(),
        "--no-fund".to_string(),
        spec.to_string(),
    ];
    let output = run_captured(
        "npm",
        &args,
        env,
        Some(&std::env::temp_dir()),
        Duration::from_secs(600),
        "npm install не уложился в 10 минут",
    )
    .await?;
    let combined = [output.stdout.trim(), output.stderr.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if output.code == Some(0) {
        Ok(combined)
    } else {
        let code = output
            .code
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string());
        Err(if combined.is_empty() {
            format!("npm install завершился ({code})")
        } else {
            combined
        })
    }
}

async fn run_custom_update_command(
    command: &str,
    env: &BTreeMap<String, String>,
) -> Result<String, String> {
    let (program, args): (String, Vec<String>) = if cfg!(windows) {
        (
            "cmd.exe".to_string(),
            vec![
                "/D".to_string(),
                "/S".to_string(),
                "/C".to_string(),
                command.to_string(),
            ],
        )
    } else {
        (
            "sh".to_string(),
            vec!["-c".to_string(), command.to_string()],
        )
    };
    let output = run_captured(
        &program,
        &args,
        env,
        None,
        Duration::from_secs(300),
        "Команда обновления не уложилась в 5 минут",
    )
    .await?;
    let combined = [output.stdout.trim(), output.stderr.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if output.code == Some(0) {
        Ok(combined)
    } else {
        let code = output
            .code
            .map(|value| value.to_string())
            .unwrap_or_else(|| "?".to_string());
        Err(if combined.is_empty() {
            format!("Команда обновления завершилась ({code})")
        } else {
            combined
        })
    }
}

impl CliService {
    /// Creates a CLI service over configuration lookup, session repository and
    /// the shared launch environment.
    pub fn new(
        configs: Arc<dyn AgentConfigLookup>,
        repository: Arc<dyn AgentSessionsRepository>,
        env: LaunchEnv,
    ) -> Self {
        let data_dir = env.data_dir().to_path_buf();
        Self {
            inner: Arc::new(CliInner {
                configs,
                repository,
                env,
                data_dir,
                states: Mutex::new(HashMap::new()),
                jobs: Mutex::new(HashMap::new()),
            }),
        }
    }

    fn config(&self, agent_id: &str) -> AgentsResult<AgentRuntimeConfig> {
        self.inner
            .configs
            .get_agent_config(agent_id)?
            .ok_or_else(|| AgentsError::not_found("Агент не найден"))
    }

    /// Forgets the last install failure/state of an agent (when its install
    /// source changes or the agent is deleted).
    pub fn forget_agent_cli_state(&self, agent_id: &str) {
        self.inner
            .states
            .lock()
            .expect("cli states mutex")
            .remove(agent_id);
    }

    /// Current availability and install state of an agent CLI.
    pub async fn cli_status(&self, agent_id: &str) -> AgentsResult<AgentCliStatus> {
        let config = self.config(agent_id)?;
        let env = self.inner.env.resolve(&config, &BTreeMap::new()).await?;
        let launch = launch_command_for(&config);
        let plan = agent_install_plan(&config);
        let current = self
            .inner
            .states
            .lock()
            .expect("cli states mutex")
            .get(agent_id)
            .cloned();
        let installed = is_command_available(&launch.0, &env);
        let state = if installed {
            "done".to_string()
        } else {
            current
                .as_ref()
                .map(|entry| entry.state.clone())
                .unwrap_or_else(|| "idle".to_string())
        };
        let error = if installed {
            None
        } else {
            current.and_then(|entry| entry.error)
        };
        let bin = plan
            .as_ref()
            .map(|plan| plan.bin.clone())
            .unwrap_or_else(|| executable_name(&launch.0));
        Ok(AgentCliStatus {
            command: launch.0,
            bin,
            installed,
            installable: plan.is_some(),
            package: plan.map(|plan| format!("{}@{}", plan.package, plan.version)),
            state,
            error,
        })
    }

    /// Installs the agent's npm CLI into `data/agent-cli/`; parallel calls for
    /// the same agent wait for the single in-flight job.
    pub async fn install_agent_cli(&self, agent_id: &str) -> AgentsResult<()> {
        let config = self.config(agent_id)?;
        let plan = agent_install_plan(&config).ok_or_else(|| {
            AgentsError::validation(
                "Для этого агента нет команды автоматической установки. Установите CLI вручную.",
            )
        })?;
        let (receiver, job_sender) = {
            let mut jobs = self.inner.jobs.lock().expect("cli jobs mutex");
            if let Some(existing) = jobs.get(agent_id) {
                (existing.clone(), None)
            } else {
                let (sender, receiver) = watch::channel(None);
                jobs.insert(agent_id.to_string(), receiver.clone());
                (receiver, Some(sender))
            }
        };
        if let Some(sender) = job_sender {
            self.inner.states.lock().expect("cli states mutex").insert(
                agent_id.to_string(),
                CliState {
                    state: "installing".to_string(),
                    error: None,
                },
            );
            let service = self.clone();
            let id = agent_id.to_string();
            let config = config.clone();
            tokio::spawn(async move {
                let result: Result<(), String> = async {
                    let env = service
                        .inner
                        .env
                        .resolve(&config, &BTreeMap::new())
                        .await
                        .map_err(|error| error.to_string())?;
                    let spec = format!("{}@{}", plan.package, plan.version);
                    install_cli_package(&service.inner.data_dir, &spec, &env).await?;
                    service
                        .inner
                        .repository
                        .clear_agent_options(&id)
                        .map_err(|error| error.to_string())?;
                    service
                        .inner
                        .states
                        .lock()
                        .expect("cli states mutex")
                        .insert(
                            id.clone(),
                            CliState {
                                state: "done".to_string(),
                                error: None,
                            },
                        );
                    Ok(())
                }
                .await;
                if let Err(message) = &result {
                    service
                        .inner
                        .states
                        .lock()
                        .expect("cli states mutex")
                        .insert(
                            id.clone(),
                            CliState {
                                state: "error".to_string(),
                                error: Some(tail_chars(message, 2000)),
                            },
                        );
                }
                service
                    .inner
                    .jobs
                    .lock()
                    .expect("cli jobs mutex")
                    .remove(&id);
                let _ = sender.send(Some(result));
            });
        }
        let mut receiver = receiver;
        loop {
            let current = receiver.borrow_and_update().clone();
            if let Some(result) = current {
                return result.map_err(AgentsError::internal);
            }
            if receiver.changed().await.is_err() {
                return Err(AgentsError::internal(
                    "Установка CLI завершилась неожиданно",
                ));
            }
        }
    }

    async fn update_adapter(&self, config: &AgentRuntimeConfig) -> Option<Value> {
        let (index, package, from) =
            config
                .acp_args
                .iter()
                .enumerate()
                .find_map(|(index, argument)| {
                    pinned_package_arg(argument).map(|(package, version)| (index, package, version))
                })?;
        let base_env = self.inner.env.base_env();
        let outcome: Result<Value, String> = async {
            let args = vec!["view".to_string(), package.clone(), "version".to_string()];
            let output = run_captured(
                "npm",
                &args,
                base_env,
                None,
                Duration::from_secs(60),
                "npm view не уложился вовремя",
            )
            .await?;
            if output.code != Some(0) {
                let combined = [output.stdout.trim(), output.stderr.trim()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(if combined.is_empty() {
                    format!(
                        "npm view завершился ({})",
                        output
                            .code
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "?".to_string())
                    )
                } else {
                    combined
                });
            }
            let latest = output.stdout.trim().to_string();
            let Some((parsed_package, parsed_version)) =
                pinned_package_arg(&format!("{package}@{latest}"))
            else {
                return Err(format!("npm вернул неожиданную версию: {latest}"));
            };
            if parsed_package != package || parsed_version != latest {
                return Err(format!("npm вернул неожиданную версию: {latest}"));
            }
            if !newer_version(&latest, &from) {
                return Ok(json!({
                    "ok": true,
                    "package": package,
                    "from": from,
                    "to": from,
                }));
            }
            let acp_args: Vec<String> = config
                .acp_args
                .iter()
                .enumerate()
                .map(|(argument_index, argument)| {
                    if argument_index == index {
                        format!("{package}@{latest}")
                    } else {
                        argument.clone()
                    }
                })
                .collect();
            self.inner
                .configs
                .update_agent_acp_args(&config.id, acp_args)
                .map_err(|error| error.to_string())?;
            self.inner
                .repository
                .clear_agent_options(&config.id)
                .map_err(|error| error.to_string())?;
            Ok(json!({
                "ok": true,
                "package": package,
                "from": from,
                "to": latest,
            }))
        }
        .await;
        Some(match outcome {
            Ok(value) => value,
            Err(error) => json!({
                "ok": false,
                "package": package,
                "error": error,
            }),
        })
    }

    /// Updates the agent CLI and moves its pinned ACP adapter to the latest
    /// npm version. Clears cached ACP options after a successful CLI update or
    /// adapter argument change.
    pub async fn update_agent_cli(&self, agent_id: &str) -> AgentsResult<AgentUpdateResult> {
        let config = self.config(agent_id)?;
        let adapter = self.update_adapter(&config).await;
        let mut cli = None;
        if !config.update_command.trim().is_empty() {
            let spec = managed_npm_spec(&config.update_command);
            let outcome: Result<String, String> = async {
                let env = self
                    .inner
                    .env
                    .resolve(&config, &BTreeMap::new())
                    .await
                    .map_err(|error| error.to_string())?;
                if let Some(spec) = spec {
                    install_cli_package(&self.inner.data_dir, &spec, &env).await
                } else {
                    run_custom_update_command(&config.update_command, &env).await
                }
            }
            .await;
            match outcome {
                Ok(output) => {
                    self.inner.repository.clear_agent_options(agent_id)?;
                    cli = Some(json!({"ok": true, "output": output}));
                }
                Err(error) => cli = Some(json!({"ok": false, "error": error})),
            }
        }
        if cli.is_none() && adapter.is_none() {
            return Err(AgentsError::validation(
                "Нечего обновлять: не задана команда обновления и адаптер не закреплён на версии из npm",
            ));
        }
        Ok(AgentUpdateResult { cli, adapter })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::ProxyGateway;
    use crate::test_support::{
        MemoryAgentSessionsRepository, MockAgentConfigLookup, MockProxyConfigLookup,
    };

    fn config(update_command: &str, acp_command: &str, command: &str) -> AgentRuntimeConfig {
        AgentRuntimeConfig {
            id: "agent-test".to_string(),
            name: "Test".to_string(),
            acp_command: acp_command.to_string(),
            acp_args: Vec::new(),
            env: BTreeMap::new(),
            use_proxy: false,
            command: command.to_string(),
            update_command: update_command.to_string(),
            model: String::new(),
            reasoning_effort: String::new(),
            preset_acp_command: None,
            preset_acp_args: Vec::new(),
        }
    }

    #[test]
    fn managed_npm_specs_accept_only_plain_global_installs() {
        assert_eq!(
            managed_npm_spec("npm install -g @opencode/cli@latest").as_deref(),
            Some("@opencode/cli@latest")
        );
        assert_eq!(
            managed_npm_spec("npm update -g @anthropic-ai/claude-code").as_deref(),
            Some("@anthropic-ai/claude-code@latest")
        );
        assert_eq!(
            managed_npm_spec("npm install -g opencode-ai").as_deref(),
            Some("opencode-ai@latest")
        );
        assert_eq!(
            managed_npm_spec("npm install -g pkg@1.2.3").as_deref(),
            Some("pkg@1.2.3")
        );
        assert_eq!(managed_npm_spec("opencode upgrade"), None);
        for unsafe_command in [
            "npm install -g pkg && echo hi",
            "npm install -g pkg; rm -rf /",
            "npm install -g pkg | cat",
            "npm install -g $(evil)",
            "npm install -g `evil`",
            "npm install -g ../evil@1.0.0",
            "npm install -g pkg@1.2.3;rm",
            "npm install -g pkg@latest extra",
            "npm install -g pkg\nrm -rf /",
            "npm install --prefix /tmp -g pkg",
        ] {
            assert_eq!(managed_npm_spec(unsafe_command), None, "{unsafe_command}");
        }
    }

    #[test]
    fn install_plans_skip_npx_adapters_and_custom_commands() {
        let native = config(
            "npm install -g @opencode/cli@latest",
            "opencode",
            "opencode",
        );
        assert_eq!(
            agent_install_plan(&native),
            Some(AgentInstallPlan {
                package: "@opencode/cli".to_string(),
                version: "latest".to_string(),
                bin: "opencode".to_string(),
                command: "opencode".to_string(),
            })
        );
        let adapter = config("npm install -g @openai/codex@latest", "npx", "codex");
        assert_eq!(agent_install_plan(&adapter), None);
        let custom = config("opencode upgrade", "opencode", "opencode");
        assert_eq!(agent_install_plan(&custom), None);
        let mut fallback_bin = config("npm install -g @opencode/cli@latest", "opencode", "");
        fallback_bin.update_command = "npm install -g @opencode/cli@latest".to_string();
        assert_eq!(
            agent_install_plan(&fallback_bin).expect("plan").bin,
            "opencode"
        );
    }

    #[test]
    fn pinned_package_versions_and_newer_version_compare_semver() {
        assert_eq!(
            pinned_package_arg("@agentclientprotocol/codex-acp@2.7.0"),
            Some((
                "@agentclientprotocol/codex-acp".to_string(),
                "2.7.0".to_string()
            ))
        );
        assert_eq!(
            pinned_package_arg("pkg@1.2.3-beta.1"),
            Some(("pkg".to_string(), "1.2.3-beta.1".to_string()))
        );
        for invalid in [
            "pkg@latest",
            "pkg@1.2",
            "pkg@1.2.3;rm",
            "../evil@1.2.3",
            "@scope/../pkg@1.2.3",
            "@scope/pkg@^1.2.3",
        ] {
            assert_eq!(pinned_package_arg(invalid), None, "{invalid}");
        }
        assert!(newer_version("2.0.0", "1.9.9"));
        assert!(newer_version("1.10.0", "1.9.0"));
        assert!(newer_version("1.2.3", "1.2.3-beta.1"));
        assert!(!newer_version("1.2.3-beta.1", "1.2.3"));
        assert!(!newer_version("2.7.0", "2.7.0"));
    }

    #[test]
    fn agent_cli_path_prepends_managed_bins_without_duplicates() {
        let base = Path::new("/tmp/plangent-agent-cli");
        assert_eq!(
            cli_bin_dirs(base, true),
            vec![base.to_path_buf(), base.join("bin")]
        );
        assert_eq!(cli_bin_dirs(base, false), vec![base.join("bin")]);
        let data_dir = Path::new("/tmp/plangent-data");
        let first = agent_cli_path("/existing", data_dir);
        let second = agent_cli_path(&first, data_dir);
        assert_eq!(first, second);
        assert!(first.contains("existing"));
    }

    fn test_environment(fixture_bin: &Path, extra: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = std::env::vars().collect();
        let path_key = env
            .keys()
            .find(|key| key.eq_ignore_ascii_case("PATH"))
            .cloned()
            .unwrap_or_else(|| "PATH".to_string());
        let current = env.get(&path_key).cloned().unwrap_or_default();
        let entries: Vec<PathBuf> = std::iter::once(fixture_bin.to_path_buf())
            .chain(std::env::split_paths(&current))
            .collect();
        let updated = std::env::join_paths(entries)
            .expect("join PATH")
            .to_string_lossy()
            .into_owned();
        env.insert(path_key, updated);
        for (key, value) in extra {
            env.insert((*key).to_string(), (*value).to_string());
        }
        env
    }

    #[cfg(windows)]
    fn write_npm_wrapper(fixture: &Path) {
        std::fs::write(
            fixture.join("npm.cmd"),
            "@echo off\r\nnode \"%~dp0fake-npm.cjs\" %*\r\n",
        )
        .expect("npm.cmd");
    }

    #[cfg(not(windows))]
    fn write_npm_wrapper(fixture: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let wrapper = fixture.join("npm");
        std::fs::write(
            &wrapper,
            "#!/bin/sh\nexec node \"$(dirname \"$0\")/fake-npm.cjs\" \"$@\"\n",
        )
        .expect("npm wrapper");
        let mut permissions = std::fs::metadata(&wrapper).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&wrapper, permissions).expect("chmod");
    }

    fn write_fake_npm(fixture: &Path) {
        std::fs::create_dir_all(fixture).expect("fixture dir");
        std::fs::write(
            fixture.join("fake-npm.cjs"),
            [
                "const fs = require('node:fs');",
                "const args = process.argv.slice(2);",
                "if (process.env.MOCK_NPM_LOG) fs.appendFileSync(process.env.MOCK_NPM_LOG, args.join(' ') + '\\n');",
                "if (args.includes('--global')) setTimeout(() => process.exit(0), 250);",
                "else process.exit(0);",
            ]
            .join("\n"),
        )
        .expect("fake npm script");
        write_npm_wrapper(fixture);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn parallel_installs_of_one_agent_share_a_single_job() {
        let data_dir = tempfile::tempdir().expect("data dir");
        let fixture = tempfile::tempdir().expect("fixture");
        write_fake_npm(fixture.path());
        let log = data_dir.path().join("npm.log");
        let env = test_environment(
            fixture.path(),
            &[("MOCK_NPM_LOG", log.to_str().expect("log path"))],
        );
        let lookup = Arc::new(MockAgentConfigLookup::new());
        lookup.insert(config(
            "npm install -g fake-cli@latest",
            "fake-cli",
            "fake-cli",
        ));
        let repo = Arc::new(MemoryAgentSessionsRepository::new());
        let launch_env = LaunchEnv::new(
            ProxyGateway::new(),
            Arc::new(MockProxyConfigLookup::new()),
            env,
            data_dir.path().to_path_buf(),
        );
        let service = CliService::new(lookup, repo, launch_env);
        let (first, second) = tokio::join!(
            service.install_agent_cli("agent-test"),
            service.install_agent_cli("agent-test")
        );
        first.expect("first install");
        second.expect("second install");
        let log_text = std::fs::read_to_string(&log).expect("npm log");
        let calls: Vec<&str> = log_text.lines().collect();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].starts_with("install --global --prefix "));
        assert!(calls[0].ends_with("fake-cli@latest"));
        let status = service.cli_status("agent-test").await.expect("status");
        assert_eq!(status.state, "done");
    }

    #[tokio::test]
    async fn custom_update_command_and_missing_agent_errors() {
        let data_dir = tempfile::tempdir().expect("data dir");
        let env = LaunchEnv::new(
            ProxyGateway::new(),
            Arc::new(MockProxyConfigLookup::new()),
            std::env::vars().collect(),
            data_dir.path().to_path_buf(),
        );
        let lookup = Arc::new(MockAgentConfigLookup::new());
        let repo = Arc::new(MemoryAgentSessionsRepository::new());
        let service = CliService::new(lookup, repo, env);
        let missing = service.cli_status("missing").await.expect_err("missing");
        assert_eq!(missing.code(), "not_found");
        assert!(service
            .update_agent_cli("missing")
            .await
            .expect_err("missing update")
            .to_string()
            .contains("не найден"));
    }
}
