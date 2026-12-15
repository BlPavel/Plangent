//! Detection of the host operating system.

/// Current host operating system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostOs {
    Windows,
    MacOs,
    Linux,
    Other,
}

impl HostOs {
    /// Operating system the process is running on.
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }

    /// Whether the host runs Windows.
    pub const fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }

    /// `true` on operating systems with case-insensitive path comparison by
    /// default (Windows).
    pub const fn is_case_insensitive_paths(self) -> bool {
        matches!(self, Self::Windows)
    }
}

#[cfg(test)]
mod tests {
    use super::HostOs;

    #[test]
    fn current_matches_compile_target() {
        let current = HostOs::current();
        if cfg!(target_os = "windows") {
            assert_eq!(current, HostOs::Windows);
        } else if cfg!(target_os = "macos") {
            assert_eq!(current, HostOs::MacOs);
        } else if cfg!(target_os = "linux") {
            assert_eq!(current, HostOs::Linux);
        } else {
            assert_eq!(current, HostOs::Other);
        }
    }

    #[test]
    fn windows_helpers() {
        assert!(HostOs::Windows.is_windows());
        assert!(!HostOs::Linux.is_windows());
        assert!(HostOs::Windows.is_case_insensitive_paths());
        assert!(!HostOs::MacOs.is_case_insensitive_paths());
        assert!(!HostOs::Linux.is_case_insensitive_paths());
        assert!(!HostOs::Other.is_case_insensitive_paths());
    }
}
