//! NDJSON framing and JSON-RPC 2.0 messages of the ACP transport.
//!
//! Protocol payloads stay `serde_json::Value` on purpose: unknown fields of
//! newer adapters (tool-call metadata, session options, custom requests) are
//! preserved end to end instead of being dropped by narrow structs.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::models::{AgentsError, AgentsResult};

/// ACP protocol version advertised in `initialize`.
pub const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC method names used by the ACP client.
pub mod methods {
    pub const INITIALIZE: &str = "initialize";
    pub const SESSION_NEW: &str = "session/new";
    pub const SESSION_LOAD: &str = "session/load";
    pub const SESSION_PROMPT: &str = "session/prompt";
    pub const SESSION_CANCEL: &str = "session/cancel";
    pub const SESSION_CLOSE: &str = "session/close";
    pub const SESSION_SET_MODEL: &str = "session/set_model";
    pub const SESSION_SET_MODE: &str = "session/set_mode";
    pub const SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";
    pub const SESSION_UPDATE: &str = "session/update";
    pub const SESSION_REQUEST_PERMISSION: &str = "session/request_permission";
    pub const FS_READ_TEXT_FILE: &str = "fs/read_text_file";
    pub const FS_WRITE_TEXT_FILE: &str = "fs/write_text_file";
    pub const CODEX_HOOKS_LIST: &str = "_codex/hooks/list";
    pub const CODEX_HOOKS_TRUST: &str = "_codex/hooks/trust";
}

/// Error object of a JSON-RPC error response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    /// JSON-RPC error code.
    pub code: i64,
    /// Human-readable message.
    pub message: String,
    /// Optional structured error data, preserved verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// Maps a JSON-RPC error to the domain ACP error.
    pub fn into_agents_error(self) -> AgentsError {
        if self.message.is_empty() {
            AgentsError::acp(format!("JSON-RPC error {}", self.code))
        } else {
            AgentsError::acp(self.message)
        }
    }
}

/// Classified incoming JSON-RPC 2.0 message.
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingMessage {
    /// Adapter-initiated request expecting a response.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// One-way adapter notification.
    Notification { method: String, params: Value },
    /// Successful response to a client request.
    Response { id: Value, result: Value },
    /// Error response to a client request.
    Error { id: Value, error: RpcError },
}

/// Builds a JSON-RPC 2.0 request value.
pub fn request_value(id: Value, method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
}

/// Builds a JSON-RPC 2.0 notification value.
pub fn notification_value(method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
}

/// Builds a JSON-RPC 2.0 success response value.
pub fn response_value(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Builds a JSON-RPC 2.0 error response value.
pub fn error_response_value(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({"code": code, "message": message});
    if let Some(data) = data {
        error["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

/// Serializes a message as one compact NDJSON line including the trailing
/// newline.
pub fn encode_line(value: &Value) -> AgentsResult<String> {
    let mut line = serde_json::to_string(value)
        .map_err(|error| AgentsError::internal(format!("JSON-RPC encode failed: {error}")))?;
    line.push('\n');
    Ok(line)
}

/// Parses one NDJSON line; empty or whitespace-only lines are skipped.
pub fn decode_ndjson_line(line: &[u8]) -> AgentsResult<Option<Value>> {
    let text = std::str::from_utf8(line)
        .map_err(|error| AgentsError::acp(format!("Invalid UTF-8 in ACP message: {error}")))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: Value = serde_json::from_str(trimmed)
        .map_err(|error| AgentsError::acp(format!("Invalid ACP JSON: {error}")))?;
    Ok(Some(value))
}

/// Buffers arbitrary byte chunks and yields complete NDJSON values.
#[derive(Debug, Default)]
pub struct NdjsonDecoder {
    buffer: Vec<u8>,
}

impl NdjsonDecoder {
    /// Creates an empty decoder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a chunk and returns every completed JSON message in order.
    pub fn push(&mut self, chunk: &[u8]) -> AgentsResult<Vec<Value>> {
        self.buffer.extend_from_slice(chunk);
        let mut messages = Vec::new();
        while let Some(index) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=index).collect();
            if let Some(value) = decode_ndjson_line(&line)? {
                messages.push(value);
            }
        }
        Ok(messages)
    }

    /// Remaining undecoded bytes (used in tests/diagnostics).
    pub fn buffered(&self) -> &[u8] {
        &self.buffer
    }
}

/// Classifies an incoming JSON-RPC 2.0 message.
pub fn parse_message(value: &Value) -> AgentsResult<IncomingMessage> {
    let object = value
        .as_object()
        .ok_or_else(|| AgentsError::acp("ACP message must be a JSON object"))?;
    match object.get("jsonrpc") {
        Some(Value::String(version)) if version == "2.0" => {}
        Some(_) => {
            return Err(AgentsError::acp(
                "Unsupported ACP JSON-RPC version (expected 2.0)",
            ))
        }
        None => return Err(AgentsError::acp("ACP message has no jsonrpc version")),
    }
    if let Some(method_value) = object.get("method") {
        let method = method_value
            .as_str()
            .ok_or_else(|| AgentsError::acp("ACP method must be a string"))?
            .to_string();
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        if let Some(id) = object.get("id") {
            return Ok(IncomingMessage::Request {
                id: id.clone(),
                method,
                params,
            });
        }
        return Ok(IncomingMessage::Notification { method, params });
    }
    let id = object
        .get("id")
        .cloned()
        .ok_or_else(|| AgentsError::acp("ACP response has no id"))?;
    if let Some(error) = object.get("error").filter(|value| !value.is_null()) {
        let error: RpcError = serde_json::from_value(error.clone())
            .map_err(|parse| AgentsError::acp(format!("Invalid ACP error object: {parse}")))?;
        return Ok(IncomingMessage::Error { id, error });
    }
    let result = object.get("result").cloned().unwrap_or(Value::Null);
    Ok(IncomingMessage::Response { id, result })
}

/// Parameters of the `initialize` request. Filesystem capabilities are
/// advertised only when corresponding callbacks are supplied.
pub fn initialize_params(version: &str, read_fs: bool, write_fs: bool) -> Value {
    let capabilities = if read_fs || write_fs {
        json!({
            "fs": {
                "readTextFile": read_fs,
                "writeTextFile": write_fs,
            }
        })
    } else {
        json!({})
    };
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientInfo": {"name": "Plangent", "version": version},
        "clientCapabilities": capabilities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndjson_encoder_and_decoder_handle_partial_crlf_and_multiple_messages() {
        let first = json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}});
        let encoded = encode_line(&first).expect("encode");
        assert!(encoded.ends_with('\n'));
        assert!(!encoded[..encoded.len() - 1].contains('\n'));

        let mut decoder = NdjsonDecoder::new();
        let second =
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s"}});
        let line1 = encode_line(&first).expect("line1");
        let line2 = format!(
            "{}\r\n",
            serde_json::to_string(&second).expect("second json")
        );
        let raw = format!("{line1}{line2}");
        let split = line1.len() + line2.len() / 2;
        let mut values = decoder.push(&raw.as_bytes()[..split]).expect("first chunk");
        // The second line is only partially buffered.
        assert_eq!(values.len(), 1);
        assert_eq!(values.remove(0), first);
        assert!(!decoder.buffered().is_empty());
        let mut rest = decoder
            .push(&raw.as_bytes()[split..])
            .expect("second chunk");
        assert_eq!(rest.remove(0), second);
        assert!(rest.is_empty());
        assert!(decoder.buffered().is_empty());
        let mut blank = NdjsonDecoder::new();
        let with_blank = format!("{line1}\r\n\n{line2}");
        let values = blank.push(with_blank.as_bytes()).expect("blank lines");
        assert_eq!(values, vec![first, second]);

        let error = decode_ndjson_line(b"{not json}\n").expect_err("invalid json");
        assert!(matches!(error, AgentsError::Acp { .. }));
        assert_eq!(decode_ndjson_line(b" \r\n").expect("empty"), None);
    }

    #[test]
    fn all_client_methods_round_trip_as_json_rpc_and_preserve_unknown_fields() {
        let requests = [
            (
                methods::INITIALIZE,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientInfo": {"name": "Plangent", "version": "1.2.3"},
                    "clientCapabilities": {},
                    "unknownField": {"kept": true}
                }),
            ),
            (
                methods::SESSION_NEW,
                json!({"cwd": "/tmp", "mcpServers": [], "_meta": {"custom": 1}}),
            ),
            (
                methods::SESSION_LOAD,
                json!({"sessionId": "s-1", "cwd": "/tmp", "mcpServers": [], "future": [1, 2]}),
            ),
            (
                methods::SESSION_PROMPT,
                json!({
                    "sessionId": "s-1",
                    "prompt": [{"type": "text", "text": "hi", "_extra": "x"}],
                    "mystery": true
                }),
            ),
            (
                methods::SESSION_CLOSE,
                json!({"sessionId": "s-1", "extra": "close"}),
            ),
            (
                methods::SESSION_SET_MODEL,
                json!({"sessionId": "s-1", "modelId": "gpt-5", "extra": 1}),
            ),
            (
                methods::SESSION_SET_MODE,
                json!({"sessionId": "s-1", "modeId": "plan", "extra": 1}),
            ),
            (
                methods::SESSION_SET_CONFIG_OPTION,
                json!({"sessionId": "s-1", "configId": "thought", "value": "high", "unknown": true}),
            ),
            (
                methods::CODEX_HOOKS_LIST,
                json!({"cwd": "/tmp", "unknown": "kept"}),
            ),
            (
                methods::CODEX_HOOKS_TRUST,
                json!({"cwd": "/tmp", "hooks": [{"key": "k", "currentHash": "h", "extra": 1}], "unknown": "kept"}),
            ),
        ];
        for (method, params) in requests {
            let message = request_value(Value::from(1), method, params.clone());
            let line = encode_line(&message).expect("encode request");
            let decoded = decode_ndjson_line(line.as_bytes())
                .expect("decode")
                .expect("some");
            assert_eq!(decoded["jsonrpc"], "2.0");
            match parse_message(&decoded).expect("parse request") {
                IncomingMessage::Request {
                    id,
                    method: parsed,
                    params: parsed_params,
                } => {
                    assert_eq!(id, json!(1));
                    assert_eq!(parsed, method);
                    assert_eq!(parsed_params, params);
                }
                other => panic!("unexpected {other:?}"),
            }
        }

        let cancel = notification_value(
            methods::SESSION_CANCEL,
            json!({"sessionId": "s-1", "extra": true}),
        );
        assert!(cancel.get("id").is_none());
        let decoded = decode_ndjson_line(encode_line(&cancel).expect("cancel").as_bytes())
            .expect("decode cancel")
            .expect("some");
        assert_eq!(
            parse_message(&decoded).expect("parse cancel"),
            IncomingMessage::Notification {
                method: methods::SESSION_CANCEL.to_string(),
                params: json!({"sessionId": "s-1", "extra": true}),
            }
        );
    }

    #[test]
    fn incoming_updates_permissions_and_fs_requests_preserve_unknown_fields() {
        let notification = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s-1",
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "t-1",
                    "status": "in_progress",
                    "unknownFutureField": {"nested": [1, 2, 3]},
                    "_meta": {"terminal_output_delta": {"data": "x"}}
                }
            }
        });
        match parse_message(&notification).expect("update") {
            IncomingMessage::Notification { method, params } => {
                assert_eq!(method, "session/update");
                assert_eq!(
                    params["update"]["unknownFutureField"]["nested"],
                    json!([1, 2, 3])
                );
                assert_eq!(
                    params["update"]["_meta"]["terminal_output_delta"]["data"],
                    json!("x")
                );
            }
            other => panic!("unexpected {other:?}"),
        }

        let requests = [
            (
                methods::SESSION_REQUEST_PERMISSION,
                json!({
                    "sessionId": "s-1",
                    "toolCall": {"toolCallId": "t", "title": "run", "kind": "execute", "rawInput": {"command": "npm test"}},
                    "options": [{"optionId": "yes", "name": "Yes", "kind": "allow_once"}],
                    "unknown": {"keep": true}
                }),
            ),
            (
                methods::FS_READ_TEXT_FILE,
                json!({"sessionId": "s-1", "path": "/tmp/a.txt", "line": 2, "limit": 10, "unknown": 1}),
            ),
            (
                methods::FS_WRITE_TEXT_FILE,
                json!({"sessionId": "s-1", "path": "/tmp/a.txt", "content": "hello", "unknown": 2}),
            ),
        ];
        for (index, (method, params)) in requests.into_iter().enumerate() {
            let message = request_value(json!(format!("req-{index}")), method, params.clone());
            match parse_message(&message).expect("request") {
                IncomingMessage::Request {
                    id,
                    method: parsed,
                    params: parsed_params,
                } => {
                    assert_eq!(id, json!(format!("req-{index}")));
                    assert_eq!(parsed, method);
                    assert_eq!(parsed_params, params);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn responses_and_errors_map_to_domain_errors() {
        let response = response_value(json!(7), json!({"sessionId": "s-1", "extra": "kept"}));
        assert_eq!(
            parse_message(&response).expect("response"),
            IncomingMessage::Response {
                id: json!(7),
                result: json!({"sessionId": "s-1", "extra": "kept"}),
            }
        );

        let error = error_response_value(
            json!("a"),
            -32000,
            "Failed new session",
            Some(json!({"detail": "kept"})),
        );
        match parse_message(&error).expect("error") {
            IncomingMessage::Error { id, error } => {
                assert_eq!(id, json!("a"));
                assert_eq!(error.code, -32000);
                assert_eq!(error.data, Some(json!({"detail": "kept"})));
                let mapped = error.into_agents_error();
                assert_eq!(mapped.code(), "acp");
                assert_eq!(mapped.to_string(), "Failed new session");
            }
            other => panic!("unexpected {other:?}"),
        }

        assert!(parse_message(&json!({"jsonrpc": "1.0", "method": "x"})).is_err());
        assert!(parse_message(&json!({"jsonrpc": "2.0"})).is_err());
        assert!(parse_message(&json!("not-an-object")).is_err());
    }

    #[test]
    fn initialize_advertises_fs_capabilities_only_when_supplied() {
        let plain = initialize_params("2.0.0", false, false);
        assert_eq!(plain["clientCapabilities"], json!({}));
        assert_eq!(plain["clientInfo"]["name"], json!("Plangent"));
        assert_eq!(plain["clientInfo"]["version"], json!("2.0.0"));
        assert_eq!(plain["protocolVersion"], json!(PROTOCOL_VERSION));

        let read_only = initialize_params("2.0.0", true, false);
        assert_eq!(
            read_only["clientCapabilities"]["fs"],
            json!({"readTextFile": true, "writeTextFile": false})
        );
        let both = initialize_params("2.0.0", true, true);
        assert_eq!(
            both["clientCapabilities"]["fs"],
            json!({"readTextFile": true, "writeTextFile": true})
        );
    }
}
