//! Subscription limits read straight from the agent CLI's own account
//! endpoints (`claude`, `codex`, `antigravity`, `opencode`).
//!
//! These are account reads (what `/usage` and `/status` show), not model calls,
//! so polling costs no tokens or quota. Background polls reuse a cached value
//! for TTL = 5 minutes; `force` refreshes sooner but still waits at least
//! MIN_GAP = 10 seconds between CLI launches. Each CLI command is bounded by
//! TIMEOUT = 25 seconds.

use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::watch;
use tokio::time::{timeout, Instant};

use crate::acp::launch::LaunchEnv;
use crate::acp::process::{
    build_command, executable_name, spawn_stderr_collector, stderr_snapshot, tail_chars,
};
use crate::models::{AgentLimits, AgentRuntimeConfig, AgentsError, AgentsResult};
use crate::proxy::enforce_agent_proxy;
use crate::repositories::{AgentConfigLookup, ProcessTreeTerminator};

/// Background cache lifetime of a limits snapshot.
pub const TTL: Duration = Duration::from_secs(5 * 60);
/// Minimum gap between actual CLI launches, even when `force` is requested.
pub const MIN_GAP: Duration = Duration::from_secs(10);
/// Timeout of one CLI limits read.
pub const TIMEOUT: Duration = Duration::from_secs(25);

/// Configurable timing of the limits cache (defaults to the public constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LimitsTiming {
    /// Background cache lifetime.
    pub ttl: Duration,
    /// Minimum gap between CLI starts.
    pub min_gap: Duration,
    /// Timeout of one CLI read.
    pub timeout: Duration,
}

impl Default for LimitsTiming {
    fn default() -> Self {
        Self {
            ttl: TTL,
            min_gap: MIN_GAP,
            timeout: TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LimitsProvider {
    Claude,
    Codex,
    Antigravity,
    Opencode,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn effective_acp_command(config: &AgentRuntimeConfig) -> &str {
    if !config.acp_command.trim().is_empty() {
        &config.acp_command
    } else {
        config.preset_acp_command.as_deref().unwrap_or("")
    }
}

fn detect_provider(config: &AgentRuntimeConfig) -> Option<LimitsProvider> {
    let hint = format!("{} {}", config.id, config.command).to_lowercase();
    if hint.contains("claude") {
        return Some(LimitsProvider::Claude);
    }
    if hint.contains("codex") {
        return Some(LimitsProvider::Codex);
    }
    let acp_name = executable_name(effective_acp_command(config));
    let command_name = executable_name(&config.command);
    if command_name == "agy" || acp_name == "agy" {
        return Some(LimitsProvider::Antigravity);
    }
    if command_name == "opencode" || acp_name == "opencode" {
        return Some(LimitsProvider::Opencode);
    }
    None
}

fn parse_digits(text: &str) -> Option<i64> {
    if text.is_empty() || !text.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_iso8601_ms(value: &str) -> Option<i64> {
    let text = value.trim();
    if !text.is_ascii() || text.len() < 20 {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let year = parse_digits(&text[0..4])?;
    let month = parse_digits(&text[5..7])?;
    let day = parse_digits(&text[8..10])?;
    let hour = parse_digits(&text[11..13])?;
    let minute = parse_digits(&text[14..16])?;
    let second = parse_digits(&text[17..19])?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut index = 19;
    let mut millis = 0_i64;
    if index < bytes.len() && (bytes[index] == b'.' || bytes[index] == b',') {
        index += 1;
        let start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if start == index {
            return None;
        }
        let fraction = &text[start..index];
        let mut padded = String::new();
        for character in fraction.chars().take(3) {
            padded.push(character);
        }
        while padded.len() < 3 {
            padded.push('0');
        }
        millis = padded.parse::<i64>().ok()?;
    }
    if index >= bytes.len() {
        return None;
    }
    let offset_seconds = match bytes[index] {
        b'Z' | b'z' => {
            index += 1;
            0
        }
        b'+' | b'-' => {
            let sign = if bytes[index] == b'+' { 1 } else { -1 };
            index += 1;
            if index + 2 > text.len() {
                return None;
            }
            let offset_hour = parse_digits(&text[index..index + 2])?;
            index += 2;
            if index < bytes.len() && bytes[index] == b':' {
                index += 1;
            }
            if index + 2 > text.len() {
                return None;
            }
            let offset_minute = parse_digits(&text[index..index + 2])?;
            index += 2;
            if offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            sign * (offset_hour * 3600 + offset_minute * 60)
        }
        _ => return None,
    };
    if index != bytes.len() {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let total_seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_seconds;
    Some(total_seconds * 1000 + millis)
}

fn reset_from_string(value: Option<&Value>) -> Value {
    let Some(Value::String(text)) = value else {
        return Value::Null;
    };
    if text.is_empty() {
        return Value::Null;
    }
    parse_iso8601_ms(text)
        .filter(|millis| *millis != 0)
        .map(|millis| json!(millis))
        .unwrap_or(Value::Null)
}

fn claude_kind_label(kind: &str) -> String {
    match kind {
        "session" => "5 часов".to_string(),
        "weekly_all" => "Неделя".to_string(),
        "weekly_opus" => "Неделя · Opus".to_string(),
        "weekly_sonnet" => "Неделя · Sonnet".to_string(),
        other => other.to_string(),
    }
}

/// Parses the `get_usage` response payload of Claude Code.
pub fn parse_claude_limits(usage: &Value) -> Result<Vec<Value>, String> {
    let limits = usage
        .get("rate_limits")
        .and_then(|value| value.get("limits"))
        .and_then(Value::as_array);
    if let Some(limits) = limits {
        if !limits.is_empty() {
            let mut windows = Vec::new();
            for limit in limits {
                let Some(percent) = limit.get("percent").and_then(Value::as_f64) else {
                    continue;
                };
                let kind = limit.get("kind").and_then(Value::as_str).unwrap_or("");
                windows.push(json!({
                    "id": kind,
                    "label": claude_kind_label(kind),
                    "percent": percent,
                    "resetsAt": reset_from_string(limit.get("resets_at")),
                }));
            }
            return Ok(windows);
        }
    }
    let mut windows = Vec::new();
    for (key, label) in [("five_hour", "5 часов"), ("seven_day", "Неделя")] {
        let Some(window) = usage
            .get("rate_limits")
            .and_then(|value| value.get(key))
            .filter(|value| value.is_object())
        else {
            continue;
        };
        let Some(utilization) = window.get("utilization").and_then(Value::as_f64) else {
            continue;
        };
        windows.push(json!({
            "id": key,
            "label": label,
            "percent": utilization,
            "resetsAt": reset_from_string(window.get("resets_at")),
        }));
    }
    Ok(windows)
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        value.to_string()
    }
}

fn window_label(minutes: Option<&Value>) -> String {
    let Some(minutes) = minutes
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite())
    else {
        return "Лимит".to_string();
    };
    if minutes == 0.0 {
        return "Лимит".to_string();
    }
    if minutes == 10080.0 {
        return "Неделя".to_string();
    }
    if minutes % 1440.0 == 0.0 {
        return format!("{} дн", format_number(minutes / 1440.0));
    }
    if minutes % 60.0 == 0.0 {
        return format!("{} часов", format_number(minutes / 60.0));
    }
    format!("{} мин", format_number(minutes))
}

/// Parses the `account/rateLimits/read` result of Codex app-server.
pub fn parse_codex_limits(result: &Value) -> Vec<Value> {
    let mut snapshots: Vec<&Value> = result
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .map(|map| {
            map.values()
                .filter(|value| !matches!(value, Value::Null | Value::Bool(false)))
                .collect()
        })
        .unwrap_or_default();
    if snapshots.is_empty() {
        if let Some(value) = result
            .get("rateLimits")
            .filter(|value| !matches!(value, Value::Null | Value::Bool(false)))
        {
            snapshots.push(value);
        }
    }
    let mut windows = Vec::new();
    for snapshot in snapshots {
        if !snapshot.is_object() {
            continue;
        }
        let limit_id = match snapshot.get("limitId") {
            Some(Value::String(text)) => text.as_str(),
            _ => "codex",
        };
        let limit_name = snapshot
            .get("limitName")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        for key in ["primary", "secondary"] {
            let Some(window) = snapshot
                .get(key)
                .filter(|value| !matches!(value, Value::Null | Value::Bool(false)))
            else {
                continue;
            };
            if !window.is_object() {
                continue;
            }
            let Some(used_percent) = window.get("usedPercent").and_then(Value::as_f64) else {
                continue;
            };
            let label = window_label(window.get("windowDurationMins"));
            let label = match limit_name {
                Some(name) => format!("{name} · {label}"),
                None => label,
            };
            let resets_at = window
                .get("resetsAt")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite() && *value != 0.0)
                .map(|value| json!((value * 1000.0) as i64))
                .unwrap_or(Value::Null);
            windows.push(json!({
                "id": format!("{limit_id}:{key}"),
                "label": label,
                "percent": used_percent,
                "resetsAt": resets_at,
            }));
        }
    }
    windows
}

fn antigravity_group(name: &str) -> (String, &'static str) {
    let trimmed = name.trim();
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() == 2
        && words[0].eq_ignore_ascii_case("gemini")
        && words[1].eq_ignore_ascii_case("models")
    {
        return ("Gemini".to_string(), "gemini");
    }
    if words.len() == 4
        && words[0].eq_ignore_ascii_case("claude")
        && words[1].eq_ignore_ascii_case("and")
        && words[2].eq_ignore_ascii_case("gpt")
        && words[3].eq_ignore_ascii_case("models")
    {
        return ("Claude / GPT".to_string(), "claude-gpt");
    }
    (trimmed.to_string(), "other")
}

fn antigravity_window_order(window: Option<&str>) -> i64 {
    match window {
        Some("5h") => 0,
        Some("weekly") => 1,
        _ => 99,
    }
}

fn antigravity_window_label(window: Option<&str>) -> Option<String> {
    match window {
        Some("5h") => Some("5 часов".to_string()),
        Some("weekly") => Some("Неделя".to_string()),
        _ => None,
    }
}

/// Parses Antigravity `/usage --output-format json` output.
pub fn parse_antigravity_usage(payload: &Value) -> Result<Vec<Value>, String> {
    if let Some(status) = payload
        .get("status")
        .filter(|value| !matches!(value, Value::Null | Value::Bool(false)))
    {
        let text = status
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| status.to_string());
        if !text.is_empty() && !text.eq_ignore_ascii_case("SUCCESS") {
            return Err(format!("Antigravity не отдал лимиты ({text})"));
        }
    }
    let groups = payload
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut windows = Vec::new();
    for (group_index, group) in groups.iter().enumerate() {
        let name = group.get("name").and_then(Value::as_str).unwrap_or("");
        let (group_label, model_group) = antigravity_group(name);
        let mut buckets: Vec<&Value> = group
            .get("buckets")
            .and_then(Value::as_array)
            .map(|buckets| buckets.iter().collect())
            .unwrap_or_default();
        buckets.sort_by_key(|bucket| {
            antigravity_window_order(bucket.get("window").and_then(Value::as_str))
        });
        for (bucket_index, bucket) in buckets.iter().enumerate() {
            let Some(remaining) = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
            else {
                continue;
            };
            let window_key = bucket.get("window").and_then(Value::as_str);
            let window_label = antigravity_window_label(window_key)
                .or_else(|| {
                    bucket
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string)
                })
                .or_else(|| {
                    bucket
                        .get("window")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "Лимит".to_string());
            let label = if group_label.is_empty() {
                window_label
            } else {
                format!("{group_label} · {window_label}")
            };
            let id = bucket
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("agy:{group_index}:{bucket_index}"));
            let resets_at = reset_from_string(bucket.get("reset_time"));
            windows.push(json!({
                "id": id,
                "label": label,
                "modelGroup": model_group,
                "percent": (1.0 - remaining) * 100.0,
                "resetsAt": resets_at,
            }));
        }
    }
    Ok(windows)
}

/// Parses OpenCode `/api/experimental/usage/limits` JSON output.
pub fn parse_opencode_usage(payload: &Value) -> Result<Vec<Value>, String> {
    let data = payload.get("data").filter(|value| !value.is_null());
    if data.is_none() {
        return Err("OpenCode не авторизован".to_string());
    }
    let mut windows = Vec::new();
    for (key, label) in [
        ("rolling", "5 часов"),
        ("weekly", "Неделя"),
        ("monthly", "Месяц"),
    ] {
        let Some(meter) = payload
            .pointer(&format!("/data/go/{key}"))
            .filter(|value| value.is_object())
        else {
            continue;
        };
        let Some(percent) = meter
            .get("percent")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
        else {
            continue;
        };
        let resets_at = meter
            .get("resetsAt")
            .filter(|value| value.as_f64().is_some_and(|number| number.is_finite()))
            .cloned()
            .unwrap_or(Value::Null);
        windows.push(json!({
            "id": format!("go:{key}"),
            "label": label,
            "percent": percent,
            "resetsAt": resets_at,
        }));
    }
    if windows.is_empty() {
        return Err("OpenCode не отдал лимиты".to_string());
    }
    Ok(windows)
}

async fn stop_child(
    pid: Option<u32>,
    child: &mut Child,
    terminator: &Arc<dyn ProcessTreeTerminator>,
    already_waited: bool,
) {
    if let Some(pid) = pid {
        let _ = terminator.kill_process_tree(pid).await;
    }
    if !already_waited {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

async fn run_json_command(
    env: &BTreeMap<String, String>,
    command: &str,
    args: &[String],
    timeout_duration: Duration,
    terminator: &Arc<dyn ProcessTreeTerminator>,
) -> Result<Value, String> {
    let mut builder = build_command(command, args, env, Some(&std::env::temp_dir()));
    builder
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = builder
        .spawn()
        .map_err(|error| format!("CLI «{command}» не запустился: {error}"))?;
    let pid = child.id();
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "stdout is not piped".to_string())?;
    let stderr_stream = child
        .stderr
        .take()
        .ok_or_else(|| "stderr is not piped".to_string())?;
    let (stderr_buffer, stderr_task) = spawn_stderr_collector(stderr_stream, 2000);
    let start = Instant::now();
    let read_result = timeout(timeout_duration, async {
        let mut buffer = Vec::new();
        stdout.read_to_end(&mut buffer).await.map(|_| buffer)
    })
    .await;
    let bytes = match read_result {
        Err(_) => {
            stop_child(pid, &mut child, terminator, false).await;
            let _ = stderr_task.await;
            return Err("CLI не ответил вовремя".to_string());
        }
        Ok(Err(error)) => {
            stop_child(pid, &mut child, terminator, false).await;
            let _ = stderr_task.await;
            return Err(format!("CLI ошибка чтения: {error}"));
        }
        Ok(Ok(bytes)) => bytes,
    };
    let remaining = timeout_duration.saturating_sub(start.elapsed());
    let status = match timeout(remaining, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            stop_child(pid, &mut child, terminator, false).await;
            let _ = stderr_task.await;
            return Err(error.to_string());
        }
        Err(_) => {
            stop_child(pid, &mut child, terminator, false).await;
            let _ = stderr_task.await;
            return Err("CLI не ответил вовремя".to_string());
        }
    };
    if let Some(pid) = pid {
        let _ = terminator.kill_process_tree(pid).await;
    }
    let _ = stderr_task.await;
    let stderr = stderr_snapshot(&stderr_buffer);
    if status.code() != Some(0) {
        return Err(format!(
            "CLI завершился ({}). {}",
            status.code().unwrap_or(-1),
            tail_chars(stderr.trim(), 300)
        ));
    }
    let stdout_text = String::from_utf8_lossy(&bytes);
    let trimmed = stdout_text.trim();
    serde_json::from_str::<Value>(trimmed).map_err(|_| {
        let detail = if !stderr.is_empty() {
            stderr.trim()
        } else {
            trimmed
        };
        format!("CLI вернул некорректный JSON. {}", tail_chars(detail, 300))
    })
}

enum RpcLoopError {
    Closed,
    Message(String),
}

async fn write_messages(stdin: &mut ChildStdin, messages: &[Value]) -> Result<(), String> {
    for message in messages {
        let mut line = serde_json::to_string(message).map_err(|error| error.to_string())?;
        line.push('\n');
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|error| error.to_string())?;
    }
    if !messages.is_empty() {
        stdin.flush().await.map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_rpc(
    env: &BTreeMap<String, String>,
    command: &str,
    args: &[String],
    timeout_duration: Duration,
    terminator: &Arc<dyn ProcessTreeTerminator>,
    mut on_message: impl FnMut(Option<&Value>) -> Vec<Value>,
    mut pick: impl FnMut(&Value) -> Result<Option<Value>, String>,
) -> Result<Value, String> {
    let mut builder = build_command(command, args, env, Some(&std::env::temp_dir()));
    builder
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = builder
        .spawn()
        .map_err(|error| format!("CLI «{command}» не запустился: {error}"))?;
    let pid = child.id();
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "stdin is not piped".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "stdout is not piped".to_string())?;
    let stderr_stream = child
        .stderr
        .take()
        .ok_or_else(|| "stderr is not piped".to_string())?;
    let (stderr_buffer, stderr_task) = spawn_stderr_collector(stderr_stream, 2000);
    let initial = on_message(None);
    if let Err(error) = write_messages(&mut stdin, &initial).await {
        stop_child(pid, &mut child, terminator, false).await;
        let _ = stderr_task.await;
        return Err(format!("CLI ошибка записи: {error}"));
    }
    let start = Instant::now();
    let loop_future = async {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) => return Err(RpcLoopError::Closed),
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };
                    let messages = on_message(Some(&message));
                    if let Err(error) = write_messages(&mut stdin, &messages).await {
                        return Err(RpcLoopError::Message(format!("CLI ошибка записи: {error}")));
                    }
                    match pick(&message) {
                        Err(error) => return Err(RpcLoopError::Message(error)),
                        Ok(Some(value)) => return Ok(value),
                        Ok(None) => {}
                    }
                }
                Err(error) => {
                    return Err(RpcLoopError::Message(format!("CLI ошибка чтения: {error}")));
                }
            }
        }
    };
    match timeout(timeout_duration, loop_future).await {
        Err(_) => {
            stop_child(pid, &mut child, terminator, false).await;
            let _ = stderr_task.await;
            Err("CLI не ответил вовремя".to_string())
        }
        Ok(Ok(value)) => {
            stop_child(pid, &mut child, terminator, false).await;
            let _ = stderr_task.await;
            Ok(value)
        }
        Ok(Err(RpcLoopError::Message(message))) => {
            stop_child(pid, &mut child, terminator, false).await;
            let _ = stderr_task.await;
            Err(message)
        }
        Ok(Err(RpcLoopError::Closed)) => {
            let remaining = timeout_duration.saturating_sub(start.elapsed());
            let status = match timeout(remaining, child.wait()).await {
                Ok(Ok(status)) => Some(status),
                _ => {
                    stop_child(pid, &mut child, terminator, false).await;
                    None
                }
            };
            if status.is_some() {
                if let Some(pid) = pid {
                    let _ = terminator.kill_process_tree(pid).await;
                }
            }
            let _ = stderr_task.await;
            let stderr = stderr_snapshot(&stderr_buffer);
            let code = status.and_then(|status| status.code()).unwrap_or(-1);
            Err(format!(
                "CLI завершился ({code}). {}",
                tail_chars(stderr.trim(), 300)
            ))
        }
    }
}

fn provider_command<'a>(config: &'a AgentRuntimeConfig, fallback: &'a str) -> &'a str {
    if config.command.trim().is_empty() {
        fallback
    } else {
        config.command.as_str()
    }
}

async fn claude_limits(
    config: &AgentRuntimeConfig,
    env: &BTreeMap<String, String>,
    timing: &LimitsTiming,
    terminator: &Arc<dyn ProcessTreeTerminator>,
) -> Result<Vec<Value>, String> {
    let command = provider_command(config, "claude");
    let mut args = vec![
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--strict-mcp-config".to_string(),
    ];
    if config.use_proxy {
        if let Some(proxy) = env
            .get("HTTPS_PROXY")
            .map(String::as_str)
            .filter(|value| !value.is_empty())
        {
            args.push("--settings".to_string());
            args.push(json!({"env": enforce_agent_proxy(&BTreeMap::new(), proxy)}).to_string());
        }
    }
    let usage = run_rpc(
        env,
        command,
        &args,
        timing.timeout,
        terminator,
        |message| match message {
            None => vec![json!({
                "type": "control_request",
                "request_id": "init",
                "request": {"subtype": "initialize"}
            })],
            Some(message) => {
                let is_init = message.get("type").and_then(Value::as_str)
                    == Some("control_response")
                    && message
                        .get("response")
                        .and_then(|response| response.get("request_id"))
                        .and_then(Value::as_str)
                        == Some("init");
                if is_init {
                    vec![json!({
                        "type": "control_request",
                        "request_id": "usage",
                        "request": {"subtype": "get_usage", "skip_behaviors": true}
                    })]
                } else {
                    Vec::new()
                }
            }
        },
        |message| {
            if message.get("type").and_then(Value::as_str) != Some("control_response") {
                return Ok(None);
            }
            let Some(response) = message.get("response") else {
                return Ok(None);
            };
            if response.get("request_id").and_then(Value::as_str) != Some("usage") {
                return Ok(None);
            }
            if response.get("subtype").and_then(Value::as_str) == Some("error") {
                return Err(response
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Claude не отдал лимиты")
                    .to_string());
            }
            Ok(Some(
                response
                    .get("response")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            ))
        },
    )
    .await?;
    parse_claude_limits(&usage)
}

async fn codex_limits(
    config: &AgentRuntimeConfig,
    env: &BTreeMap<String, String>,
    timing: &LimitsTiming,
    terminator: &Arc<dyn ProcessTreeTerminator>,
    client_version: &str,
) -> Result<Vec<Value>, String> {
    let command = provider_command(config, "codex");
    let mut args = vec!["app-server".to_string()];
    if config.use_proxy {
        args.extend([
            "-c".to_string(),
            "features.respect_system_proxy=false".to_string(),
            "-c".to_string(),
            "features.system_proxy_fallback=false".to_string(),
        ]);
    }
    let result = run_rpc(
        env,
        command,
        &args,
        timing.timeout,
        terminator,
        |message| match message {
            None => vec![json!({
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {"name": "plangent", "version": client_version},
                    "capabilities": null
                }
            })],
            Some(message) => {
                if message.get("id").and_then(Value::as_i64) == Some(1) {
                    vec![
                        json!({"method": "initialized"}),
                        json!({"id": 2, "method": "account/rateLimits/read"}),
                    ]
                } else {
                    Vec::new()
                }
            }
        },
        |message| {
            if message.get("id").and_then(Value::as_i64) != Some(2) {
                return Ok(None);
            }
            if let Some(error) = message.get("error").filter(|value| !value.is_null()) {
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Codex не отдал лимиты");
                return Err(text.to_string());
            }
            Ok(Some(
                message.get("result").cloned().unwrap_or_else(|| json!({})),
            ))
        },
    )
    .await?;
    Ok(parse_codex_limits(&result))
}

async fn antigravity_limits(
    config: &AgentRuntimeConfig,
    env: &BTreeMap<String, String>,
    timing: &LimitsTiming,
    terminator: &Arc<dyn ProcessTreeTerminator>,
) -> Result<Vec<Value>, String> {
    let command = provider_command(config, "agy");
    let args = vec![
        "-p".to_string(),
        "/usage".to_string(),
        "--output-format".to_string(),
        "json".to_string(),
    ];
    let payload = run_json_command(env, command, &args, timing.timeout, terminator).await?;
    parse_antigravity_usage(&payload)
}

async fn opencode_limits(
    config: &AgentRuntimeConfig,
    env: &BTreeMap<String, String>,
    timing: &LimitsTiming,
    terminator: &Arc<dyn ProcessTreeTerminator>,
) -> Result<Vec<Value>, String> {
    let command = provider_command(config, "opencode");
    let args = vec![
        "api".to_string(),
        "get".to_string(),
        "/api/experimental/usage/limits".to_string(),
    ];
    let payload = run_json_command(env, command, &args, timing.timeout, terminator).await?;
    parse_opencode_usage(&payload)
}

fn normalize_windows(windows: Vec<Value>) -> Vec<Value> {
    windows
        .into_iter()
        .map(|window| {
            let mut window = window;
            if let Some(object) = window.as_object_mut() {
                if let Some(percent) = object.get("percent").and_then(Value::as_f64) {
                    if percent.is_finite() {
                        let rounded = percent.round().clamp(0.0, 100.0) as i64;
                        object.insert("percent".to_string(), json!(rounded));
                    }
                }
            }
            window
        })
        .collect()
}

async fn read_limits(
    config: AgentRuntimeConfig,
    env: LaunchEnv,
    terminator: Arc<dyn ProcessTreeTerminator>,
    timing: LimitsTiming,
    client_version: String,
) -> AgentLimits {
    let agent_id = config.id.clone();
    let at = || now_ms();
    let Some(kind) = detect_provider(&config) else {
        return AgentLimits {
            agent_id,
            at: at(),
            windows: Vec::new(),
            error: Some("Лимиты для этого агента недоступны".to_string()),
        };
    };
    let empty = BTreeMap::new();
    let result: Result<Vec<Value>, String> = async {
        let env_map = env
            .resolve(&config, &empty)
            .await
            .map_err(|error| error.to_string())?;
        match kind {
            LimitsProvider::Claude => claude_limits(&config, &env_map, &timing, &terminator).await,
            LimitsProvider::Codex => {
                codex_limits(&config, &env_map, &timing, &terminator, &client_version).await
            }
            LimitsProvider::Antigravity => {
                antigravity_limits(&config, &env_map, &timing, &terminator).await
            }
            LimitsProvider::Opencode => {
                opencode_limits(&config, &env_map, &timing, &terminator).await
            }
        }
    }
    .await;
    match result {
        Ok(windows) => AgentLimits {
            agent_id,
            at: at(),
            windows: normalize_windows(windows),
            error: None,
        },
        Err(error) => AgentLimits {
            agent_id,
            at: at(),
            windows: Vec::new(),
            error: Some(error),
        },
    }
}

fn cache_hit(age: Duration, force: bool, timing: &LimitsTiming) -> bool {
    age < timing.min_gap || (!force && age < timing.ttl)
}

struct CacheSlot {
    created: Instant,
    value: watch::Receiver<Option<AgentLimits>>,
}

struct LimitsInner {
    configs: Arc<dyn AgentConfigLookup>,
    env: LaunchEnv,
    terminator: Arc<dyn ProcessTreeTerminator>,
    timing: LimitsTiming,
    cache: Mutex<HashMap<String, CacheSlot>>,
}

enum CacheLookup {
    Hit(watch::Receiver<Option<AgentLimits>>),
    Miss(watch::Receiver<Option<AgentLimits>>),
}

/// Service reading and caching subscription limits of agents.
#[derive(Clone)]
pub struct LimitsService {
    inner: Arc<LimitsInner>,
}

async fn await_limits(
    receiver: &mut watch::Receiver<Option<AgentLimits>>,
) -> AgentsResult<AgentLimits> {
    loop {
        let current = receiver.borrow_and_update().clone();
        if let Some(value) = current {
            return Ok(value);
        }
        if receiver.changed().await.is_err() {
            return Err(AgentsError::internal("Чтение лимитов было прервано"));
        }
    }
}

impl LimitsService {
    /// Creates a limits service with the production timing constants.
    pub fn new(
        configs: Arc<dyn AgentConfigLookup>,
        env: LaunchEnv,
        terminator: Arc<dyn ProcessTreeTerminator>,
    ) -> Self {
        Self::with_timing(configs, env, terminator, LimitsTiming::default())
    }

    /// Creates a limits service with custom cache/timeout timings (used by
    /// tests).
    pub fn with_timing(
        configs: Arc<dyn AgentConfigLookup>,
        env: LaunchEnv,
        terminator: Arc<dyn ProcessTreeTerminator>,
        timing: LimitsTiming,
    ) -> Self {
        Self {
            inner: Arc::new(LimitsInner {
                configs,
                env,
                terminator,
                timing,
                cache: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Reads subscription limits of an agent, reusing the cached snapshot
    /// while it is younger than MIN_GAP or (when `force` is false) TTL.
    pub async fn agent_limits(
        &self,
        agent_id: &str,
        force: bool,
        client_version: &str,
    ) -> AgentsResult<AgentLimits> {
        let config = self
            .inner
            .configs
            .get_agent_config(agent_id)?
            .ok_or_else(|| AgentsError::not_found("Агент не найден"))?;
        let inner = self.inner.clone();
        let config_for_read = config.clone();
        let client_version = client_version.to_string();
        let lookup = {
            let mut cache = self.inner.cache.lock().expect("limits cache mutex");
            let hit = cache
                .get(agent_id)
                .filter(|slot| cache_hit(slot.created.elapsed(), force, &self.inner.timing))
                .map(|slot| slot.value.clone());
            if let Some(receiver) = hit {
                CacheLookup::Hit(receiver)
            } else {
                let (sender, receiver) = watch::channel(None);
                cache.insert(
                    agent_id.to_string(),
                    CacheSlot {
                        created: Instant::now(),
                        value: receiver.clone(),
                    },
                );
                tokio::spawn(async move {
                    let result = read_limits(
                        config_for_read,
                        inner.env.clone(),
                        Arc::clone(&inner.terminator),
                        inner.timing,
                        client_version,
                    )
                    .await;
                    let _ = sender.send(Some(result));
                });
                CacheLookup::Miss(receiver)
            }
        };
        match lookup {
            CacheLookup::Hit(mut receiver) => await_limits(&mut receiver).await,
            CacheLookup::Miss(mut receiver) => await_limits(&mut receiver).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_timing_constants_match_the_contract() {
        let timing = LimitsTiming::default();
        assert_eq!(timing.ttl, Duration::from_secs(300));
        assert_eq!(timing.min_gap, Duration::from_secs(10));
        assert_eq!(timing.timeout, Duration::from_secs(25));
        assert_eq!(TTL, Duration::from_secs(5 * 60));
        assert_eq!(MIN_GAP, Duration::from_secs(10));
        assert_eq!(TIMEOUT, Duration::from_secs(25));
    }

    #[test]
    fn cache_respects_min_gap_ttl_and_force() {
        let timing = LimitsTiming::default();
        assert!(cache_hit(Duration::from_secs(0), false, &timing));
        assert!(cache_hit(Duration::from_secs(9), true, &timing));
        assert!(!cache_hit(Duration::from_secs(10), true, &timing));
        assert!(cache_hit(Duration::from_secs(10), false, &timing));
        assert!(cache_hit(Duration::from_secs(299), false, &timing));
        assert!(!cache_hit(Duration::from_secs(300), false, &timing));
        assert!(!cache_hit(Duration::from_secs(300), true, &timing));
    }

    #[test]
    fn parses_claude_limits_in_both_response_shapes() {
        let modern = json!({
            "rate_limits": {
                "limits": [
                    {"kind": "session", "percent": 25, "resets_at": "2026-12-04T15:34:10Z"},
                    {"kind": "weekly_opus", "percent": 42.5, "resets_at": "1970-01-01T00:00:00Z"},
                    {"kind": "unknown_kind", "percent": null, "resets_at": null},
                    {"kind": "weekly_sonnet", "percent": 0, "resets_at": null}
                ]
            }
        });
        let windows = parse_claude_limits(&modern).expect("claude limits");
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0]["id"], json!("session"));
        assert_eq!(windows[0]["label"], json!("5 часов"));
        assert_eq!(windows[0]["percent"].as_f64(), Some(25.0));
        assert_eq!(windows[0]["resetsAt"], json!(1_796_398_450_000_i64));
        assert_eq!(windows[1]["label"], json!("Неделя · Opus"));
        assert_eq!(windows[1]["resetsAt"], Value::Null);
        assert_eq!(windows[2]["label"], json!("Неделя · Sonnet"));
        assert_eq!(windows[2]["percent"].as_f64(), Some(0.0));

        let legacy = json!({
            "rate_limits": {
                "five_hour": {"utilization": 12, "resets_at": "2026-12-04T15:34:10Z"},
                "seven_day": {"utilization": 34, "resets_at": null},
                "limits": []
            }
        });
        let windows = parse_claude_limits(&legacy).expect("legacy limits");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0]["id"], json!("five_hour"));
        assert_eq!(windows[0]["label"], json!("5 часов"));
        assert_eq!(windows[1]["id"], json!("seven_day"));
        assert_eq!(windows[1]["resetsAt"], Value::Null);
    }

    #[test]
    fn parses_codex_rate_limit_snapshots_and_windows() {
        let result = json!({
            "rateLimitsByLimitId": {
                "codex": {
                    "limitId": "codex",
                    "limitName": "Codex",
                    "primary": {"usedPercent": 11.4, "windowDurationMins": 300, "resetsAt": 1797512482},
                    "secondary": null
                },
                "other": {
                    "primary": {"usedPercent": 100, "windowDurationMins": 10080, "resetsAt": 0},
                    "secondary": {"usedPercent": 5, "windowDurationMins": 2880, "resetsAt": null}
                }
            }
        });
        let windows = parse_codex_limits(&result);
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0]["id"], json!("codex:primary"));
        assert_eq!(windows[0]["label"], json!("Codex · 5 часов"));
        assert_eq!(windows[0]["percent"].as_f64(), Some(11.4));
        assert_eq!(windows[0]["resetsAt"], json!(1_797_512_482_000_i64));
        assert_eq!(windows[1]["id"], json!("codex:primary"));
        assert_eq!(windows[1]["label"], json!("Неделя"));
        assert_eq!(windows[1]["resetsAt"], Value::Null);
        assert_eq!(windows[2]["id"], json!("codex:secondary"));
        assert_eq!(windows[2]["label"], json!("2 дн"));
        assert_eq!(windows[2]["percent"].as_f64(), Some(5.0));

        let fallback =
            json!({"rateLimits": {"primary": {"usedPercent": 1, "windowDurationMins": null}}});
        let windows = parse_codex_limits(&fallback);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["id"], json!("codex:primary"));
        assert_eq!(windows[0]["label"], json!("Лимит"));
        assert_eq!(windows[0]["resetsAt"], Value::Null);
    }

    #[test]
    fn parses_antigravity_usage_groups_order_and_errors() {
        let windows = parse_antigravity_usage(&json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.68, "reset_time": "2026-12-08T10:27:07Z"},
                                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.96, "reset_time": "2026-12-04T15:34:10Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1, "reset_time": "1970-01-01T00:00:00Z"},
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": 0.75, "reset_time": "2026-12-04T16:00:00Z"}
                            ]
                        }
                    ]
                }
            }
        }))
        .expect("antigravity limits");
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0]["id"], json!("gemini-5h"));
        assert_eq!(windows[0]["label"], json!("Gemini · 5 часов"));
        assert_eq!(windows[0]["modelGroup"], json!("gemini"));
        assert_eq!(windows[0]["percent"].as_f64().map(f64::round), Some(4.0));
        assert_eq!(windows[0]["resetsAt"], json!(1_796_398_450_000_i64));
        assert_eq!(windows[1]["id"], json!("gemini-weekly"));
        assert_eq!(windows[1]["label"], json!("Gemini · Неделя"));
        assert_eq!(windows[1]["percent"].as_f64().map(f64::round), Some(32.0));
        assert_eq!(windows[2]["id"], json!("3p-5h"));
        assert_eq!(windows[2]["label"], json!("Claude / GPT · 5 часов"));
        assert_eq!(windows[2]["modelGroup"], json!("claude-gpt"));
        assert_eq!(windows[2]["percent"].as_f64().map(f64::round), Some(25.0));
        assert_eq!(windows[3]["id"], json!("3p-weekly"));
        assert_eq!(windows[3]["label"], json!("Claude / GPT · Неделя"));
        assert_eq!(windows[3]["resetsAt"], Value::Null);
        let error = parse_antigravity_usage(&json!({"status": "ERROR"})).expect_err("status");
        assert!(error.contains("ERROR"));

        let fallback = parse_antigravity_usage(&json!({
            "command": {"data": {"groups": [{"name": "", "buckets": [
                {"window": "other", "name": "Custom", "remaining_fraction": 0.5, "reset_time": "2026-12-04T16:00:00+03:00"}
            ]}]}}
        }))
        .expect("fallback");
        assert_eq!(fallback[0]["id"], json!("agy:0:0"));
        assert_eq!(fallback[0]["label"], json!("Custom"));
        assert_eq!(fallback[0]["modelGroup"], json!("other"));
        assert_eq!(fallback[0]["resetsAt"], json!(1_796_389_200_000_i64));
    }

    #[test]
    fn parses_opencode_go_usage_meters_and_errors() {
        let windows = parse_opencode_usage(&json!({
            "location": {"directory": "/repo"},
            "data": {
                "workspace": {"id": "org_1", "name": "dev@example.com"},
                "go": {
                    "rolling": {"percent": 11.4, "limited": false, "resetsAt": 1797512482000_i64},
                    "weekly": {"percent": 100, "limited": true, "resetsAt": 1797811200000_i64},
                    "monthly": {"percent": 4, "limited": false, "resetsAt": 1800080426000_i64}
                },
                "budgets": []
            }
        }))
        .expect("opencode limits");
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0]["id"], json!("go:rolling"));
        assert_eq!(windows[0]["label"], json!("5 часов"));
        assert_eq!(windows[0]["percent"].as_f64().map(f64::round), Some(11.0));
        assert_eq!(windows[0]["resetsAt"], json!(1_797_512_482_000_i64));
        assert_eq!(windows[1]["label"], json!("Неделя"));
        assert_eq!(windows[1]["percent"].as_f64(), Some(100.0));
        assert_eq!(windows[2]["label"], json!("Месяц"));
        assert_eq!(windows[2]["resetsAt"], json!(1_800_080_426_000_i64));

        let error = parse_opencode_usage(&json!({"location": {}, "data": null})).expect_err("data");
        assert!(error.contains("не авторизован"));
        let error = parse_opencode_usage(&json!({"data": {"workspace": {}, "budgets": []}}))
            .expect_err("windows");
        assert!(error.contains("не отдал лимиты"));
    }

    #[test]
    fn iso8601_parser_handles_offsets_fractions_and_invalid_values() {
        assert_eq!(
            parse_iso8601_ms("2026-12-04T15:34:10Z"),
            Some(1_796_398_450_000)
        );
        assert_eq!(
            parse_iso8601_ms("2026-12-04T15:34:10.123Z"),
            Some(1_796_398_450_123)
        );
        assert_eq!(
            parse_iso8601_ms("2026-12-04T16:00:00+03:00"),
            Some(1_796_389_200_000)
        );
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601_ms("not-a-date"), None);
        assert_eq!(parse_iso8601_ms("2026-02-30T00:00:00Z"), None);
    }

    #[test]
    fn normalizes_percentages_by_rounding_and_clamping() {
        let windows = normalize_windows(vec![
            json!({"id": "a", "percent": 11.6, "extra": true}),
            json!({"id": "b", "percent": 100.4}),
            json!({"id": "c", "percent": -3.2}),
        ]);
        assert_eq!(windows[0]["percent"], json!(12));
        assert_eq!(windows[0]["extra"], json!(true));
        assert_eq!(windows[1]["percent"], json!(100));
        assert_eq!(windows[2]["percent"], json!(0));
    }
}
