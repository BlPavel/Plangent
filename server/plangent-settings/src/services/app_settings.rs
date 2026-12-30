//! General text settings of the application (`app_settings`).

use plangent_platform::db::sqlite::SqliteTransaction;

use crate::models::{AppSetting, SettingsError, SettingsResult};
use crate::repositories::SettingsRepository;

/// Free-form notes used to improve the agent instructions.
pub const IMPROVEMENT_NOTES_KEY: &str = "improvement-notes";
/// Missing-CLI installation mode (`ask`, `auto`, `never`).
pub const AGENT_CLI_INSTALL_KEY: &str = "agent_cli_install";
/// Explicit command-slot limit; empty means automatic.
pub const COMMAND_SLOTS_KEY: &str = "command_slots";

/// Keys served by the generic settings endpoint.
pub const SETTING_KEYS: [&str; 3] = [
    IMPROVEMENT_NOTES_KEY,
    AGENT_CLI_INSTALL_KEY,
    COMMAND_SLOTS_KEY,
];

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

/// Rejects keys outside the generic settings endpoint.
pub fn require_known_key(key: &str) -> SettingsResult<()> {
    if SETTING_KEYS.contains(&key) {
        Ok(())
    } else {
        Err(SettingsError::NotFound {
            message: "Unknown setting".to_string(),
        })
    }
}

fn validate_value(key: &str, value: &str) -> SettingsResult<()> {
    match key {
        AGENT_CLI_INSTALL_KEY if !["ask", "auto", "never"].contains(&value) => {
            Err(validation("Unknown install mode"))
        }
        COMMAND_SLOTS_KEY => {
            let valid = value.is_empty()
                || value
                    .parse::<u32>()
                    .map(|limit| (1..=999).contains(&limit) && limit.to_string() == value)
                    .unwrap_or(false);
            if valid {
                Ok(())
            } else {
                Err(validation(
                    "command_slots must be empty or an integer from 1 to 999",
                ))
            }
        }
        _ => Ok(()),
    }
}

/// Reads a setting; an absent row reads as an empty value.
pub fn read_setting(repo: &dyn SettingsRepository, key: &str) -> SettingsResult<AppSetting> {
    require_known_key(key)?;
    Ok(repo.read(key)?.unwrap_or_else(AppSetting::empty))
}

/// Validates and writes a setting.
pub fn write_setting(repo: &dyn SettingsRepository, key: &str, value: &str) -> SettingsResult<()> {
    require_known_key(key)?;
    validate_value(key, value)?;
    repo.write(key, value)
}

/// Reads a setting inside an active transaction; absent reads as empty.
pub fn read_setting_in_tx(
    repo: &dyn SettingsRepository,
    tx: &SqliteTransaction<'_>,
    key: &str,
) -> SettingsResult<AppSetting> {
    require_known_key(key)?;
    Ok(repo.read_in_tx(tx, key)?.unwrap_or_else(AppSetting::empty))
}

/// Validates and writes a setting inside an active transaction.
pub fn write_setting_in_tx(
    repo: &dyn SettingsRepository,
    tx: &SqliteTransaction<'_>,
    key: &str,
    value: &str,
) -> SettingsResult<()> {
    require_known_key(key)?;
    validate_value(key, value)?;
    repo.write_in_tx(tx, key, value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::memory_repository;

    #[test]
    fn reads_missing_settings_as_empty_values() {
        let repo = memory_repository();
        for key in SETTING_KEYS {
            let setting = read_setting(repo.as_ref(), key).expect("read");
            assert_eq!(setting.value, "");
            assert_eq!(setting.updated_at, None);
        }
    }

    #[test]
    fn rejects_unknown_keys() {
        let repo = memory_repository();
        for key in ["", "git-settings", "agent-proxy", "unknown"] {
            let error = read_setting(repo.as_ref(), key).expect_err("unknown read");
            assert!(matches!(error, SettingsError::NotFound { .. }));
            assert_eq!(error.to_string(), "Unknown setting");
            let error = write_setting(repo.as_ref(), key, "value").expect_err("unknown write");
            assert!(matches!(error, SettingsError::NotFound { .. }));
        }
    }

    #[test]
    fn writes_and_reads_improvement_notes() {
        let repo = memory_repository();
        write_setting(repo.as_ref(), IMPROVEMENT_NOTES_KEY, "Заметка").expect("write");
        let setting = read_setting(repo.as_ref(), IMPROVEMENT_NOTES_KEY).expect("read");
        assert_eq!(setting.value, "Заметка");
        assert!(setting.updated_at.is_some());

        write_setting(repo.as_ref(), IMPROVEMENT_NOTES_KEY, "").expect("clear");
        assert_eq!(
            read_setting(repo.as_ref(), IMPROVEMENT_NOTES_KEY)
                .expect("read")
                .value,
            ""
        );
    }

    #[test]
    fn accepts_only_known_install_modes() {
        let repo = memory_repository();
        for value in ["ask", "auto", "never"] {
            write_setting(repo.as_ref(), AGENT_CLI_INSTALL_KEY, value).expect("valid mode");
            assert_eq!(
                read_setting(repo.as_ref(), AGENT_CLI_INSTALL_KEY)
                    .expect("read")
                    .value,
                value
            );
        }
        for value in ["", "always", "ASK", " auto", "manual"] {
            let error = write_setting(repo.as_ref(), AGENT_CLI_INSTALL_KEY, value)
                .expect_err("invalid mode");
            assert_eq!(error.to_string(), "Unknown install mode");
        }
    }

    #[test]
    fn accepts_empty_or_integer_command_slots_within_bounds() {
        let repo = memory_repository();
        for value in ["", "1", "2", "42", "999"] {
            write_setting(repo.as_ref(), COMMAND_SLOTS_KEY, value).expect("valid slots");
            assert_eq!(
                read_setting(repo.as_ref(), COMMAND_SLOTS_KEY)
                    .expect("read")
                    .value,
                value
            );
        }
        for value in ["0", "1000", "01", "007", "-1", "1.5", " 1", "1 ", "many"] {
            let error =
                write_setting(repo.as_ref(), COMMAND_SLOTS_KEY, value).expect_err("invalid slots");
            assert_eq!(
                error.to_string(),
                "command_slots must be empty or an integer from 1 to 999"
            );
        }
    }

    #[test]
    fn invalid_value_does_not_overwrite_the_stored_one() {
        let repo = memory_repository();
        write_setting(repo.as_ref(), COMMAND_SLOTS_KEY, "5").expect("write");
        assert!(write_setting(repo.as_ref(), COMMAND_SLOTS_KEY, "0").is_err());
        assert_eq!(
            read_setting(repo.as_ref(), COMMAND_SLOTS_KEY)
                .expect("read")
                .value,
            "5"
        );
    }
}
