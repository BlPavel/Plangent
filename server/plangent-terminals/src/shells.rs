//! Detection of the shells available on the platform.

use std::env;
use std::path::{Path, PathBuf};

use crate::api::Shells;
use crate::contract::ShellInfo;

/// PowerShell 7 installed outside `PATH`.
const PWSH_INSTALL: &str = "C:/Program Files/PowerShell/7/pwsh.exe";
/// Git Bash installed next to Git for Windows.
const GIT_BASH_INSTALLS: [&str; 2] = [
    "C:/Program Files/Git/bin/bash.exe",
    "C:/Program Files (x86)/Git/bin/bash.exe",
];

/// Shells detected once at module initialization.
///
/// The first entry is the default shell opened by the "+" button.
#[derive(Clone, Debug)]
pub struct DetectedShells {
    shells: Vec<ShellInfo>,
}

impl DetectedShells {
    /// Detects the shells of the current platform.
    pub fn detect() -> Self {
        Self {
            shells: detect_shells(),
        }
    }
}

impl Shells for DetectedShells {
    fn list(&self) -> Vec<ShellInfo> {
        self.shells.clone()
    }
}

/// Detects the available shells of the current platform. The first entry is the
/// default shell.
pub fn detect_shells() -> Vec<ShellInfo> {
    if cfg!(windows) {
        detect_windows()
    } else {
        detect_unix()
    }
}

fn detect_windows() -> Vec<ShellInfo> {
    let path = env::var_os("PATH").unwrap_or_default();
    let dirs = env::split_paths(&path).collect::<Vec<_>>();
    let pwsh = find_executable(&["pwsh.exe", PWSH_INSTALL], &dirs);
    let git_bash = find_executable(&GIT_BASH_INSTALLS, &dirs);
    windows_shells(pwsh, git_bash)
}

fn detect_unix() -> Vec<ShellInfo> {
    let shell = env::var("SHELL")
        .ok()
        .filter(|value| !value.trim().is_empty());
    unix_shells(shell)
}

fn windows_shells(pwsh: Option<String>, git_bash: Option<String>) -> Vec<ShellInfo> {
    let mut shells = Vec::new();
    if let Some(command) = pwsh {
        shells.push(shell_info(
            "pwsh",
            "pwsh",
            "PowerShell 7",
            command,
            &["-NoLogo"],
        ));
    }
    shells.push(shell_info(
        "powershell",
        "powershell",
        "Windows PowerShell",
        "powershell.exe".to_owned(),
        &["-NoLogo"],
    ));
    shells.push(shell_info(
        "cmd",
        "cmd",
        "Command Prompt",
        "cmd.exe".to_owned(),
        &[],
    ));
    if let Some(command) = git_bash {
        shells.push(shell_info(
            "bash",
            "bash",
            "Git Bash",
            command,
            &["--login", "-i"],
        ));
    }
    shells
}

fn unix_shells(shell: Option<String>) -> Vec<ShellInfo> {
    let command = shell.unwrap_or_else(|| "/bin/bash".to_owned());
    let name = Path::new(&command)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| command.clone());
    vec![shell_info("default", &name, &name, command, &["-l"])]
}

fn shell_info(id: &str, name: &str, label: &str, command: String, args: &[&str]) -> ShellInfo {
    ShellInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        label: label.to_owned(),
        command,
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
    }
}

/// First existing candidate wins: an executable on `PATH` or an absolute path.
fn find_executable(candidates: &[&str], dirs: &[PathBuf]) -> Option<String> {
    for candidate in candidates {
        let path = Path::new(candidate);
        if path.is_absolute() {
            if path.is_file() {
                return Some((*candidate).to_owned());
            }
            continue;
        }
        for dir in dirs {
            let found = dir.join(candidate);
            if found.is_file() {
                return Some(found.to_string_lossy().into_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_a_non_empty_list_with_a_default_shell() {
        let shells = DetectedShells::detect().list();
        assert!(!shells.is_empty());
        let default = &shells[0];
        assert!(!default.id.is_empty());
        assert!(!default.name.is_empty());
        assert!(!default.command.is_empty());
    }

    #[test]
    fn puts_the_available_pwsh_first() {
        let shells = windows_shells(
            Some("C:/Program Files/PowerShell/7/pwsh.exe".to_owned()),
            Some("C:/Program Files/Git/bin/bash.exe".to_owned()),
        );
        let ids = shells
            .iter()
            .map(|shell| shell.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["pwsh", "powershell", "cmd", "bash"]);
        assert_eq!(shells[0].label, "PowerShell 7");
        assert_eq!(shells[0].args, ["-NoLogo"]);
        assert_eq!(shells[3].label, "Git Bash");
        assert_eq!(shells[3].args, ["--login", "-i"]);
    }

    #[test]
    fn falls_back_when_pwsh_and_git_bash_are_absent() {
        let shells = windows_shells(None, None);
        let ids = shells
            .iter()
            .map(|shell| shell.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["powershell", "cmd"]);
        assert_eq!(shells[0].command, "powershell.exe");
        assert_eq!(shells[1].command, "cmd.exe");
        assert!(shells[1].args.is_empty());
    }

    #[test]
    fn resolves_executables_from_path_directories() {
        let dir = tempfile::tempdir().expect("temp dir");
        let executable = dir.path().join("pwsh.exe");
        std::fs::write(&executable, "").expect("write executable");

        let resolved = find_executable(&["pwsh.exe"], &[dir.path().to_path_buf()]);
        assert_eq!(resolved, Some(executable.to_string_lossy().into_owned()));

        let missing = find_executable(&["missing-shell.exe"], &[dir.path().to_path_buf()]);
        assert_eq!(missing, None);
    }

    #[test]
    fn resolves_existing_absolute_install_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        let executable = dir.path().join("bash.exe");
        std::fs::write(&executable, "").expect("write executable");
        let candidate = executable.to_string_lossy().into_owned();

        assert_eq!(
            find_executable(&[candidate.as_str()], &[]),
            Some(candidate.clone())
        );
        assert_eq!(
            find_executable(
                &[dir.path().join("missing.exe").to_string_lossy().as_ref()],
                &[]
            ),
            None
        );
    }

    #[test]
    fn falls_back_to_bin_bash_on_unix() {
        let shells = unix_shells(None);
        assert_eq!(shells.len(), 1);
        assert_eq!(shells[0].id, "default");
        assert_eq!(shells[0].name, "bash");
        assert_eq!(shells[0].label, "bash");
        assert_eq!(shells[0].command, "/bin/bash");
        assert_eq!(shells[0].args, ["-l"]);
    }

    #[test]
    fn uses_the_shell_environment_value_on_unix() {
        let shells = unix_shells(Some("/usr/bin/zsh".to_owned()));
        assert_eq!(shells.len(), 1);
        assert_eq!(shells[0].id, "default");
        assert_eq!(shells[0].name, "zsh");
        assert_eq!(shells[0].label, "zsh");
        assert_eq!(shells[0].command, "/usr/bin/zsh");
        assert_eq!(shells[0].args, ["-l"]);
    }
}
