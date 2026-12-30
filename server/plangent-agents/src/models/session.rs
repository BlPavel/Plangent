//! Session, event, queue and host-callback DTOs.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Persisted agent session row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionRecord {
    /// Session identifier.
    pub id: String,
    /// Owning project identifier, when the session belongs to a project.
    pub project_id: Option<String>,
    /// Owning task identifier, when the session belongs to a task.
    pub task_id: Option<String>,
    /// Plan step identifiers associated with the session.
    pub step_ids: Vec<String>,
    /// Application role (chat, executor, reviewer, ...).
    pub role: String,
    /// Agent configured for the session.
    pub agent_id: String,
    /// Default model for the session.
    pub model: String,
    /// ACP adapter session identifier.
    pub acp_session_id: Option<String>,
    /// Display title.
    pub title: String,
    /// Session status.
    pub status: String,
    /// Reason for the current status, when any.
    pub reason: String,
    /// Permission policy.
    pub policy: String,
    /// Arbitrary metadata object.
    pub metadata: Value,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp.
    pub updated_at: String,
    /// Latest saved user or assistant message timestamp of an ordinary chat.
    pub last_message_at: Option<String>,
}

/// Accumulated streaming text of a live session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamingSnapshot {
    /// Text received in the current unflushed message.
    pub text: String,
    /// Message kind (`assistant` or `thought`).
    #[serde(rename = "type")]
    pub kind: String,
}

/// Persisted session event with a monotonically increasing sequence number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEventRecord {
    /// Owning session identifier.
    pub session_id: String,
    /// Monotonic sequence number within the session.
    pub seq: i64,
    /// Event type.
    #[serde(rename = "type")]
    pub event_type: String,
    /// Event payload object.
    pub payload: Value,
    /// Event creation timestamp.
    pub created_at: String,
}

/// Prompt waiting in a session's queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedPromptRecord {
    /// Queue entry identifier.
    pub id: String,
    /// Owning session identifier.
    pub session_id: String,
    /// Serialized content.
    pub content: String,
}

/// Input for creating a session row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateSessionInput {
    /// Owning project identifier; `None` for global sessions.
    pub project_id: Option<String>,
    /// Owning task identifier.
    pub task_id: Option<String>,
    /// Plan step identifiers.
    #[serde(default)]
    pub step_ids: Vec<String>,
    /// Application role.
    pub role: String,
    /// Agent identifier.
    pub agent_id: String,
    /// Default model.
    #[serde(default)]
    pub model: String,
    /// Optional explicit title; when present, metadata gets `titleSource: "custom"`.
    #[serde(default)]
    pub title: Option<String>,
    /// Permission policy.
    pub policy: String,
    /// Additional session metadata object.
    #[serde(default)]
    pub metadata: Value,
}

/// Patch for updating mutable session fields.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionPatch {
    /// New title.
    pub title: Option<String>,
    /// New status.
    pub status: Option<String>,
    /// New status reason.
    pub reason: Option<String>,
    /// New agent identifier.
    pub agent_id: Option<String>,
    /// New model.
    pub model: Option<String>,
    /// New ACP session identifier.
    pub acp_session_id: Option<String>,
    /// New permission policy.
    pub policy: Option<String>,
    /// Replacement metadata object.
    pub metadata: Option<Value>,
}

impl SessionPatch {
    /// Returns `true` when no field is being changed.
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.status.is_none()
            && self.reason.is_none()
            && self.agent_id.is_none()
            && self.model.is_none()
            && self.acp_session_id.is_none()
            && self.policy.is_none()
            && self.metadata.is_none()
    }
}

/// Lifecycle signal delivered to the thin Node host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnSignal {
    /// A turn selected by the runtime is about to send its ACP prompt.
    #[serde(rename = "turn_start")]
    TurnStart {
        /// Text of the selected prompt.
        text: String,
        /// Git permission for the selected prompt.
        git_for_turn: bool,
    },
    /// A turn finished normally.
    #[serde(rename = "turn_end")]
    TurnEnd,
    /// The session entered an error state.
    #[serde(rename = "error-state")]
    ErrorState {
        /// Human-readable failure reason.
        reason: String,
    },
}

/// Result of one turn of an ACP session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnOutcome {
    /// ACP stop reason reported by the adapter.
    pub stop_reason: String,
}

/// ACP permission request forwarded to the Node host for policy evaluation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionAuthRequest {
    /// ACP `toolCall` object.
    pub tool_call: Value,
    /// ACP permission options.
    pub options: Vec<Value>,
}

/// Response produced by the Node permission evaluator.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionAuthResponse {
    /// ACP permission outcome object (`selected` / `cancelled`).
    pub outcome: Value,
    /// Optional ACP response metadata (for example a denial reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub _meta: Option<Value>,
}

/// Filesystem operation requested through ACP `fs/*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FsOperation {
    /// Read a text file.
    Read,
    /// Write a text file.
    Write,
}

/// Filesystem authorization request carrying the already resolved physical path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsAuthRequest {
    /// Requested operation.
    pub operation: FsOperation,
    /// Resolved physical target path.
    pub path: PathBuf,
}

/// Decision returned by the Node filesystem policy evaluator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FsAuthDecision {
    /// Allow the operation on the resolved physical path.
    Allow,
    /// Deny the operation with an optional reason.
    Deny {
        /// Human-readable denial reason.
        reason: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_record_round_trips_and_event_type_uses_contract_field() {
        let session = AgentSessionRecord {
            id: "session-1".to_string(),
            project_id: Some("project-1".to_string()),
            task_id: Some("task-1".to_string()),
            step_ids: vec!["step-1".to_string()],
            role: "chat".to_string(),
            agent_id: "agent-codex".to_string(),
            model: "gpt-5".to_string(),
            acp_session_id: Some("acp-1".to_string()),
            title: "Новый чат".to_string(),
            status: "starting".to_string(),
            reason: String::new(),
            policy: "ask".to_string(),
            metadata: json!({"titleSource": "custom"}),
            created_at: "2026-01-01 00:00:00".to_string(),
            updated_at: "2026-01-01 00:00:00".to_string(),
            last_message_at: Some("2026-01-01T00:00:01.000Z".to_string()),
        };
        let value = serde_json::to_value(&session).expect("session value");
        assert_eq!(value["step_ids"], json!(["step-1"]));
        assert_eq!(value["project_id"], json!("project-1"));
        assert_eq!(value["task_id"], json!("task-1"));
        assert_eq!(value["last_message_at"], json!("2026-01-01T00:00:01.000Z"));
        let restored: AgentSessionRecord =
            serde_json::from_value(value).expect("deserialize session");
        assert_eq!(restored, session);

        let event = SessionEventRecord {
            session_id: "session-1".to_string(),
            seq: 7,
            event_type: "assistant".to_string(),
            payload: json!({"text": "hi"}),
            created_at: "2026-01-01T00:00:01.000Z".to_string(),
        };
        let value = serde_json::to_value(&event).expect("event value");
        assert_eq!(value["type"], json!("assistant"));
        assert!(value.get("event_type").is_none());
        let restored: SessionEventRecord =
            serde_json::from_value(value).expect("deserialize event");
        assert_eq!(restored, event);
    }

    #[test]
    fn create_input_defaults_optional_fields_and_patch_tracks_empty() {
        let input: CreateSessionInput = serde_json::from_value(json!({
            "project_id": "project-1",
            "role": "chat",
            "agent_id": "agent-claude",
            "policy": "ask"
        }))
        .expect("deserialize create input");
        assert_eq!(input.project_id.as_deref(), Some("project-1"));
        assert_eq!(input.task_id, None);
        assert!(input.step_ids.is_empty());
        assert_eq!(input.model, "");
        assert_eq!(input.title, None);
        assert_eq!(input.metadata, Value::Null);

        let global: CreateSessionInput = serde_json::from_value(json!({
            "project_id": null,
            "role": "assistant",
            "agent_id": "agent-claude",
            "policy": "read-only"
        }))
        .expect("deserialize global create input");
        assert_eq!(global.project_id, None);

        let mut patch = SessionPatch::default();
        assert!(patch.is_empty());
        patch.title = Some("Renamed".to_string());
        assert!(!patch.is_empty());
        let value = serde_json::to_value(&patch).expect("patch value");
        assert_eq!(value["title"], json!("Renamed"));
        assert!(value.get("status").is_none() || value["status"].is_null());
    }

    #[test]
    fn queue_prompt_and_host_signal_dtos_serialize() {
        let prompt = QueuedPromptRecord {
            id: "prompt-1".to_string(),
            session_id: "session-1".to_string(),
            content: "[{\"type\":\"text\",\"text\":\"next\"}]".to_string(),
        };
        let restored: QueuedPromptRecord =
            serde_json::from_str(&serde_json::to_string(&prompt).expect("prompt"))
                .expect("deserialize prompt");
        assert_eq!(restored, prompt);

        assert_eq!(
            serde_json::to_value(TurnSignal::TurnEnd).expect("signal"),
            json!("turn_end")
        );
        assert_eq!(
            serde_json::to_value(TurnSignal::ErrorState {
                reason: "failed".to_string()
            })
            .expect("signal"),
            json!({"error-state": {"reason": "failed"}})
        );
        assert_eq!(
            serde_json::to_value(TurnSignal::ErrorState {
                reason: "failed".to_string()
            })
            .expect("signal")
            .to_string(),
            "{\"error-state\":{\"reason\":\"failed\"}}"
        );
    }

    #[test]
    fn authorization_and_turn_dtos_round_trip() {
        let permission = PermissionAuthRequest {
            tool_call: json!({"toolCallId": "call-1"}),
            options: vec![json!({"optionId": "allow"})],
        };
        let restored: PermissionAuthRequest =
            serde_json::from_value(serde_json::to_value(&permission).expect("permission"))
                .expect("deserialize permission");
        assert_eq!(restored, permission);

        let response = PermissionAuthResponse {
            outcome: json!({"outcome": "selected", "optionId": "allow"}),
            _meta: Some(json!({"reason": "denied"})),
        };
        let restored: PermissionAuthResponse =
            serde_json::from_value(serde_json::to_value(&response).expect("response"))
                .expect("deserialize response");
        assert_eq!(restored, response);

        let fs = FsAuthRequest {
            operation: FsOperation::Write,
            path: PathBuf::from("/tmp/file.txt"),
        };
        let value = serde_json::to_value(&fs).expect("fs value");
        assert_eq!(value["operation"], json!("write"));
        let restored: FsAuthRequest = serde_json::from_value(value).expect("deserialize fs");
        assert_eq!(restored, fs);
        assert_eq!(
            serde_json::from_value::<FsAuthDecision>(
                serde_json::to_value(FsAuthDecision::Deny {
                    reason: Some("denied".to_string())
                })
                .expect("decision")
            )
            .expect("deserialize decision"),
            FsAuthDecision::Deny {
                reason: Some("denied".to_string())
            }
        );

        assert_eq!(TurnOutcome::default().stop_reason, "");
    }
}
