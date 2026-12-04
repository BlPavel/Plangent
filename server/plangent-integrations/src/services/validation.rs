//! Business rules for service URLs, authentication settings and diagnostics.
//!
//! Ported one-to-one from `server/infrastructure/http-client/config.ts`,
//! `validateAuthConfig` in `server/core/integrations/index.ts` and `redact` in
//! `server/infrastructure/http-client/integration-client.ts`. The layer knows
//! nothing about the database or the network.

use std::collections::HashSet;

use serde_json::{Map, Value};
use url::Url;

use crate::models::{
    AuthConfig, AuthStrategy, IntegrationError, IntegrationsResult, NormalizedBaseUrl,
};

const SECRET_FIELDS_MESSAGE: &str = "Secrets must be set through the password endpoint";
const AUTO_STRATEGIES_MESSAGE: &str = "auto requires an ordered list of basic/form strategies";
const TOKEN_PREFIX_MESSAGE: &str =
    "Token prefix must be empty or an authentication scheme followed by a space";

pub(crate) fn validation(message: impl Into<String>) -> IntegrationError {
    IntegrationError::Validation {
        message: message.into(),
    }
}

/// Whitespace trimmed by JavaScript `String.prototype.trim` (differs from the
/// Unicode `White_Space` set: includes BOM, excludes NEL).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

/// Mirrors `object()`: rejects null, arrays and primitives.
pub(crate) fn object(value: &Value) -> IntegrationsResult<&Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| validation("Expected an object"))
}

/// Mirrors `text()`: requires a non-empty (after JS trim) string.
pub(crate) fn text(value: &Value, field: &str) -> IntegrationsResult<String> {
    match value {
        Value::String(raw) => {
            let trimmed = js_trim(raw);
            if trimmed.is_empty() {
                Err(validation(format!("{field} is required")))
            } else {
                Ok(trimmed.to_string())
            }
        }
        _ => Err(validation(format!("{field} is required"))),
    }
}

/// Mirrors `data[key] ?? fallback`: an absent or `null` field falls back;
/// any other value (including `false`, `0` and `""`) is kept.
pub(crate) fn nullish_field(data: &Map<String, Value>, key: &str, fallback: Value) -> Value {
    match data.get(key) {
        Some(value) if !value.is_null() => value.clone(),
        _ => fallback,
    }
}

/// Mirrors `data[key] === undefined ? fallback : data[key]`: only an absent
/// field falls back; an explicit `null` is preserved (it clears the value).
pub(crate) fn defined_field(data: &Map<String, Value>, key: &str, fallback: Value) -> Value {
    data.get(key).cloned().unwrap_or(fallback)
}

/// Mirrors `required()`: a missing entity is a 404 with the message the
/// client error dictionary matches (`/^Not found$/`).
pub(crate) fn required<T>(value: Option<T>) -> IntegrationsResult<T> {
    value.ok_or_else(|| IntegrationError::NotFound {
        message: "Not found".into(),
    })
}

/// Normalizes a service URL to its HTTP(S) origin.
pub fn normalize_base_url(value: &Value) -> IntegrationsResult<NormalizedBaseUrl> {
    let trimmed = text(value, "base_url")?;
    let url = Url::parse(&trimmed).map_err(|_| validation("Invalid service URL"))?;
    if (url.scheme() != "http" && url.scheme() != "https")
        || !url.username().is_empty()
        || url.password().is_some_and(|password| !password.is_empty())
    {
        return Err(validation("Use an HTTP(S) service URL without credentials"));
    }
    let origin = url.origin().ascii_serialization();
    // `normalized` compares the raw (untrimmed) input against the origin.
    let raw = value.as_str().unwrap_or_default();
    Ok(NormalizedBaseUrl {
        normalized: raw != origin,
        base_url: origin,
    })
}

/// Validates and normalizes a path relative to the service root.
pub fn relative_path(value: &Value) -> IntegrationsResult<String> {
    let trimmed = text(value, "relative path")?;
    clean_relative(&trimmed)
}

fn clean_relative(path: &str) -> IntegrationsResult<String> {
    if has_scheme(path)
        || path.starts_with("//")
        || path.contains(['\\', '\r', '\n', '#'])
        || has_traversal(path)
    {
        return Err(validation("Paths must be relative to the service root"));
    }
    Ok(if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    })
}

/// `^[a-z][a-z0-9+.-]*:` (case-insensitive).
fn has_scheme(path: &str) -> bool {
    let mut chars = path.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    for c in chars {
        if c == ':' {
            return true;
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return false;
        }
    }
    false
}

/// `(^|/)\.\.(/|$)` on the part before the first `?`.
fn has_traversal(path: &str) -> bool {
    path.split('?')
        .next()
        .unwrap_or(path)
        .split('/')
        .any(|segment| segment == "..")
}

/// Resolves a relative path against a service origin, staying on that origin.
pub fn request_url(base: &str, path: &str) -> IntegrationsResult<String> {
    let relative = relative_path(&Value::String(path.to_string()))?;
    let base_url = Url::parse(base).map_err(|_| validation("Invalid service URL"))?;
    let url = base_url
        .join(&relative)
        .map_err(|_| validation("Invalid service URL"))?;
    if url.origin().ascii_serialization() != base {
        return Err(validation("Request must stay on the service origin"));
    }
    Ok(url.to_string())
}

/// Validates authentication settings for a login strategy.
pub fn validate_auth_config(
    strategy: AuthStrategy,
    value: &Value,
) -> IntegrationsResult<AuthConfig> {
    let config = object(value)?;

    const ALLOWED: [&str; 15] = [
        "check_path",
        "user_path",
        "expect_json",
        "timeout_ms",
        "login_path",
        "username_field",
        "password_field",
        "fields",
        "headers",
        "strategies",
        "invalid_password",
        "invalid_session",
        "token_header",
        "token_prefix",
        "check_details",
    ];
    for key in config.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return Err(validation(format!("Unknown auth setting: {key}")));
        }
    }

    relative_path(config.get("check_path").unwrap_or(&Value::Null))?;

    if let Some(details) = config.get("check_details") {
        validate_check_details(details)?;
    }

    if strategy == AuthStrategy::Token {
        validate_token_header(config.get("token_header"))?;
        if let Some(prefix) = config.get("token_prefix") {
            validate_token_prefix(prefix)?;
        }
    } else if config.contains_key("token_header") || config.contains_key("token_prefix") {
        return Err(validation(
            "Token header settings require token authentication",
        ));
    }

    if let Some(user_path) = config.get("user_path") {
        if !matches!(user_path, Value::String(s) if is_word_path(s)) {
            return Err(validation("Invalid JSON user path"));
        }
    }

    if let Some(expect_json) = config.get("expect_json") {
        if !expect_json.is_boolean() {
            return Err(validation("expect_json must be boolean"));
        }
    }

    if let Some(timeout) = config.get("timeout_ms") {
        if !is_integer_in_range(timeout, 100, 120_000) {
            return Err(validation("Invalid timeout"));
        }
    }

    let strategies = config.get("strategies");
    if strategy == AuthStrategy::Auto {
        validate_auto_strategies(strategies)?;
    }

    let uses_form = strategy == AuthStrategy::Form
        || (strategy == AuthStrategy::Auto && strategies_includes_form(strategies));
    if uses_form {
        relative_path(config.get("login_path").unwrap_or(&Value::Null))?;
        let username = config.get("username_field").unwrap_or(&Value::Null);
        let password = config.get("password_field").unwrap_or(&Value::Null);
        text(username, "username_field")?;
        text(password, "password_field")?;
        // TypeScript compares the raw (untrimmed) values.
        if username == password {
            return Err(validation("Login field names must differ"));
        }
    } else if let Some(login_path) = config.get("login_path") {
        relative_path(login_path)?;
    }

    for key in ["fields", "headers"] {
        if let Some(entries) = config.get(key) {
            validate_string_map(entries, key, config)?;
        }
    }

    for key in ["invalid_password", "invalid_session"] {
        if let Some(rule) = config.get(key) {
            validate_response_rule(rule)?;
        }
    }

    // The TypeScript validator returns the input object unchanged; normalizing
    // integer-valued floats reproduces what `JSON.stringify` stores, and the
    // typed model then round-trips the validated settings exactly.
    let normalized = normalize_numbers(value);
    serde_json::from_value(normalized).map_err(|error| IntegrationError::Internal {
        message: format!("validated auth config failed to parse: {error}"),
    })
}

fn validate_check_details(value: &Value) -> IntegrationsResult<()> {
    let entries = match value {
        Value::Array(entries) => entries,
        _ => return Err(validation("Invalid check details")),
    };
    if entries.len() > 10 {
        return Err(validation("Invalid check details"));
    }
    const DETAIL_KEYS: [&str; 4] = ["path", "value_path", "result_key", "label"];
    for entry in entries {
        let item = object(entry)?;
        let unknown_key = item.keys().any(|key| !DETAIL_KEYS.contains(&key.as_str()));
        let value_path_ok =
            matches!(item.get("value_path"), Some(Value::String(s)) if is_word_path(s));
        let result_key_ok = matches!(item.get("result_key"), Some(Value::String(s)) if s == "version" || s == "token_expires_at");
        let label_ok =
            matches!(item.get("label"), Some(Value::String(s)) if s.encode_utf16().count() <= 100);
        if unknown_key || !value_path_ok || !result_key_ok || !label_ok {
            return Err(validation("Invalid check detail"));
        }
        relative_path(item.get("path").unwrap_or(&Value::Null))?;
    }
    Ok(())
}

fn validate_token_header(value: Option<&Value>) -> IntegrationsResult<()> {
    let header = match value {
        Some(Value::String(header)) if !header.is_empty() => header,
        _ => return Err(validation("Invalid token header")),
    };
    if !header.chars().all(is_token_char) {
        return Err(validation("Invalid token header"));
    }
    const FORBIDDEN: [&str; 7] = [
        "host",
        "cookie",
        "set-cookie",
        "content-length",
        "transfer-encoding",
        "connection",
        "proxy-authorization",
    ];
    if FORBIDDEN.contains(&header.to_ascii_lowercase().as_str()) {
        return Err(validation("Invalid token header"));
    }
    Ok(())
}

/// RFC 7230 token characters (`^[!#$%&'*+.^_`|~0-9a-z-]+$`, case-insensitive).
fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '!' | '#'
                | '$'
                | '%'
                | '&'
                | '\''
                | '*'
                | '+'
                | '.'
                | '^'
                | '_'
                | '`'
                | '|'
                | '~'
                | '-'
        )
}

fn validate_token_prefix(value: &Value) -> IntegrationsResult<()> {
    let prefix = match value {
        Value::String(prefix) => prefix,
        _ => return Err(validation(TOKEN_PREFIX_MESSAGE)),
    };
    if prefix.is_empty() {
        return Ok(());
    }
    let scheme = match prefix.strip_suffix(' ') {
        Some(scheme) if !scheme.is_empty() => scheme,
        _ => return Err(validation(TOKEN_PREFIX_MESSAGE)),
    };
    let mut chars = scheme.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return Err(validation(TOKEN_PREFIX_MESSAGE));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(validation(TOKEN_PREFIX_MESSAGE));
    }
    Ok(())
}

/// `^[\w.-]+$` (ASCII word characters, dot and dash).
fn is_word_path(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
}

fn validate_auto_strategies(value: Option<&Value>) -> IntegrationsResult<()> {
    let entries = match value {
        Some(Value::Array(entries)) if !entries.is_empty() => entries,
        _ => return Err(validation(AUTO_STRATEGIES_MESSAGE)),
    };
    let mut seen = HashSet::new();
    for entry in entries {
        let name = match entry {
            Value::String(name) if name == "basic" || name == "form" => name.as_str(),
            _ => return Err(validation(AUTO_STRATEGIES_MESSAGE)),
        };
        if !seen.insert(name) {
            return Err(validation(AUTO_STRATEGIES_MESSAGE));
        }
    }
    Ok(())
}

fn strategies_includes_form(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(entries)) => entries
            .iter()
            .any(|entry| entry == &Value::String("form".to_string())),
        _ => false,
    }
}

fn validate_string_map(
    entries: &Value,
    key: &str,
    config: &Map<String, Value>,
) -> IntegrationsResult<()> {
    let map = object(entries)?;
    for (name, value) in map {
        let value = match value {
            Value::String(value) => value,
            _ => return Err(validation(SECRET_FIELDS_MESSAGE)),
        };
        if name.contains(['\r', '\n']) || value.contains(['\r', '\n']) {
            return Err(validation(SECRET_FIELDS_MESSAGE));
        }
        let lower = name.to_ascii_lowercase();
        let secret_name = ["password", "secret", "authorization", "cookie"]
            .iter()
            .any(|word| lower.contains(word));
        let token_name = lower.contains("token");
        let no_check_exception = key == "headers" && value == "no-check";
        if secret_name || (token_name && !no_check_exception) {
            return Err(validation(SECRET_FIELDS_MESSAGE));
        }
        if key == "fields" {
            let name_value = Value::String(name.clone());
            if config.get("username_field") == Some(&name_value)
                || config.get("password_field") == Some(&name_value)
            {
                return Err(validation(SECRET_FIELDS_MESSAGE));
            }
        }
    }
    Ok(())
}

fn validate_response_rule(value: &Value) -> IntegrationsResult<()> {
    let rule = object(value)?;
    const RULE_KEYS: [&str; 4] = [
        "statuses",
        "redirect_path",
        "header",
        "html_instead_of_json",
    ];
    for key in rule.keys() {
        if !RULE_KEYS.contains(&key.as_str()) {
            return Err(validation("Unknown response rule"));
        }
    }
    if let Some(statuses) = rule.get("statuses") {
        let entries = match statuses {
            Value::Array(entries) => entries,
            _ => return Err(validation("Invalid response statuses")),
        };
        if entries
            .iter()
            .any(|status| !is_integer_in_range(status, 100, 599))
        {
            return Err(validation("Invalid response statuses"));
        }
    }
    if let Some(redirect_path) = rule.get("redirect_path") {
        relative_path(redirect_path)?;
    }
    if let Some(html) = rule.get("html_instead_of_json") {
        if !html.is_boolean() {
            return Err(validation("Invalid HTML rule"));
        }
    }
    if let Some(header) = rule.get("header") {
        let header = object(header)?;
        text(header.get("name").unwrap_or(&Value::Null), "header name")?;
        text(header.get("value").unwrap_or(&Value::Null), "header value")?;
    }
    Ok(())
}

/// Integer value of a JSON number, accepting integer-valued floats like
/// `Number.isInteger`.
fn integer_value(value: &Value) -> Option<i64> {
    let number = value.as_number()?;
    if let Some(integer) = number.as_i64() {
        return Some(integer);
    }
    if let Some(unsigned) = number.as_u64() {
        return i64::try_from(unsigned).ok();
    }
    let float = number.as_f64()?;
    if float.is_finite()
        && float.fract() == 0.0
        && float >= i64::MIN as f64
        && float <= i64::MAX as f64
    {
        Some(float as i64)
    } else {
        None
    }
}

fn is_integer_in_range(value: &Value, min: i64, max: i64) -> bool {
    integer_value(value).is_some_and(|integer| integer >= min && integer <= max)
}

/// Reproduces `JSON.stringify` number normalization (integer-valued floats
/// become integers) so the stored config matches the Node implementation.
fn normalize_numbers(value: &Value) -> Value {
    match value {
        Value::Number(number) => {
            // Only floating-point numbers need normalizing; integers already
            // match the `JSON.stringify` output.
            if number.is_f64() {
                if let Some(integer) = integer_value(value) {
                    return Value::Number(integer.into());
                }
            }
            Value::Number(number.clone())
        }
        Value::Array(entries) => Value::Array(entries.iter().map(normalize_numbers).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, entry)| (key.clone(), normalize_numbers(entry)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// Recursively masks secret-bearing keys for diagnostics.
pub fn redact(value: &Value, secret_headers: &[String]) -> Value {
    match value {
        Value::Array(entries) => Value::Array(
            entries
                .iter()
                .map(|entry| redact(entry, secret_headers))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, entry) in map {
                let lower = key.to_ascii_lowercase();
                let secret_key = [
                    "authorization",
                    "cookie",
                    "password",
                    "secret",
                    "token",
                    "body",
                ]
                .iter()
                .any(|word| lower.contains(word))
                    || secret_headers
                        .iter()
                        .any(|header| header.to_lowercase() == key.to_lowercase());
                let masked = if secret_key {
                    Value::String("[REDACTED]".to_string())
                } else {
                    redact(entry, secret_headers)
                };
                out.insert(key.clone(), masked);
            }
            Value::Object(out)
        }
        _ => value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn assert_validation<T: std::fmt::Debug>(result: IntegrationsResult<T>, message: &str) {
        match result {
            Err(IntegrationError::Validation { message: actual }) => assert_eq!(actual, message),
            other => panic!("expected Validation({message:?}), got {other:?}"),
        }
    }

    fn normalized(value: Value) -> NormalizedBaseUrl {
        normalize_base_url(&value).expect("valid base url")
    }

    fn rel(value: Value) -> String {
        relative_path(&value).expect("valid relative path")
    }

    fn config(strategy: AuthStrategy, value: Value) -> AuthConfig {
        validate_auth_config(strategy, &value).expect("valid auth config")
    }

    // ---- normalize_base_url -------------------------------------------------

    #[test]
    fn normalize_keeps_a_clean_origin() {
        let result = normalized(json!("http://service"));
        assert_eq!(result.base_url, "http://service");
        assert!(!result.normalized);
    }

    #[test]
    fn normalize_strips_path_query_and_fragment() {
        let result = normalized(json!("http://service/page?id=1"));
        assert_eq!(result.base_url, "http://service");
        assert!(result.normalized);
        let result = normalized(json!("https://service:8443/x"));
        assert_eq!(result.base_url, "https://service:8443");
        assert!(result.normalized);
    }

    #[test]
    fn normalize_lowercases_scheme_and_host_and_drops_default_port() {
        assert_eq!(
            normalized(json!("HTTP://SERVICE")).base_url,
            "http://service"
        );
        assert_eq!(
            normalized(json!("http://service:80")).base_url,
            "http://service"
        );
        assert_eq!(
            normalized(json!("https://service:443")).base_url,
            "https://service"
        );
        assert_eq!(
            normalized(json!("http://service/")).base_url,
            "http://service"
        );
        assert!(normalized(json!("http://service:80")).normalized);
    }

    #[test]
    fn normalize_trims_input_but_flags_it_as_normalized() {
        let result = normalized(json!(" http://service "));
        assert_eq!(result.base_url, "http://service");
        assert!(result.normalized);
    }

    #[test]
    fn normalize_keeps_non_default_port_and_ipv6() {
        assert_eq!(
            normalized(json!("http://127.0.0.1:8080")).base_url,
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            normalized(json!("http://[::1]:8080")).base_url,
            "http://[::1]:8080"
        );
    }

    #[test]
    fn normalize_rejects_empty_and_non_string() {
        for value in [
            json!(""),
            json!("   "),
            json!(5),
            json!(null),
            json!({}),
            json!([]),
        ] {
            assert_validation(normalize_base_url(&value), "base_url is required");
        }
    }

    #[test]
    fn normalize_rejects_invalid_urls() {
        for value in [json!("not a url"), json!("//service"), json!("service")] {
            assert_validation(normalize_base_url(&value), "Invalid service URL");
        }
    }

    #[test]
    fn normalize_rejects_non_http_schemes() {
        for value in [
            json!("ftp://service"),
            json!("file:///x"),
            json!("ws://service"),
        ] {
            assert_validation(
                normalize_base_url(&value),
                "Use an HTTP(S) service URL without credentials",
            );
        }
    }

    #[test]
    fn normalize_rejects_userinfo() {
        for value in [
            json!("http://user:pass@service"),
            json!("http://user@service"),
            json!("http://:pass@service"),
        ] {
            assert_validation(
                normalize_base_url(&value),
                "Use an HTTP(S) service URL without credentials",
            );
        }
    }

    #[test]
    fn normalize_accepts_empty_userinfo() {
        let result = normalized(json!("http://@service"));
        assert_eq!(result.base_url, "http://service");
        assert!(result.normalized);
    }

    // ---- relative_path ------------------------------------------------------

    #[test]
    fn relative_path_adds_leading_slash_and_trims() {
        assert_eq!(rel(json!("a")), "/a");
        assert_eq!(rel(json!("/a")), "/a");
        assert_eq!(rel(json!("a/b?x=1")), "/a/b?x=1");
        assert_eq!(rel(json!(" /a ")), "/a");
    }

    #[test]
    fn relative_path_rejects_empty_and_non_string() {
        for value in [json!(""), json!("  "), json!(7), json!(null), json!([])] {
            assert_validation(relative_path(&value), "relative path is required");
        }
    }

    #[test]
    fn relative_path_rejects_absolute_and_traversal_forms() {
        for value in [
            json!("https://external/x"),
            json!("//external/x"),
            json!("\\external"),
            json!("../escape"),
            json!("/a/../b"),
            json!("/a/.."),
            json!(".."),
            json!("/../"),
            json!("http:/x"),
            json!("a:"),
            json!("/a#frag"),
            json!("/a\r\nb"),
            json!("/a\nb"),
            json!("/a\rb"),
        ] {
            assert_validation(
                relative_path(&value),
                "Paths must be relative to the service root",
            );
        }
    }

    #[test]
    fn relative_path_allows_dot_like_segments_and_query_traversal() {
        assert_eq!(rel(json!("/.../x")), "/.../x");
        assert_eq!(rel(json!("/a/..b")), "/a/..b");
        assert_eq!(rel(json!("/a?x=../y")), "/a?x=../y");
        assert_eq!(rel(json!("/%2e%2e/x")), "/%2e%2e/x");
    }

    // ---- request_url --------------------------------------------------------

    #[test]
    fn request_url_resolves_relative_paths() {
        assert_eq!(
            request_url("http://service", "/a").unwrap(),
            "http://service/a"
        );
        assert_eq!(
            request_url("http://service", "a").unwrap(),
            "http://service/a"
        );
        assert_eq!(
            request_url("http://service", "/a?b=c").unwrap(),
            "http://service/a?b=c"
        );
        assert_eq!(
            request_url("http://service", "/a b").unwrap(),
            "http://service/a%20b"
        );
    }

    #[test]
    fn request_url_rejects_traversal_and_foreign_origin() {
        assert!(request_url("http://service", "../escape").is_err());
        // A non-normalized base (default port spelled out) fails the origin guard.
        assert_validation(
            request_url("http://service:80", "/a"),
            "Request must stay on the service origin",
        );
        assert!(request_url("not a url", "/a").is_err());
    }

    #[test]
    fn request_url_collapses_percent_encoded_dot_segments() {
        assert_eq!(
            request_url("http://service", "/%2e%2e/escape").unwrap(),
            "http://service/escape"
        );
    }

    // ---- validate_auth_config: objects and unknown keys ---------------------

    #[test]
    fn validate_rejects_non_objects() {
        for value in [json!(null), json!([]), json!(5), json!("x")] {
            assert_validation(
                validate_auth_config(AuthStrategy::Basic, &value),
                "Expected an object",
            );
        }
    }

    #[test]
    fn validate_rejects_unknown_keys() {
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "bogus": 1 }),
            ),
            "Unknown auth setting: bogus",
        );
    }

    #[test]
    fn validate_requires_check_path() {
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &json!({})),
            "relative path is required",
        );
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &json!({ "check_path": 5 })),
            "relative path is required",
        );
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &json!({ "check_path": "../x" })),
            "Paths must be relative to the service root",
        );
    }

    #[test]
    fn validate_accepts_minimal_basic_config() {
        let result = config(AuthStrategy::Basic, json!({ "check_path": "/x" }));
        assert_eq!(result.check_path, "/x");
        assert!(result.user_path.is_none());
    }

    // ---- check_details ------------------------------------------------------

    fn detail(path: &str, value_path: &str, result_key: &str, label: &str) -> Value {
        json!({ "path": path, "value_path": value_path, "result_key": result_key, "label": label })
    }

    #[test]
    fn validate_check_details_shape_and_limit() {
        let entry = detail("/v", "version", "version", "Version");
        let ten: Vec<Value> = (0..10).map(|_| entry.clone()).collect();
        assert!(validate_auth_config(
            AuthStrategy::Basic,
            &json!({ "check_path": "/x", "check_details": ten })
        )
        .is_ok());
        let eleven: Vec<Value> = (0..11).map(|_| entry.clone()).collect();
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "check_details": eleven }),
            ),
            "Invalid check details",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "check_details": {} }),
            ),
            "Invalid check details",
        );
    }

    #[test]
    fn validate_check_details_entry_rules() {
        let base = |entry: Value| json!({ "check_path": "/x", "check_details": [entry] });
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &base(json!("nope"))),
            "Expected an object",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &base(
                    json!({ "path": "/v", "value_path": "version", "result_key": "version", "label": "L", "extra": 1 }),
                ),
            ),
            "Invalid check detail",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &base(detail("/v", "a b", "version", "L")),
            ),
            "Invalid check detail",
        );
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &base(detail("/v", "", "version", "L"))),
            "Invalid check detail",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &base(detail("/v", "version", "other", "L")),
            ),
            "Invalid check detail",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &base(json!({ "path": "/v", "value_path": "version", "label": "L" })),
            ),
            "Invalid check detail",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &base(detail("../v", "version", "version", "L")),
            ),
            "Paths must be relative to the service root",
        );
    }

    #[test]
    fn validate_check_details_label_length_uses_utf16() {
        let base = |label: String| json!({ "check_path": "/x", "check_details": [detail("/v", "version", "version", &label)] });
        assert!(validate_auth_config(AuthStrategy::Basic, &base("a".repeat(100))).is_ok());
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &base("a".repeat(101))),
            "Invalid check detail",
        );
        // 50 emoji = 100 UTF-16 units (allowed); 51 emoji = 102 units (rejected).
        assert!(validate_auth_config(AuthStrategy::Basic, &base("🔐".repeat(50))).is_ok());
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &base("🔐".repeat(51))),
            "Invalid check detail",
        );
        // Empty label is allowed.
        assert!(validate_auth_config(AuthStrategy::Basic, &base(String::new())).is_ok());
    }

    // ---- token strategy -----------------------------------------------------

    #[test]
    fn validate_token_header_and_prefix() {
        assert!(validate_auth_config(
            AuthStrategy::Token,
            &json!({ "check_path": "/x", "token_header": "X-Access-Key", "token_prefix": "" })
        )
        .is_ok());
        assert!(validate_auth_config(
            AuthStrategy::Token,
            &json!({ "check_path": "/x", "token_header": "Authorization", "token_prefix": "Bearer " })
        )
        .is_ok());
        assert_validation(
            validate_auth_config(AuthStrategy::Token, &json!({ "check_path": "/x" })),
            "Invalid token header",
        );
        for header in [
            json!("X\r\nInjected"),
            json!("Cookie"),
            json!("Host"),
            json!("Set-Cookie"),
            json!("Content-Length"),
            json!("Transfer-Encoding"),
            json!("Connection"),
            json!("Proxy-Authorization"),
            json!("X Header"),
            json!(5),
        ] {
            assert_validation(
                validate_auth_config(
                    AuthStrategy::Token,
                    &json!({ "check_path": "/x", "token_header": header }),
                ),
                "Invalid token header",
            );
        }
        for prefix in [
            json!("Bearer\n"),
            json!("Bearer"),
            json!("Bearer  "),
            json!(5),
        ] {
            assert_validation(
                validate_auth_config(
                    AuthStrategy::Token,
                    &json!({ "check_path": "/x", "token_header": "X-Access-Key", "token_prefix": prefix }),
                ),
                "Token prefix must be empty or an authentication scheme followed by a space",
            );
        }
    }

    #[test]
    fn validate_token_settings_require_token_strategy() {
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "token_header": "X-Access-Key" }),
            ),
            "Token header settings require token authentication",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Form,
                &json!({ "check_path": "/x", "login_path": "/l", "username_field": "u", "password_field": "p", "token_prefix": "Bearer " }),
            ),
            "Token header settings require token authentication",
        );
    }

    // ---- user_path / expect_json / timeout_ms -------------------------------

    #[test]
    fn validate_user_path() {
        assert!(validate_auth_config(
            AuthStrategy::Basic,
            &json!({ "check_path": "/x", "user_path": "person.name" })
        )
        .is_ok());
        assert!(validate_auth_config(
            AuthStrategy::Basic,
            &json!({ "check_path": "/x", "user_path": "a-b_c.d" })
        )
        .is_ok());
        for bad in [json!("a b"), json!(""), json!(5), json!("a/b")] {
            assert_validation(
                validate_auth_config(
                    AuthStrategy::Basic,
                    &json!({ "check_path": "/x", "user_path": bad }),
                ),
                "Invalid JSON user path",
            );
        }
    }

    #[test]
    fn validate_expect_json() {
        for good in [json!(true), json!(false)] {
            assert!(validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "expect_json": good })
            )
            .is_ok());
        }
        for bad in [json!("true"), json!(1), json!(null)] {
            assert_validation(
                validate_auth_config(
                    AuthStrategy::Basic,
                    &json!({ "check_path": "/x", "expect_json": bad }),
                ),
                "expect_json must be boolean",
            );
        }
    }

    #[test]
    fn validate_timeout_boundaries() {
        for good in [json!(100), json!(120000), json!(15000), json!(100.0)] {
            let result = config(
                AuthStrategy::Basic,
                json!({ "check_path": "/x", "timeout_ms": good }),
            );
            assert!(result.timeout_ms.is_some());
        }
        // Integer-valued float is normalized to an integer like JSON.stringify.
        let result = config(
            AuthStrategy::Basic,
            json!({ "check_path": "/x", "timeout_ms": 100.0 }),
        );
        assert_eq!(result.timeout_ms, Some(100));
        assert_eq!(
            serde_json::to_value(&result).unwrap()["timeout_ms"],
            json!(100)
        );
        for bad in [
            json!(99),
            json!(120001),
            json!(100.5),
            json!("100"),
            json!(null),
            json!(0),
        ] {
            assert_validation(
                validate_auth_config(
                    AuthStrategy::Basic,
                    &json!({ "check_path": "/x", "timeout_ms": bad }),
                ),
                "Invalid timeout",
            );
        }
    }

    // ---- auto strategies ----------------------------------------------------

    #[test]
    fn validate_auto_strategies() {
        let with_form = json!({
            "check_path": "/x", "strategies": ["basic", "form"],
            "login_path": "/l", "username_field": "u", "password_field": "p"
        });
        assert!(validate_auth_config(AuthStrategy::Auto, &with_form).is_ok());
        assert!(validate_auth_config(
            AuthStrategy::Auto,
            &json!({ "check_path": "/x", "strategies": ["basic"] })
        )
        .is_ok());
        let ordered = config(
            AuthStrategy::Auto,
            json!({ "check_path": "/x", "strategies": ["form", "basic"], "login_path": "/l", "username_field": "u", "password_field": "p" }),
        );
        assert_eq!(ordered.strategies, Some(json!(["form", "basic"])));
        for bad in [
            json!({ "check_path": "/x" }),
            json!({ "check_path": "/x", "strategies": [] }),
            json!({ "check_path": "/x", "strategies": ["basic", "basic"] }),
            json!({ "check_path": "/x", "strategies": ["basic", "token"] }),
            json!({ "check_path": "/x", "strategies": "basic" }),
        ] {
            assert_validation(
                validate_auth_config(AuthStrategy::Auto, &bad),
                "auto requires an ordered list of basic/form strategies",
            );
        }
    }

    // ---- form fields --------------------------------------------------------

    #[test]
    fn validate_form_requires_login_fields() {
        assert_validation(
            validate_auth_config(AuthStrategy::Form, &json!({ "check_path": "/x" })),
            "relative path is required",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Form,
                &json!({ "check_path": "/x", "login_path": "/l" }),
            ),
            "username_field is required",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Form,
                &json!({ "check_path": "/x", "login_path": "/l", "username_field": "u" }),
            ),
            "password_field is required",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Form,
                &json!({ "check_path": "/x", "login_path": "/l", "username_field": "u", "password_field": "u" }),
            ),
            "Login field names must differ",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Form,
                &json!({ "check_path": "/x", "login_path": "/l", "username_field": " ", "password_field": "p" }),
            ),
            "username_field is required",
        );
    }

    #[test]
    fn validate_auto_with_form_requires_login_fields() {
        assert_validation(
            validate_auth_config(
                AuthStrategy::Auto,
                &json!({ "check_path": "/x", "strategies": ["form"] }),
            ),
            "relative path is required",
        );
    }

    #[test]
    fn validate_login_path_optional_for_non_form() {
        assert!(validate_auth_config(
            AuthStrategy::Basic,
            &json!({ "check_path": "/x", "login_path": "/l" })
        )
        .is_ok());
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "login_path": "../l" }),
            ),
            "Paths must be relative to the service root",
        );
    }

    // ---- fields / headers secrets -------------------------------------------

    #[test]
    fn validate_fields_and_headers_reject_secrets() {
        let secret_message = "Secrets must be set through the password endpoint";
        for key in ["fields", "headers"] {
            assert_validation(
                validate_auth_config(AuthStrategy::Basic, &json!({ "check_path": "/x", key: [] })),
                "Expected an object",
            );
            for name in [
                "password",
                "X-Secret",
                "Authorization",
                "Cookie",
                "my_token",
            ] {
                assert_validation(
                    validate_auth_config(
                        AuthStrategy::Basic,
                        &json!({ "check_path": "/x", key: { name: "v" } }),
                    ),
                    secret_message,
                );
            }
            assert_validation(
                validate_auth_config(
                    AuthStrategy::Basic,
                    &json!({ "check_path": "/x", key: { "X": "a\r\nb" } }),
                ),
                secret_message,
            );
            assert_validation(
                validate_auth_config(
                    AuthStrategy::Basic,
                    &json!({ "check_path": "/x", key: { "X": 5 } }),
                ),
                secret_message,
            );
        }
    }

    #[test]
    fn validate_fields_reject_login_field_names() {
        assert_validation(
            validate_auth_config(
                AuthStrategy::Form,
                &json!({ "check_path": "/x", "login_path": "/l", "username_field": "u", "password_field": "p", "fields": { "u": "x" } }),
            ),
            "Secrets must be set through the password endpoint",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Form,
                &json!({ "check_path": "/x", "login_path": "/l", "username_field": "u", "password_field": "p", "fields": { "p": "x" } }),
            ),
            "Secrets must be set through the password endpoint",
        );
    }

    #[test]
    fn validate_headers_allow_atlassian_no_check_exception() {
        assert!(validate_auth_config(
            AuthStrategy::Basic,
            &json!({ "check_path": "/x", "headers": { "X-Atlassian-Token": "no-check" } })
        )
        .is_ok());
        // The exception applies to any token-bearing header name in `headers`.
        assert!(validate_auth_config(
            AuthStrategy::Basic,
            &json!({ "check_path": "/x", "headers": { "X-Custom-Token": "no-check" } })
        )
        .is_ok());
        // But not in `fields`, and not for a different value.
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "fields": { "X-Atlassian-Token": "no-check" } }),
            ),
            "Secrets must be set through the password endpoint",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "headers": { "PRIVATE-TOKEN": "secret" } }),
            ),
            "Secrets must be set through the password endpoint",
        );
    }

    // ---- response rules -----------------------------------------------------

    #[test]
    fn validate_response_rules() {
        let rule = |value: Value| json!({ "check_path": "/x", "invalid_session": value });
        assert!(validate_auth_config(
            AuthStrategy::Basic,
            &rule(json!({ "statuses": [401], "redirect_path": "/sign-in/*", "html_instead_of_json": true, "header": { "name": "X-Session", "value": "expired" } }))
        )
        .is_ok());
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &rule(json!({ "bogus": 1 }))),
            "Unknown response rule",
        );
        for bad in [
            json!({ "statuses": "401" }),
            json!({ "statuses": [99] }),
            json!({ "statuses": [600] }),
            json!({ "statuses": [200.5] }),
        ] {
            assert_validation(
                validate_auth_config(AuthStrategy::Basic, &rule(bad)),
                "Invalid response statuses",
            );
        }
        assert!(
            validate_auth_config(AuthStrategy::Basic, &rule(json!({ "statuses": [200.0] })))
                .is_ok()
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &rule(json!({ "redirect_path": "../x" })),
            ),
            "Paths must be relative to the service root",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &rule(json!({ "html_instead_of_json": "yes" })),
            ),
            "Invalid HTML rule",
        );
        assert_validation(
            validate_auth_config(AuthStrategy::Basic, &rule(json!({ "header": [] }))),
            "Expected an object",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &rule(json!({ "header": { "value": "v" } })),
            ),
            "header name is required",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &rule(json!({ "header": { "name": "n" } })),
            ),
            "header value is required",
        );
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &rule(json!({ "header": { "name": " ", "value": "v" } })),
            ),
            "header name is required",
        );
    }

    #[test]
    fn validate_invalid_password_rule_same_rules() {
        assert_validation(
            validate_auth_config(
                AuthStrategy::Basic,
                &json!({ "check_path": "/x", "invalid_password": { "statuses": [700] } }),
            ),
            "Invalid response statuses",
        );
    }

    // ---- loose fields preserved for unused strategies -----------------------

    #[test]
    fn validate_preserves_loose_fields_for_non_form_non_auto() {
        let result = config(
            AuthStrategy::Basic,
            json!({ "check_path": "/x", "strategies": null, "username_field": 5, "password_field": "p" }),
        );
        assert_eq!(result.strategies, Some(Value::Null));
        assert_eq!(result.username_field, Some(json!(5)));
        assert_eq!(result.password_field, Some(json!("p")));
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["strategies"], Value::Null);
        assert_eq!(value["username_field"], json!(5));
    }

    // ---- redact -------------------------------------------------------------

    #[test]
    fn redact_masks_secret_keys_case_insensitively() {
        let input = json!({
            "Authorization": "secret", "Cookie": "secret", "body": "secret",
            "nested": { "password": "secret" }
        });
        assert_eq!(
            redact(&input, &[]),
            json!({
                "Authorization": "[REDACTED]", "Cookie": "[REDACTED]", "body": "[REDACTED]",
                "nested": { "password": "[REDACTED]" }
            })
        );
        let input = json!({ "authorization": "x", "COOKIE": "x", "Password": "x", "SECRET": "x", "Token": "x", "BODY": "x" });
        let output = redact(&input, &[]);
        for key in [
            "authorization",
            "COOKIE",
            "Password",
            "SECRET",
            "Token",
            "BODY",
        ] {
            assert_eq!(output[key], json!("[REDACTED]"));
        }
    }

    #[test]
    fn redact_masks_custom_secret_headers_case_insensitively() {
        let input = json!({ "X-Access-Key": "private-token-value", "Accept": "application/json" });
        let output = redact(&input, &["x-access-key".to_string()]);
        assert_eq!(output["X-Access-Key"], json!("[REDACTED]"));
        assert_eq!(output["Accept"], json!("application/json"));
    }

    #[test]
    fn redact_recurses_into_arrays_and_objects_and_keeps_primitives() {
        let input =
            json!([{ "password": "x" }, "plain", 5, null, { "a": { "b": { "token": "x" } } }]);
        assert_eq!(
            redact(&input, &[]),
            json!([{ "password": "[REDACTED]" }, "plain", 5, null, { "a": { "b": { "token": "[REDACTED]" } } }])
        );
        assert_eq!(redact(&json!(null), &[]), json!(null));
        assert_eq!(redact(&json!("text"), &[]), json!("text"));
        assert_eq!(redact(&json!(42), &[]), json!(42));
    }

    #[test]
    fn redact_keeps_non_secret_keys_and_matches_substrings() {
        let input = json!({ "name": "Alice", "url": "http://x", "my_password_field": "x", "tokenize": "x" });
        let output = redact(&input, &[]);
        assert_eq!(output["name"], json!("Alice"));
        assert_eq!(output["url"], json!("http://x"));
        assert_eq!(output["my_password_field"], json!("[REDACTED]"));
        assert_eq!(output["tokenize"], json!("[REDACTED]"));
    }

    // ---- CRUD input helpers --------------------------------------------------

    #[test]
    fn nullish_field_falls_back_only_for_absent_or_null() {
        let data = json!({ "null": null, "false": false, "zero": 0, "empty": "" })
            .as_object()
            .unwrap()
            .clone();
        let fallback = json!("fallback");
        assert_eq!(nullish_field(&data, "absent", fallback.clone()), fallback);
        assert_eq!(nullish_field(&data, "null", fallback.clone()), fallback);
        assert_eq!(
            nullish_field(&data, "false", fallback.clone()),
            json!(false)
        );
        assert_eq!(nullish_field(&data, "zero", fallback.clone()), json!(0));
        assert_eq!(nullish_field(&data, "empty", fallback), json!(""));
    }

    #[test]
    fn defined_field_keeps_explicit_null_and_falls_back_only_when_absent() {
        let data = json!({ "null": null }).as_object().unwrap().clone();
        let fallback = json!("fallback");
        assert_eq!(defined_field(&data, "absent", fallback.clone()), fallback);
        assert_eq!(defined_field(&data, "null", fallback), json!(null));
    }

    #[test]
    fn required_maps_none_to_not_found() {
        let error = required::<u8>(None).unwrap_err();
        assert_eq!(error.code(), "not_found");
        assert_eq!(error.status(), 404);
        assert_eq!(error.to_string(), "Not found");
        assert_eq!(required(Some(7)).unwrap(), 7);
    }
}
