//! Secret masking for inspections and public proposal views.
//!
//! Values of secret-like keys in `agent.env` and `project.config.extra_env`
//! are replaced with `"[REDACTED]"` wherever they leave the domain (inspection
//! DTOs and public `SettingsProposalView` fields). Internal snapshots and raw
//! operations stay intact inside `StoredSettingsProposal`. Writing the literal
//! `"[REDACTED]"` into `extra_env` is rejected so a mask can never overwrite a
//! real secret.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::models::{
    AssistantError, AssistantResult, SettingsChangeOp, SettingsDiffEntry, REDACTED,
};

const SECRET_MARKERS: [&str; 7] = [
    "KEY",
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "AUTH",
    "CREDENTIAL",
    "COOKIE",
];

/// Whether a key name looks like a secret and must be masked.
pub fn is_secret_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    SECRET_MARKERS.iter().any(|marker| upper.contains(marker))
}

/// Masks secret-like values of an agent environment map.
pub fn mask_env_map(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.iter()
        .map(|(key, value)| {
            let value = if is_secret_key(key) {
                REDACTED.to_string()
            } else {
                value.clone()
            };
            (key.clone(), value)
        })
        .collect()
}

/// Masks secret-like values of an `extra_env` patch while preserving explicit
/// `null` (key deletion).
pub fn mask_extra_env_patch(
    extra_env: &BTreeMap<String, Option<String>>,
) -> BTreeMap<String, Option<String>> {
    extra_env
        .iter()
        .map(|(key, value)| {
            let value = match value {
                Some(_) if is_secret_key(key) => Some(REDACTED.to_string()),
                other => other.clone(),
            };
            (key.clone(), value)
        })
        .collect()
}

/// Rejects writing the literal `"[REDACTED]"` into `extra_env`.
pub fn validate_extra_env_patch(
    extra_env: &BTreeMap<String, Option<String>>,
) -> AssistantResult<()> {
    for (key, value) in extra_env {
        if key.trim().is_empty() {
            return Err(AssistantError::validation(
                "extra_env keys must be non-empty strings",
            ));
        }
        if value.as_deref() == Some(REDACTED) {
            return Err(AssistantError::validation(format!(
                "extra_env.{key} must not contain the literal \"{REDACTED}\""
            )));
        }
    }
    Ok(())
}

/// Masks secret-like `extra_env` entries of a project config while preserving
/// all neighboring fields.
pub fn mask_config_value(config: &Value) -> Value {
    let Some(object) = config.as_object() else {
        return config.clone();
    };
    let mut masked = object.clone();
    if let Some(extra_env) = object.get("extra_env").and_then(Value::as_object) {
        let mut env = Map::new();
        for (key, value) in extra_env {
            let next = if is_secret_key(key) && !value.is_null() {
                Value::String(REDACTED.to_string())
            } else {
                value.clone()
            };
            env.insert(key.clone(), next);
        }
        masked.insert("extra_env".to_string(), Value::Object(env));
    }
    Value::Object(masked)
}

/// Masks secret values in one public operation.
pub fn redact_change_op(op: &SettingsChangeOp) -> SettingsChangeOp {
    match op {
        SettingsChangeOp::ProjectUpdate { patch } => {
            let mut patch = patch.clone();
            if let Some(extra_env) = &patch.extra_env {
                patch.extra_env = Some(mask_extra_env_patch(extra_env));
            }
            SettingsChangeOp::ProjectUpdate { patch }
        }
        other => other.clone(),
    }
}

fn extra_env_key(path: &str) -> Option<&str> {
    if let Some((_, key)) = path.split_once(".extra_env.") {
        return Some(key);
    }
    path.strip_prefix("extra_env.")
}

fn mask_secret_diff_value(value: &Value) -> Value {
    if value.is_null() {
        Value::Null
    } else {
        Value::String(REDACTED.to_string())
    }
}

/// Masks secret `extra_env` values in one public diff line; `null` values stay
/// `null` so the card still shows key deletion.
pub fn redact_diff_entry(entry: &SettingsDiffEntry) -> SettingsDiffEntry {
    if extra_env_key(&entry.path).is_some_and(is_secret_key) {
        return SettingsDiffEntry {
            label: entry.label.clone(),
            path: entry.path.clone(),
            before: mask_secret_diff_value(&entry.before),
            after: mask_secret_diff_value(&entry.after),
        };
    }
    entry.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AgentUpdatePatch, ProjectUpdatePatch};
    use serde_json::json;

    #[test]
    fn secret_markers_are_case_insensitive_and_cover_all_seven_groups() {
        for key in [
            "api_key",
            "API_KEY",
            "access_token",
            "client_secret",
            "db_password",
            "basic_auth",
            "aws_credential",
            "session_cookie",
        ] {
            assert!(is_secret_key(key), "must be secret: {key}");
        }
        for key in ["PLAIN", "PORT", "USER", "NODE_ENV", "PATH"] {
            assert!(!is_secret_key(key), "must not be secret: {key}");
        }
    }

    #[test]
    fn env_and_config_masking_preserve_non_secret_values() {
        let mut env = BTreeMap::new();
        env.insert("API_TOKEN".to_string(), "secret-value".to_string());
        env.insert("PROFILE".to_string(), "dev".to_string());
        let masked = mask_env_map(&env);
        assert_eq!(masked["API_TOKEN"], REDACTED);
        assert_eq!(masked["PROFILE"], "dev");

        let config = json!({
            "extra_env": {
                "API_KEY": "k",
                "PLAIN": "value",
                "EMPTY_COOKIE": null
            },
            "source_type": "folder"
        });
        let masked = mask_config_value(&config);
        assert_eq!(masked["extra_env"]["API_KEY"], json!(REDACTED));
        assert_eq!(masked["extra_env"]["PLAIN"], json!("value"));
        assert_eq!(masked["extra_env"]["EMPTY_COOKIE"], Value::Null);
        assert_eq!(masked["source_type"], json!("folder"));
    }

    #[test]
    fn operations_and_diffs_mask_secret_extra_env_values_and_keep_null() {
        let mut extra_env = BTreeMap::new();
        extra_env.insert("API_KEY".to_string(), Some("new-secret".to_string()));
        extra_env.insert("OLD_TOKEN".to_string(), None);
        extra_env.insert("PLAIN".to_string(), Some("v".to_string()));
        let op = SettingsChangeOp::ProjectUpdate {
            patch: ProjectUpdatePatch {
                extra_env: Some(extra_env),
                ..ProjectUpdatePatch::default()
            },
        };
        let redacted = redact_change_op(&op);
        match redacted {
            SettingsChangeOp::ProjectUpdate { patch } => {
                let env = patch.extra_env.unwrap();
                assert_eq!(env["API_KEY"], Some(REDACTED.to_string()));
                assert_eq!(env["OLD_TOKEN"], None);
                assert_eq!(env["PLAIN"], Some("v".to_string()));
            }
            other => panic!("unexpected op: {other:?}"),
        }

        let secret_entry = SettingsDiffEntry {
            label: "extra_env.API_KEY".into(),
            path: "project.config.extra_env.API_KEY".into(),
            before: json!("old-secret"),
            after: Value::Null,
        };
        let redacted = redact_diff_entry(&secret_entry);
        assert_eq!(redacted.before, json!(REDACTED));
        assert_eq!(redacted.after, Value::Null);

        let new_secret_entry = SettingsDiffEntry {
            label: "extra_env.NEW_TOKEN".into(),
            path: "project.config.extra_env.NEW_TOKEN".into(),
            before: Value::Null,
            after: json!("secret"),
        };
        let redacted = redact_diff_entry(&new_secret_entry);
        assert_eq!(redacted.before, Value::Null);
        assert_eq!(redacted.after, json!(REDACTED));
    }

    #[test]
    fn redacted_literal_is_rejected_for_extra_env() {
        let mut extra_env = BTreeMap::new();
        extra_env.insert("API_KEY".to_string(), Some(REDACTED.to_string()));
        let error = validate_extra_env_patch(&extra_env).unwrap_err();
        assert_eq!(error.code(), "validation");
        assert_eq!(error.status(), 400);

        let mut allowed = BTreeMap::new();
        allowed.insert("API_KEY".to_string(), None);
        allowed.insert("PLAIN".to_string(), Some("value".to_string()));
        validate_extra_env_patch(&allowed).expect("valid patch");
    }

    #[test]
    fn agent_update_keeps_non_secret_fields_untouched() {
        let op = SettingsChangeOp::AgentUpdate {
            patch: AgentUpdatePatch {
                use_proxy: Some(true),
                ..AgentUpdatePatch::default()
            },
        };
        assert_eq!(redact_change_op(&op), op);
    }
}
