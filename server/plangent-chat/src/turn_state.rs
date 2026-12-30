//! In-memory state of active chat turns.
//!
//! Every session owns an isolated state entry: the active turn id, its
//! cancellation token, Git approval flag, queued developer-message capture,
//! progress and recovery tracker, per-turn rejected `ask` rules, approved
//! native-harness tool calls for permission deduplication and pending
//! confirmation responders. Finishing or cancelling a turn resolves every
//! pending confirmation as cancelled and clears all per-turn caches.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use plangent_agents::{FollowUpDirective, FollowUpQuery};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::models::{ChatProfile, PendingPermission};
use crate::recovery::{FollowUpContext, RecoveryTracker, ToolFailure, ToolFailureKind};

/// Maximum number of rejected `ask` rules cached within a turn before the
/// cache is reset.
pub const MAX_REJECTED_RULES: usize = 100;
/// Maximum number of approved native-harness tool calls cached within a turn
/// before the cache is cleared.
pub const MAX_APPROVED_NATIVE_TOOLS: usize = 400;

/// Resolution of a pending developer confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionResolution {
    /// The developer chose one of the permission options.
    Selected {
        /// Chosen ACP option id.
        option_id: String,
    },
    /// The request was cancelled because the turn ended, the session closed
    /// or the developer cancelled the turn.
    Cancelled,
}

/// Handle of a turn that was just made active.
#[derive(Debug, Clone)]
pub struct ActiveTurn {
    /// Unique turn identifier of this turn.
    pub turn_id: String,
    /// Token cancelled when the turn finishes, is cancelled or the session is
    /// closed.
    pub cancel: CancellationToken,
    /// Git actions are approved for this turn.
    pub git_for_turn: bool,
    /// A queued prompt with `from_developer = true` was consumed by this turn.
    pub capture_developer_message: bool,
}

struct PendingPermissionEntry {
    permission: PendingPermission,
    responder: oneshot::Sender<PermissionResolution>,
}

struct NativeApproval {
    turn_id: String,
}

struct RejectedRule {
    turn_id: String,
    title: String,
}

struct SessionTurnState {
    active: bool,
    cancelled: bool,
    turn_cancelled: bool,
    turn_id: String,
    cancel: Option<CancellationToken>,
    git_for_turn: bool,
    pending_developer_capture: bool,
    recovery: RecoveryTracker,
    native_approved: HashMap<String, NativeApproval>,
    rejected_rules: HashMap<String, RejectedRule>,
    permissions: HashMap<String, PendingPermissionEntry>,
}

impl Default for SessionTurnState {
    fn default() -> Self {
        Self {
            active: false,
            cancelled: false,
            turn_cancelled: false,
            turn_id: String::new(),
            cancel: None,
            git_for_turn: false,
            pending_developer_capture: false,
            recovery: RecoveryTracker::new(),
            native_approved: HashMap::new(),
            rejected_rules: HashMap::new(),
            permissions: HashMap::new(),
        }
    }
}

impl SessionTurnState {
    fn drain_permissions(&mut self) -> Vec<PendingPermission> {
        let drained: Vec<PendingPermissionEntry> =
            self.permissions.drain().map(|(_, value)| value).collect();
        let mut cancelled = Vec::with_capacity(drained.len());
        for entry in drained {
            let _ = entry.responder.send(PermissionResolution::Cancelled);
            cancelled.push(entry.permission);
        }
        cancelled
    }
}

fn finish_state(state: &mut SessionTurnState) -> Vec<PendingPermission> {
    if state.cancelled {
        state.turn_cancelled = true;
    }
    state.active = false;
    state.cancelled = false;
    if let Some(token) = state.cancel.take() {
        token.cancel();
    }
    state.git_for_turn = false;
    state.pending_developer_capture = false;
    state.native_approved.clear();
    state.rejected_rules.clear();
    state.recovery.reset();
    state.drain_permissions()
}

/// Registry of per-session in-memory turn states.
#[derive(Default)]
pub struct TurnStates {
    sessions: Mutex<HashMap<String, SessionTurnState>>,
}

impl TurnStates {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, SessionTurnState>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Makes a new turn active for the session, resetting every per-turn
    /// field. A pending queued developer capture is consumed by this turn.
    pub fn begin_turn(&self, session_id: &str, git_for_turn: bool) -> ActiveTurn {
        let mut map = self.lock();
        let state = map.entry(session_id.to_string()).or_default();
        let stale_permissions = state.drain_permissions();
        drop(stale_permissions);
        if let Some(previous) = state.cancel.take() {
            previous.cancel();
        }
        let turn_id = Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        let capture_developer_message = std::mem::take(&mut state.pending_developer_capture);
        state.active = true;
        state.cancelled = false;
        state.turn_cancelled = false;
        state.turn_id = turn_id.clone();
        state.cancel = Some(cancel.clone());
        state.git_for_turn = git_for_turn;
        state.native_approved.clear();
        state.rejected_rules.clear();
        state.recovery.reset();
        ActiveTurn {
            turn_id,
            cancel,
            git_for_turn,
            capture_developer_message,
        }
    }

    /// Finishes the active turn: cancels its token, clears per-turn caches and
    /// resolves every pending confirmation as cancelled. Returns the cancelled
    /// confirmations.
    pub fn finish_turn(&self, session_id: &str) -> Vec<PendingPermission> {
        let mut map = self.lock();
        let Some(state) = map.get_mut(session_id) else {
            return Vec::new();
        };
        finish_state(state)
    }

    /// Finishes the active turn only when it still belongs to `turn_id`.
    /// Returns `None` when the session has moved to another turn or ended.
    pub fn finish_turn_if(
        &self,
        session_id: &str,
        turn_id: &str,
    ) -> Option<Vec<PendingPermission>> {
        let mut map = self.lock();
        let state = map.get_mut(session_id)?;
        if !state.active || state.turn_id != turn_id {
            return None;
        }
        Some(finish_state(state))
    }

    /// Marks the active turn as cancelled, cancels its token and resolves every
    /// pending confirmation as cancelled. Returns the cancelled confirmations.
    pub fn cancel_turn(&self, session_id: &str) -> Vec<PendingPermission> {
        let mut map = self.lock();
        let Some(state) = map.get_mut(session_id) else {
            return Vec::new();
        };
        state.cancelled = true;
        if let Some(token) = &state.cancel {
            token.cancel();
        }
        state.native_approved.clear();
        state.rejected_rules.clear();
        state.recovery.cancel_pending();
        state.drain_permissions()
    }

    /// Removes all in-memory state of a session, cancelling its turn token and
    /// resolving pending confirmations as cancelled.
    pub fn remove_session(&self, session_id: &str) -> Vec<PendingPermission> {
        let mut map = self.lock();
        let Some(mut state) = map.remove(session_id) else {
            return Vec::new();
        };
        if let Some(token) = state.cancel.take() {
            token.cancel();
        }
        state.drain_permissions()
    }

    /// Whether the session currently has an active turn.
    pub fn is_active(&self, session_id: &str) -> bool {
        self.lock()
            .get(session_id)
            .is_some_and(|state| state.active)
    }

    /// Whether the session's active turn is still `turn_id`.
    pub fn is_turn_active(&self, session_id: &str, turn_id: &str) -> bool {
        self.lock()
            .get(session_id)
            .is_some_and(|state| state.active && state.turn_id == turn_id)
    }

    /// Whether the active turn was cancelled by the developer.
    pub fn is_cancelled(&self, session_id: &str) -> bool {
        self.lock()
            .get(session_id)
            .is_some_and(|state| state.active && state.cancelled)
    }

    /// Whether `turn_id` is the active turn and was cancelled.
    pub fn is_current_turn_cancelled(&self, session_id: &str, turn_id: &str) -> bool {
        self.lock()
            .get(session_id)
            .is_some_and(|state| state.active && state.cancelled && state.turn_id == turn_id)
    }

    /// Whether the previous turn of the session ended after cancellation.
    pub fn is_turn_cancelled(&self, session_id: &str) -> bool {
        self.lock()
            .get(session_id)
            .is_some_and(|state| state.turn_cancelled)
    }

    /// Current turn identifier.
    pub fn turn_id(&self, session_id: &str) -> Option<String> {
        self.lock()
            .get(session_id)
            .filter(|state| state.active && !state.turn_id.is_empty())
            .map(|state| state.turn_id.clone())
    }

    /// Cancellation token of the active turn.
    pub fn cancel_token(&self, session_id: &str) -> Option<CancellationToken> {
        self.lock()
            .get(session_id)
            .and_then(|state| state.cancel.clone())
    }

    /// Marks (or clears) that the next turn consumes a queued prompt sent with
    /// `from_developer = true`.
    pub fn mark_pending_developer_capture(&self, session_id: &str, capture: bool) {
        let mut map = self.lock();
        let state = map.entry(session_id.to_string()).or_default();
        state.pending_developer_capture = capture;
    }

    /// Whether a queued developer capture is pending for the session.
    pub fn has_pending_developer_capture(&self, session_id: &str) -> bool {
        self.lock()
            .get(session_id)
            .is_some_and(|state| state.pending_developer_capture)
    }

    /// Registers a pending confirmation and returns the receiver resolved by
    /// [`Self::answer_permission`], [`Self::cancel_turn`], [`Self::finish_turn`]
    /// or [`Self::remove_session`]. Returns `None` when the session has no
    /// active or uncancelled turn.
    pub fn register_permission(
        &self,
        session_id: &str,
        permission: PendingPermission,
    ) -> Option<oneshot::Receiver<PermissionResolution>> {
        let mut map = self.lock();
        let state = map.get_mut(session_id)?;
        if !state.active || state.cancelled {
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        state.permissions.insert(
            permission.permission_id.clone(),
            PendingPermissionEntry {
                permission,
                responder: sender,
            },
        );
        Some(receiver)
    }

    /// Reads one pending confirmation without resolving it.
    pub fn permission(&self, session_id: &str, permission_id: &str) -> Option<PendingPermission> {
        self.lock()
            .get(session_id)
            .and_then(|state| state.permissions.get(permission_id))
            .map(|entry| entry.permission.clone())
    }

    /// Pending confirmations of the session in unspecified order.
    pub fn pending_permissions(&self, session_id: &str) -> Vec<PendingPermission> {
        self.lock()
            .get(session_id)
            .map(|state| {
                state
                    .permissions
                    .values()
                    .map(|entry| entry.permission.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the session has at least one pending confirmation.
    pub fn has_pending_permissions(&self, session_id: &str) -> bool {
        self.lock()
            .get(session_id)
            .is_some_and(|state| !state.permissions.is_empty())
    }

    /// Resolves a pending confirmation and returns its public metadata; `None`
    /// when the permission is stale or unknown.
    pub fn answer_permission(
        &self,
        session_id: &str,
        permission_id: &str,
        resolution: PermissionResolution,
    ) -> Option<PendingPermission> {
        let mut map = self.lock();
        let state = map.get_mut(session_id)?;
        let entry = state.permissions.remove(permission_id)?;
        let _ = entry.responder.send(resolution);
        Some(entry.permission)
    }

    /// Resolves one pending confirmation as cancelled.
    pub fn cancel_permission(
        &self,
        session_id: &str,
        permission_id: &str,
    ) -> Option<PendingPermission> {
        self.answer_permission(session_id, permission_id, PermissionResolution::Cancelled)
    }

    /// Caches an approval of the given native-harness approval ids for the
    /// active turn.
    pub fn approve_native_tools(&self, session_id: &str, approval_ids: &[String]) {
        let mut map = self.lock();
        let Some(state) = map.get_mut(session_id) else {
            return;
        };
        if !state.active || state.turn_id.is_empty() {
            return;
        }
        if state.native_approved.len() > MAX_APPROVED_NATIVE_TOOLS {
            state.native_approved.clear();
        }
        let turn_id = state.turn_id.clone();
        for approval_id in approval_ids {
            state.native_approved.insert(
                approval_id.clone(),
                NativeApproval {
                    turn_id: turn_id.clone(),
                },
            );
        }
    }

    /// Caches one native-harness approval for the active turn.
    pub fn approve_native_tool(&self, session_id: &str, approval_id: &str) {
        self.approve_native_tools(session_id, &[approval_id.to_string()]);
    }

    /// Consumes an approval cached in the current turn. Approvals of an older
    /// turn are never accepted.
    pub fn take_native_approval(&self, session_id: &str, approval_id: &str) -> bool {
        let mut map = self.lock();
        let Some(state) = map.get_mut(session_id) else {
            return false;
        };
        if state.turn_id.is_empty() {
            return false;
        }
        let approved = state
            .native_approved
            .get(approval_id)
            .is_some_and(|approval| approval.turn_id == state.turn_id);
        if approved {
            state.native_approved.remove(approval_id);
        }
        approved
    }

    /// Records that the developer rejected an `ask` restriction rule in the
    /// current turn.
    pub fn record_rejected_rule(&self, session_id: &str, rule_id: &str, title: &str) {
        let mut map = self.lock();
        let Some(state) = map.get_mut(session_id) else {
            return;
        };
        if !state.active || state.turn_id.is_empty() {
            return;
        }
        if state.rejected_rules.len() > MAX_REJECTED_RULES {
            state.rejected_rules.clear();
        }
        let turn_id = state.turn_id.clone();
        state.rejected_rules.insert(
            rule_id.to_string(),
            RejectedRule {
                turn_id,
                title: title.to_string(),
            },
        );
    }

    /// Title of an `ask` restriction rule rejected in the running turn.
    pub fn rejected_rule_title(&self, session_id: &str, rule_id: &str) -> Option<String> {
        let map = self.lock();
        let state = map.get(session_id)?;
        if !state.active || state.turn_id.is_empty() {
            return None;
        }
        let rule = state.rejected_rules.get(rule_id)?;
        (rule.turn_id == state.turn_id).then(|| rule.title.clone())
    }

    /// An assistant text or content event cleared the failure and counts as
    /// progress of the active turn.
    pub fn record_assistant_output(&self, session_id: &str) {
        let mut map = self.lock();
        if let Some(state) = map.get_mut(session_id).filter(|state| state.active) {
            state.recovery.record_assistant_output();
        }
    }

    /// A completed tool call counts as progress of the active turn.
    pub fn record_tool_completed(&self, session_id: &str) {
        let mut map = self.lock();
        if let Some(state) = map.get_mut(session_id).filter(|state| state.active) {
            state.recovery.record_tool_completed();
        }
    }

    /// Increments the progress counter of the active turn.
    pub fn record_progress(&self, session_id: &str) {
        let mut map = self.lock();
        if let Some(state) = map.get_mut(session_id).filter(|state| state.active) {
            state.recovery.record_progress();
        }
    }

    /// Stores or clears the current tool failure of the active turn.
    pub fn set_tool_failure(&self, session_id: &str, failure: Option<ToolFailure>) {
        let mut map = self.lock();
        if let Some(state) = map.get_mut(session_id).filter(|state| state.active) {
            state.recovery.set_failure(failure);
        }
    }

    /// Stores or clears an unexplained routing refusal of the active turn.
    pub fn set_unexplained_routing_failure(&self, session_id: &str, failure: Option<ToolFailure>) {
        let mut map = self.lock();
        if let Some(state) = map.get_mut(session_id).filter(|state| state.active) {
            state.recovery.set_unexplained_routing_refusal(failure);
        }
    }

    /// A Plangent routing tool was called in the active turn.
    pub fn note_routing_tool_use(&self, session_id: &str, kind: ToolFailureKind) {
        let mut map = self.lock();
        if let Some(state) = map.get_mut(session_id).filter(|state| state.active) {
            state.recovery.note_routing_tool_use(kind);
        }
    }

    /// Progress counter of the active turn (zero when no turn is active).
    pub fn turn_progress(&self, session_id: &str) -> u64 {
        self.lock()
            .get(session_id)
            .filter(|state| state.active)
            .map_or(0, |state| state.recovery.progress())
    }

    /// Number of recovery prompts sent in the active turn.
    pub fn recovery_attempts(&self, session_id: &str) -> u32 {
        self.lock()
            .get(session_id)
            .filter(|state| state.active)
            .map_or(0, |state| state.recovery.attempts())
    }

    /// Current tool failure of the active turn.
    pub fn tool_failure(&self, session_id: &str) -> Option<ToolFailure> {
        self.lock()
            .get(session_id)
            .filter(|state| state.active)
            .and_then(|state| state.recovery.failure().cloned())
    }

    /// Handles a follow-up query of the active turn with its recovery tracker.
    pub fn handle_follow_up(
        &self,
        session_id: &str,
        profile: &ChatProfile,
        query: &FollowUpQuery,
        session_status: &str,
        is_known_application_tool: &dyn Fn(&str) -> bool,
    ) -> FollowUpDirective {
        let mut map = self.lock();
        let Some(state) = map.get_mut(session_id) else {
            return FollowUpDirective::None;
        };
        let context = FollowUpContext {
            cancelled: state.cancelled,
            turn_cancelled: state.turn_cancelled,
            has_pending_permissions: !state.permissions.is_empty(),
            session_status,
            is_known_application_tool,
        };
        state.recovery.handle_follow_up(profile, query, &context)
    }
}

#[cfg(test)]
mod tests {
    use plangent_agents::FollowUpQuery;
    use plangent_commands::{PermissionPolicy, WriteScopeRule};
    use serde_json::json;

    use super::*;
    use crate::models::{
        ChatCommandSpec, DiscussionMode, FileAccessMode, PolicyMode, PromptGuidanceFlags,
        TurnEndBehavior,
    };
    use crate::recovery::ToolFailure;

    fn pending(id: &str) -> PendingPermission {
        PendingPermission {
            permission_id: id.to_string(),
            session_id: "session-1".to_string(),
            tool_call: json!({ "toolCallId": "call-1", "title": "Run" }),
            options: vec![
                json!({ "optionId": "allow", "kind": "allow_once" }),
                json!({ "optionId": "reject", "kind": "reject_once" }),
            ],
            restriction_rule: None,
        }
    }

    fn profile(recover_unexplained_routing: bool) -> ChatProfile {
        ChatProfile {
            policy_mode: PolicyMode::Configurable {
                default_policy: PermissionPolicy::Ask,
            },
            discussion_mode: DiscussionMode::WhenReadOnly,
            ignore_readonly_preferred_mode: false,
            auto_title: true,
            allow_agent_switch: true,
            allow_git_for_turn: true,
            allow_shell_commands: true,
            file_access: FileAccessMode::Workspace,
            write_scope: WriteScopeRule::Standard,
            require_verified_fs_interception: false,
            idle_policy: plangent_agents::SessionIdlePolicy::default(),
            turn_end: TurnEndBehavior {
                status: "ready".to_string(),
                reason: String::new(),
                readonly_reason: String::new(),
            },
            recover_unexplained_routing,
            slash_commands: vec![ChatCommandSpec {
                name: "interview".to_string(),
                description: String::new(),
                prompt_template: String::new(),
                allow_agent_namespace_bypass: true,
            }],
            guidance: PromptGuidanceFlags {
                include_command_guidance: true,
                include_git_guidance: true,
                include_mcp_guidance: true,
                include_file_link_guidance: true,
            },
            has_run_command_tool: true,
            has_git_action_tool: true,
        }
    }

    #[tokio::test]
    async fn begin_and_finish_turn_manage_token_and_pending_permissions() {
        let states = TurnStates::new();
        let active = states.begin_turn("session-1", true);
        assert!(states.is_active("session-1"));
        assert!(!active.cancel.is_cancelled());
        assert!(active.git_for_turn);
        assert!(!active.capture_developer_message);
        assert_eq!(
            states.turn_id("session-1").as_deref(),
            Some(active.turn_id.as_str())
        );

        let permission = pending("permission-1");
        let receiver = states
            .register_permission("session-1", permission.clone())
            .expect("active turn accepts permissions");
        assert!(states.has_pending_permissions("session-1"));
        assert_eq!(
            states.permission("session-1", "permission-1"),
            Some(permission.clone())
        );

        let cancelled = states.finish_turn("session-1");
        assert_eq!(cancelled, vec![permission]);
        assert_eq!(
            receiver.await.expect("permission receiver"),
            PermissionResolution::Cancelled
        );
        assert!(active.cancel.is_cancelled());
        assert!(!states.is_active("session-1"));
        assert!(!states.is_cancelled("session-1"));
        assert!(!states.is_turn_cancelled("session-1"));
        assert!(!states.has_pending_permissions("session-1"));
        assert!(states.turn_id("session-1").is_none());
        assert!(states.finish_turn("unknown").is_empty());
    }

    #[tokio::test]
    async fn cancel_turn_resolves_permissions_and_finish_marks_turn_cancelled() {
        let states = TurnStates::new();
        let active = states.begin_turn("session-1", false);
        let permission = pending("permission-1");
        let receiver = states
            .register_permission("session-1", permission.clone())
            .unwrap();
        states.set_tool_failure(
            "session-1",
            Some(ToolFailure::new(ToolFailureKind::ShellRouting)),
        );
        states.record_rejected_rule("session-1", "rule-1", "Rule");

        let cancelled = states.cancel_turn("session-1");
        assert_eq!(cancelled, vec![permission]);
        assert_eq!(receiver.await.unwrap(), PermissionResolution::Cancelled);
        assert!(active.cancel.is_cancelled());
        assert!(states.is_cancelled("session-1"));
        assert!(states.is_active("session-1"));
        assert!(states.tool_failure("session-1").is_none());
        assert!(states.rejected_rule_title("session-1", "rule-1").is_none());

        let finished = states.finish_turn("session-1");
        assert!(finished.is_empty());
        assert!(states.is_turn_cancelled("session-1"));
        assert!(!states.is_active("session-1"));
        assert!(!states.is_cancelled("session-1"));

        states.begin_turn("session-1", false);
        assert!(!states.is_turn_cancelled("session-1"));
    }

    #[tokio::test]
    async fn answer_permission_resolves_waiter_and_removes_entry() {
        let states = TurnStates::new();
        let active = states.begin_turn("session-1", false);
        let permission = pending("permission-1");
        let receiver = states
            .register_permission("session-1", permission.clone())
            .unwrap();
        let answered = states
            .answer_permission(
                "session-1",
                "permission-1",
                PermissionResolution::Selected {
                    option_id: "allow".to_string(),
                },
            )
            .expect("pending permission metadata");
        assert_eq!(answered.permission_id, "permission-1");
        assert_eq!(
            receiver.await.unwrap(),
            PermissionResolution::Selected {
                option_id: "allow".to_string()
            }
        );
        assert!(states
            .answer_permission("session-1", "permission-1", PermissionResolution::Cancelled)
            .is_none());
        assert!(!states.has_pending_permissions("session-1"));
        states.finish_turn("session-1");
        assert!(active.cancel.is_cancelled());
    }

    #[tokio::test]
    async fn permissions_require_active_uncancelled_turn() {
        let states = TurnStates::new();
        assert!(states
            .register_permission("session-1", pending("p1"))
            .is_none());
        states.begin_turn("session-1", false);
        states.cancel_turn("session-1");
        assert!(states
            .register_permission("session-1", pending("p1"))
            .is_none());
        states.finish_turn("session-1");
        assert!(states
            .register_permission("session-1", pending("p1"))
            .is_none());
    }

    #[test]
    fn rejected_rules_are_scoped_to_the_current_turn_and_bounded() {
        let states = TurnStates::new();
        states.record_rejected_rule("session-1", "ignored", "Ignored");
        assert!(states.rejected_rule_title("session-1", "ignored").is_none());

        states.begin_turn("session-1", false);
        states.record_rejected_rule("session-1", "rule-1", "First");
        assert_eq!(
            states.rejected_rule_title("session-1", "rule-1").as_deref(),
            Some("First")
        );

        for index in 0..=MAX_REJECTED_RULES + 1 {
            states.record_rejected_rule(
                "session-1",
                &format!("rule-{index}"),
                &format!("Rule {index}"),
            );
        }
        assert!(states.rejected_rule_title("session-1", "rule-1").is_none());
        let newest = MAX_REJECTED_RULES + 1;
        assert_eq!(
            states
                .rejected_rule_title("session-1", &format!("rule-{newest}"))
                .as_deref(),
            Some(format!("Rule {newest}").as_str())
        );

        states.finish_turn("session-1");
        assert!(states
            .rejected_rule_title("session-1", &format!("rule-{newest}"))
            .is_none());
    }

    #[test]
    fn native_approvals_are_consumed_once_and_expire_between_turns() {
        let states = TurnStates::new();
        states.approve_native_tool("session-1", "before-turn");
        assert!(!states.take_native_approval("session-1", "before-turn"));

        states.begin_turn("session-1", false);
        states.approve_native_tools("session-1", &["call-1".to_string(), "call-2".to_string()]);
        assert!(states.take_native_approval("session-1", "call-1"));
        assert!(!states.take_native_approval("session-1", "call-1"));
        assert!(states.take_native_approval("session-1", "call-2"));

        states.approve_native_tool("session-1", "old-turn");
        states.finish_turn("session-1");
        states.begin_turn("session-1", false);
        assert!(!states.take_native_approval("session-1", "old-turn"));

        for index in 0..=MAX_APPROVED_NATIVE_TOOLS + 1 {
            states.approve_native_tool("session-1", &format!("bulk-{index}"));
        }
        let newest = MAX_APPROVED_NATIVE_TOOLS + 1;
        assert!(states.take_native_approval("session-1", &format!("bulk-{newest}")));
        assert!(!states.take_native_approval("session-1", "bulk-0"));
        assert!(
            !states.take_native_approval("session-1", &format!("bulk-{MAX_APPROVED_NATIVE_TOOLS}"))
        );
    }

    #[test]
    fn pending_developer_capture_is_consumed_by_the_next_turn() {
        let states = TurnStates::new();
        states.mark_pending_developer_capture("session-1", true);
        assert!(states.has_pending_developer_capture("session-1"));
        let first = states.begin_turn("session-1", false);
        assert!(first.capture_developer_message);
        assert!(!states.has_pending_developer_capture("session-1"));
        let second = states.begin_turn("session-1", false);
        assert!(!second.capture_developer_message);

        states.mark_pending_developer_capture("session-1", true);
        states.finish_turn("session-1");
        assert!(!states.has_pending_developer_capture("session-1"));
    }

    #[test]
    fn progress_and_recovery_state_belong_to_the_active_turn() {
        let states = TurnStates::new();
        states.record_assistant_output("session-1");
        assert_eq!(states.turn_progress("session-1"), 0);

        states.begin_turn("session-1", false);
        states.set_tool_failure(
            "session-1",
            Some(ToolFailure::new(ToolFailureKind::ShellRouting)),
        );
        states.record_assistant_output("session-1");
        assert!(states.tool_failure("session-1").is_none());
        assert_eq!(states.turn_progress("session-1"), 1);
        states.record_tool_completed("session-1");
        assert_eq!(states.turn_progress("session-1"), 2);

        states.set_tool_failure(
            "session-1",
            Some(ToolFailure::new(ToolFailureKind::ShellRouting)),
        );
        states.note_routing_tool_use("session-1", ToolFailureKind::ShellRouting);
        assert!(states.tool_failure("session-1").is_none());
        assert_eq!(states.turn_progress("session-1"), 3);

        states.finish_turn("session-1");
        assert_eq!(states.turn_progress("session-1"), 0);
        assert_eq!(states.recovery_attempts("session-1"), 0);
    }

    #[test]
    fn handle_follow_up_uses_turn_state_and_recovery_policy() {
        let states = TurnStates::new();
        let profile = profile(true);
        states.begin_turn("session-1", false);
        states.set_unexplained_routing_failure(
            "session-1",
            Some(ToolFailure::new(ToolFailureKind::GitRouting)),
        );
        let known = |_name: &str| false;
        let directive = states.handle_follow_up(
            "session-1",
            &profile,
            &FollowUpQuery {
                stop_reason: Some("end_turn".to_string()),
                error: None,
            },
            "thinking",
            &known,
        );
        assert!(matches!(directive, FollowUpDirective::Prompt { .. }));
        assert_eq!(states.recovery_attempts("session-1"), 1);

        states.cancel_turn("session-1");
        assert_eq!(
            states.handle_follow_up(
                "session-1",
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("end_turn".to_string()),
                    error: None,
                },
                "thinking",
                &known
            ),
            FollowUpDirective::None
        );
        assert_eq!(
            states.handle_follow_up(
                "missing",
                &profile,
                &FollowUpQuery {
                    stop_reason: Some("end_turn".to_string()),
                    error: None,
                },
                "thinking",
                &known
            ),
            FollowUpDirective::None
        );
    }

    #[tokio::test]
    async fn remove_session_drops_state_and_cancels_work() {
        let states = TurnStates::new();
        let active = states.begin_turn("session-1", true);
        let permission = pending("permission-1");
        let receiver = states
            .register_permission("session-1", permission.clone())
            .unwrap();
        let cancelled = states.remove_session("session-1");
        assert_eq!(cancelled, vec![permission]);
        assert_eq!(receiver.await.unwrap(), PermissionResolution::Cancelled);
        assert!(active.cancel.is_cancelled());
        assert!(!states.is_active("session-1"));
        assert!(states.turn_id("session-1").is_none());
        assert!(states.remove_session("session-1").is_empty());
    }
}
