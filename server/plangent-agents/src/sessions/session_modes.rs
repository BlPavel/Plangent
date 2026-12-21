//! Role-independent ACP session mode selection.
//!
//! The runtime never inspects application roles here: the caller passes the
//! effective policy and the precomputed discussion/ignore flags through
//! [`TurnLaunchContext`](crate::models::TurnLaunchContext).

fn normalize_id(id: &str) -> String {
    id.chars()
        .filter(|character| !matches!(character, '.' | '-' | '_' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether a mode bypasses ACP permission requests and therefore also must
/// bypass Plangent's permission checks.
pub fn is_bypass_mode(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower.contains("bypass")
        || lower.contains("yolo")
        || lower.contains("dangerous")
        || normalize_id(id).contains("fullaccess")
}

fn is_plan_or_read_only(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    lower == "plan"
        || lower.starts_with("read") && lower.ends_with("only")
        || normalize_id(id) == "readonly"
}

/// Whether a saved mode preference is one of the read-only/plan/discuss
/// preferences that can become stale for editing policies.
pub fn is_readonly_preference(preference: &str) -> bool {
    let lower = preference.trim().to_ascii_lowercase();
    lower == "plan" || lower == "discuss" || is_plan_or_read_only(&lower)
}

/// Selects the safe mode for a policy.
///
/// `discuss` and `ignore_readonly_preferred_mode` are computed by the caller;
/// when the latter is true and the policy allows edits, inherited
/// read-only/plan/discuss preferences are discarded and discussion is turned
/// off.
pub fn select_session_mode(
    ids: &[String],
    policy: &str,
    preferred: Option<&str>,
    discuss: bool,
    ignore_readonly_preferred_mode: bool,
) -> Option<String> {
    let mut preferred = preferred.map(str::to_string);
    let mut discuss = discuss || preferred.as_deref() == Some("discuss");
    let editing_policy = policy == "allow-edits" || policy == "allow-all";
    if ignore_readonly_preferred_mode && editing_policy {
        if preferred.as_deref().is_some_and(is_readonly_preference) {
            preferred = None;
        }
        discuss = false;
    }
    let safe: Vec<&String> = ids.iter().filter(|id| !is_bypass_mode(id)).collect();
    if discuss || preferred.as_deref() == Some("discuss") {
        return safe
            .iter()
            .find(|id| is_plan_or_read_only(id))
            .or_else(|| safe.iter().find(|id| id.as_str() == "default"))
            .map(|id| (*id).clone());
    }
    if let Some(preferred) = preferred.as_deref() {
        if safe.iter().any(|id| id.as_str() == preferred) {
            return Some(preferred.to_string());
        }
    }
    let defaults: &[&str] = if editing_policy {
        &["workspace-write", "default", "agent", "read-only"]
    } else {
        &["default", "read-only"]
    };
    defaults
        .iter()
        .find(|candidate| safe.iter().any(|id| id.as_str() == **candidate))
        .map(|candidate| (*candidate).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn bypass_modes_are_detected_case_insensitively() {
        for mode in [
            "bypassPermissions",
            "danger-full-access",
            "dangerous",
            "yolo",
            "full_access",
            "FullAccess",
        ] {
            assert!(is_bypass_mode(mode), "{mode}");
        }
        for mode in ["default", "read-only", "workspace-write", "plan"] {
            assert!(!is_bypass_mode(mode), "{mode}");
        }
    }

    #[test]
    fn execution_selects_workspace_writes_or_default_and_rejects_bypass_only() {
        let codex = ids(&["read-only", "workspace-write", "danger-full-access"]);
        let claude = ids(&["default", "acceptEdits", "plan", "bypassPermissions"]);
        for policy in ["allow-all", "allow-edits"] {
            assert_eq!(
                select_session_mode(&codex, policy, None, false, false).as_deref(),
                Some("workspace-write")
            );
            assert_eq!(
                select_session_mode(&claude, policy, None, false, false).as_deref(),
                Some("default")
            );
        }
        assert_eq!(
            select_session_mode(&codex, "ask", None, false, false).as_deref(),
            Some("read-only")
        );
        assert_eq!(
            select_session_mode(&claude, "read-only", None, false, false).as_deref(),
            Some("default")
        );
        assert_eq!(
            select_session_mode(&codex, "read-only", None, true, false).as_deref(),
            Some("read-only")
        );
        assert_eq!(
            select_session_mode(&codex, "allow-all", Some("discuss"), false, false).as_deref(),
            Some("read-only")
        );
        assert_eq!(
            select_session_mode(&codex, "allow-all", Some("read-only"), false, false).as_deref(),
            Some("read-only")
        );
        assert_eq!(
            select_session_mode(&claude, "allow-edits", Some("acceptEdits"), false, false)
                .as_deref(),
            Some("acceptEdits")
        );
        assert_eq!(
            select_session_mode(
                &codex,
                "allow-all",
                Some("danger-full-access"),
                false,
                false
            )
            .as_deref(),
            Some("workspace-write")
        );
        assert_eq!(
            select_session_mode(
                &ids(&["danger-full-access"]),
                "allow-all",
                None,
                false,
                false
            ),
            None
        );
        assert_eq!(
            select_session_mode(&[], "allow-all", None, false, false),
            None
        );
    }

    #[test]
    fn ignore_readonly_preference_flag_discards_stale_plan_discuss_preferences() {
        let modes = ids(&["read-only", "workspace-write", "agent-full-access"]);
        for policy in ["allow-edits", "allow-all"] {
            for preferred in ["read-only", "discuss", "plan", "READ_ONLY"] {
                assert_eq!(
                    select_session_mode(&modes, policy, Some(preferred), true, true).as_deref(),
                    Some("workspace-write"),
                    "{policy} {preferred}"
                );
            }
        }
        // Read-only permission keeps the safe mode even when the caller passes
        // the flag.
        assert_eq!(
            select_session_mode(&modes, "read-only", Some("read-only"), true, true).as_deref(),
            Some("read-only")
        );
        // Explicit user choices survive when the caller does not pass the flag.
        assert_eq!(
            select_session_mode(&modes, "ask", Some("read-only"), false, false).as_deref(),
            Some("read-only")
        );
        assert_eq!(
            select_session_mode(&modes, "allow-edits", Some("read-only"), false, false).as_deref(),
            Some("read-only")
        );
        // Non-readonly preferences keep working with the flag.
        let custom = ids(&["read-only", "workspace-write", "custom"]);
        assert_eq!(
            select_session_mode(&custom, "allow-edits", Some("custom"), true, true).as_deref(),
            Some("custom")
        );
        // Bypass modes are filtered even when passed as a preference.
        assert_eq!(
            select_session_mode(&modes, "allow-edits", Some("agent-full-access"), true, true)
                .as_deref(),
            Some("workspace-write")
        );
    }

    #[test]
    fn source_contains_no_application_role_special_cases() {
        let source = include_str!("session_modes.rs");
        assert!(!source.contains(&["code", "fixer"].join("-")));
    }
}
