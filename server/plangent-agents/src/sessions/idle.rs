//! Idle-session timing policy: reclaim adapter processes that are not used
//! while keeping active turns, pending permissions and queued prompts alive.
//!
//! Timeouts are computed by the host and arrive in [`SessionIdlePolicy`]; this
//! module only applies them to persisted session metadata.

use serde_json::Value;

use crate::models::SessionIdlePolicy;

fn work_finished_at(metadata: &Value) -> Option<i64> {
    metadata
        .get("workFinishedAt")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
        .map(|value| value as i64)
}

/// Idle timeout in milliseconds for session metadata and host policy.
pub fn idle_timeout(policy: SessionIdlePolicy, metadata: &Value) -> i64 {
    if work_finished_at(metadata).is_some() {
        policy.work_finished_idle_timeout_ms
    } else {
        policy.idle_timeout_ms
    }
}

/// Idle deadline: the later of `idle_since` and `workFinishedAt`, plus the
/// timeout selected by the host policy.
pub fn idle_deadline(policy: SessionIdlePolicy, metadata: &Value, idle_since: i64) -> i64 {
    let finished = work_finished_at(metadata).unwrap_or(0);
    idle_since.max(finished) + idle_timeout(policy, metadata)
}

/// Reasons that hold a session alive even when its idle deadline has passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IdleBlockers {
    /// A prompt turn is running.
    pub busy: bool,
    /// The adapter is opening/loading a session.
    pub loading: bool,
    /// The session is already stopping.
    pub stopping: bool,
    /// The session is being started.
    pub starting: bool,
    /// Permission or filesystem authorization is pending.
    pub pending_permissions: usize,
    /// Number of queued prompts waiting for the session.
    pub queued_prompts: usize,
}

impl IdleBlockers {
    /// Whether the session must be held and its idle timer reset.
    pub fn holds_release(self) -> bool {
        self.busy
            || self.loading
            || self.stopping
            || self.starting
            || self.pending_permissions > 0
            || self.queued_prompts > 0
    }
}

/// Whether an idle session can be released at `now_ms`.
pub fn should_release_idle(
    policy: SessionIdlePolicy,
    metadata: &Value,
    idle_since: i64,
    now_ms: i64,
    blockers: IdleBlockers,
) -> bool {
    !blockers.holds_release() && now_ms >= idle_deadline(policy, metadata, idle_since)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy(idle_timeout_ms: i64, work_finished_idle_timeout_ms: i64) -> SessionIdlePolicy {
        SessionIdlePolicy {
            idle_timeout_ms,
            work_finished_idle_timeout_ms,
        }
    }

    #[test]
    fn host_policy_selects_timeout_before_and_after_finished_work() {
        let short_lived = policy(300_000, 60_000);
        assert_eq!(idle_timeout(short_lived, &json!({})), 300_000);
        assert_eq!(
            idle_timeout(short_lived, &json!({"workFinishedAt": 100})),
            60_000
        );
        assert_eq!(
            idle_deadline(short_lived, &json!({"workFinishedAt": 100}), 200),
            60_200
        );
        assert_eq!(
            idle_deadline(short_lived, &json!({"workFinishedAt": 200}), 100),
            60_200
        );

        let long_lived = policy(300_000, 300_000);
        assert_eq!(
            idle_timeout(long_lived, &json!({"workFinishedAt": 100})),
            300_000
        );
        assert_eq!(
            idle_timeout(policy(120_000, 30_000), &json!({"workFinishedAt": 100})),
            30_000
        );
        assert_eq!(idle_timeout(policy(120_000, 30_000), &json!({})), 120_000);
    }

    #[test]
    fn busy_and_pending_permission_hold_idle_release() {
        let chat_policy = policy(300_000, 300_000);
        let metadata = json!({});
        let at_deadline = 300_000;
        assert!(should_release_idle(
            chat_policy,
            &metadata,
            0,
            at_deadline,
            IdleBlockers::default()
        ));
        assert!(!should_release_idle(
            chat_policy,
            &metadata,
            0,
            at_deadline,
            IdleBlockers {
                busy: true,
                ..IdleBlockers::default()
            }
        ));
        assert!(!should_release_idle(
            chat_policy,
            &metadata,
            0,
            at_deadline,
            IdleBlockers {
                pending_permissions: 1,
                ..IdleBlockers::default()
            }
        ));
        assert!(!should_release_idle(
            chat_policy,
            &metadata,
            0,
            at_deadline,
            IdleBlockers {
                loading: true,
                ..IdleBlockers::default()
            }
        ));
        assert!(!should_release_idle(
            chat_policy,
            &metadata,
            0,
            at_deadline,
            IdleBlockers {
                queued_prompts: 1,
                ..IdleBlockers::default()
            }
        ));
        assert!(!should_release_idle(
            chat_policy,
            &metadata,
            0,
            at_deadline - 1,
            IdleBlockers::default()
        ));
    }
}
