//! Terminal output delta filtering for ACP `tool_call_update` notifications.
//!
//! ACP adapters stream command output as `tool_call_update` notifications
//! carrying `_meta.terminal_output_delta`. The chat renders tool calls from
//! `tool_call` and the final state updates, never from these chunks, so only
//! the exact chunk-only shape is treated as disposable. The check is
//! fail-open: any state field or unknown field keeps the update.

use serde_json::{Map, Value};

const UPDATE_KEYS: [&str; 3] = ["sessionUpdate", "toolCallId", "_meta"];
const META_KEYS: [&str; 2] = ["terminal_output_delta", "terminal_exit"];
const DELTA_KEYS: [&str; 2] = ["data", "terminal_id"];
const EXIT_KEYS: [&str; 3] = ["exit_code", "signal", "terminal_id"];

fn only_keys(object: &Map<String, Value>, allowed: &[&str]) -> bool {
    object.keys().all(|key| allowed.contains(&key.as_str()))
}

/// Returns `true` only for a chunk carrying purely terminal output metadata.
pub fn is_terminal_output_delta(event: &Value) -> bool {
    let Some(event) = event.as_object() else {
        return false;
    };
    if event.get("sessionUpdate").and_then(Value::as_str) != Some("tool_call_update") {
        return false;
    }
    let Some(tool_call_id) = event.get("toolCallId").and_then(Value::as_str) else {
        return false;
    };
    if tool_call_id.is_empty() {
        return false;
    }
    if !only_keys(event, &UPDATE_KEYS) {
        return false;
    }
    let Some(meta) = event.get("_meta").and_then(Value::as_object) else {
        return false;
    };
    if !only_keys(meta, &META_KEYS) {
        return false;
    }
    let Some(delta) = meta.get("terminal_output_delta").and_then(Value::as_object) else {
        return false;
    };
    if !only_keys(delta, &DELTA_KEYS) {
        return false;
    }
    if !delta.get("data").is_some_and(Value::is_string) {
        return false;
    }
    if let Some(terminal_id) = delta.get("terminal_id") {
        if !terminal_id.is_string() {
            return false;
        }
    }
    if let Some(exit) = meta.get("terminal_exit") {
        let Some(exit) = exit.as_object() else {
            return false;
        };
        if !only_keys(exit, &EXIT_KEYS) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chunk() -> Value {
        json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "exec-1",
            "_meta": {
                "terminal_output_delta": { "data": "line\n", "terminal_id": "exec-1" }
            }
        })
    }

    fn with_key(value: &mut Value, key: &str, field: Value) {
        value
            .as_object_mut()
            .expect("object")
            .insert(key.to_string(), field);
    }

    #[test]
    fn only_chunk_only_terminal_output_updates_are_disposable() {
        let base = chunk();
        assert!(is_terminal_output_delta(&base));
        assert!(is_terminal_output_delta(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "exec-1",
            "_meta": {
                "terminal_output_delta": { "data": "x" },
                "terminal_exit": { "exit_code": 0, "signal": null, "terminal_id": "exec-1" }
            }
        })));
        assert!(is_terminal_output_delta(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "exec-1",
            "_meta": { "terminal_output_delta": { "data": "x" } }
        })));
    }

    #[test]
    fn any_rendered_state_field_keeps_the_update() {
        for (field, value) in [
            ("status", json!("completed")),
            ("rawOutput", json!([])),
            ("content", json!([])),
            ("title", json!("x")),
            ("locations", json!([])),
        ] {
            let mut event = chunk();
            with_key(&mut event, field, value);
            assert!(!is_terminal_output_delta(&event), "{field}");
        }
    }

    #[test]
    fn unknown_fields_keep_the_update() {
        let mut event = chunk();
        with_key(&mut event, "futureState", json!(true));
        assert!(!is_terminal_output_delta(&event));

        let mut meta_unknown = chunk();
        meta_unknown["_meta"]["future_meta"] = json!(true);
        assert!(!is_terminal_output_delta(&meta_unknown));

        let mut delta_unknown = chunk();
        delta_unknown["_meta"]["terminal_output_delta"]["future_delta"] = json!(true);
        assert!(!is_terminal_output_delta(&delta_unknown));

        let mut exit_unknown = chunk();
        exit_unknown["_meta"]["terminal_exit"] = json!({
            "exit_code": 0, "signal": null, "terminal_id": "exec-1", "future_exit": true
        });
        assert!(!is_terminal_output_delta(&exit_unknown));
    }

    #[test]
    fn differently_shaped_values_are_never_terminal_chunks() {
        let base = chunk();
        let invalid = [
            Value::Null,
            json!("tool_call_update"),
            json!([]),
            json!({"sessionUpdate": "tool_call", "toolCallId": "exec-1", "_meta": base["_meta"]}),
            json!({"sessionUpdate": "agent_message_chunk", "toolCallId": "exec-1", "_meta": base["_meta"]}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "", "_meta": base["_meta"]}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": 7, "_meta": base["_meta"]}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1", "_meta": null}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1",
                "_meta": {"terminal_exit": {"exit_code": 0, "signal": null, "terminal_id": "exec-1"}}}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1",
                "_meta": {"terminal_output_delta": "text"}}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1",
                "_meta": {"terminal_output_delta": {"data": 7}}}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1",
                "_meta": {"terminal_output_delta": {"data": "x", "terminal_id": 7}}}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1",
                "_meta": {"terminal_output_delta": {"data": "x"}, "terminal_exit": "done"}}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1", "_meta": {}}),
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "exec-1"}),
        ];
        for value in invalid {
            assert!(!is_terminal_output_delta(&value), "{value}");
        }
    }
}
