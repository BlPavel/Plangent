//! Matching of HTTP responses against configured [`ResponseRule`]s.
//!
//! Ported from `matches` and `isAuthError` in
//! `server/infrastructure/http-client/strategies.ts`. The module is pure: it
//! only inspects an already-received [`HttpReply`].

use serde_json::Value;
use url::Url;

use crate::models::{AuthConfig, HeaderRule, HttpReply, IntegrationsResult, ResponseRule};
use crate::services::validation::relative_path;

/// Whether `reply` matches `rule`.
///
/// `header` names are case-insensitive and duplicate values are joined with
/// `", "` like `Headers.get`. `redirect_path` supports `*` wildcards and is
/// checked against the path of every visited redirect URL.
pub fn matches(reply: &HttpReply, rule: Option<&ResponseRule>) -> IntegrationsResult<bool> {
    let Some(rule) = rule else {
        return Ok(false);
    };
    if rule
        .statuses
        .as_ref()
        .is_some_and(|statuses| statuses.contains(&reply.status))
    {
        return Ok(true);
    }
    if rule
        .header
        .as_ref()
        .is_some_and(|header| header_matches(reply, header))
    {
        return Ok(true);
    }
    if rule.html_instead_of_json == Some(true) && is_html(reply) {
        return Ok(true);
    }
    if let Some(pattern) = &rule.redirect_path {
        let pattern = relative_path(&Value::String(pattern.clone()))?;
        for redirect in &reply.redirects {
            if let Ok(url) = Url::parse(redirect) {
                if wildcard_matches(&pattern, url.path()) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Whether a reply means that the current session is no longer valid.
pub fn is_auth_error(reply: &HttpReply, config: &AuthConfig) -> IntegrationsResult<bool> {
    if reply.status == 401 {
        return Ok(true);
    }
    if matches(reply, config.invalid_session.as_ref())? {
        return Ok(true);
    }
    if config.expect_json == Some(true)
        && matches(
            reply,
            Some(&ResponseRule {
                statuses: None,
                redirect_path: None,
                header: None,
                html_instead_of_json: Some(true),
            }),
        )?
    {
        return Ok(true);
    }
    Ok(false)
}

fn header_matches(reply: &HttpReply, rule: &HeaderRule) -> bool {
    match header_value(reply, &rule.name) {
        Some(value) => value == rule.value,
        None => false,
    }
}

/// `Headers.get(name)`: case-insensitive, duplicate values joined with `", "`.
fn header_value(reply: &HttpReply, name: &str) -> Option<String> {
    let values: Vec<&str> = reply
        .headers
        .iter()
        .filter(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

fn is_html(reply: &HttpReply) -> bool {
    let content_type = header_value(reply, "content-type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if content_type.contains("text/html") {
        return true;
    }
    let body = reply.body.trim_start().to_ascii_lowercase();
    body.starts_with("<!doctype html") || body.starts_with("<html")
}

/// `*` matches any sequence of characters; everything else is literal.
fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let first = parts[0];
    let last = parts[parts.len() - 1];
    if !text.starts_with(first) || !text.ends_with(last) {
        return false;
    }
    if first.len() + last.len() > text.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        if part.is_empty() {
            continue;
        }
        match rest.find(part) {
            Some(index) => rest = &rest[index + part.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(status: u16) -> HttpReply {
        HttpReply {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: "{}".into(),
            url: "http://service/api".into(),
            redirects: Vec::new(),
        }
    }

    fn empty_rule() -> ResponseRule {
        ResponseRule {
            statuses: None,
            redirect_path: None,
            header: None,
            html_instead_of_json: None,
        }
    }

    fn config() -> AuthConfig {
        AuthConfig {
            check_path: "/user".into(),
            user_path: None,
            expect_json: None,
            timeout_ms: None,
            login_path: None,
            username_field: None,
            password_field: None,
            fields: None,
            headers: None,
            strategies: None,
            invalid_password: None,
            invalid_session: None,
            token_header: None,
            token_prefix: None,
            check_details: None,
        }
    }

    // ---- statuses -----------------------------------------------------------

    #[test]
    fn matches_configured_statuses() {
        let rule = ResponseRule {
            statuses: Some(vec![401, 403]),
            ..empty_rule()
        };
        assert!(matches(&reply(401), Some(&rule)).unwrap());
        assert!(matches(&reply(403), Some(&rule)).unwrap());
        assert!(!matches(&reply(200), Some(&rule)).unwrap());
    }

    #[test]
    fn an_absent_rule_never_matches() {
        assert!(!matches(&reply(401), None).unwrap());
    }

    // ---- headers ------------------------------------------------------------

    #[test]
    fn matches_headers_case_insensitively_by_name_and_exactly_by_value() {
        let mut response = reply(200);
        response.headers = vec![("X-Session".into(), "expired".into())];
        let rule = ResponseRule {
            header: Some(HeaderRule {
                name: "x-session".into(),
                value: "expired".into(),
            }),
            ..empty_rule()
        };
        assert!(matches(&response, Some(&rule)).unwrap());

        let case_sensitive_value = ResponseRule {
            header: Some(HeaderRule {
                name: "X-Session".into(),
                value: "Expired".into(),
            }),
            ..empty_rule()
        };
        assert!(!matches(&response, Some(&case_sensitive_value)).unwrap());
        assert!(!matches(&reply(200), Some(&rule)).unwrap());
    }

    #[test]
    fn joins_duplicate_header_values_like_headers_get() {
        let mut response = reply(200);
        response.headers = vec![
            ("X-Reason".into(), "first".into()),
            ("X-Reason".into(), "second".into()),
        ];
        let rule = ResponseRule {
            header: Some(HeaderRule {
                name: "X-Reason".into(),
                value: "first, second".into(),
            }),
            ..empty_rule()
        };
        assert!(matches(&response, Some(&rule)).unwrap());
    }

    // ---- html instead of json ----------------------------------------------

    #[test]
    fn detects_html_instead_of_json_by_content_type_or_body() {
        let html_rule = ResponseRule {
            html_instead_of_json: Some(true),
            ..empty_rule()
        };
        let mut response = reply(200);
        response.headers = vec![("Content-Type".into(), "text/html; charset=utf-8".into())];
        assert!(matches(&response, Some(&html_rule)).unwrap());

        for body in [
            "<!doctype html><html></html>",
            "<!DOCTYPE HTML>",
            "  \n\t<html>",
            "<HTML lang=\"en\">",
        ] {
            let mut response = reply(200);
            response.body = body.into();
            assert!(
                matches(&response, Some(&html_rule)).unwrap(),
                "body {body:?}"
            );
        }

        let mut json = reply(200);
        json.body = "{\"html\": true}".into();
        assert!(!matches(&json, Some(&html_rule)).unwrap());
    }

    #[test]
    fn html_rule_disabled_does_not_match() {
        let rule = ResponseRule {
            html_instead_of_json: Some(false),
            ..empty_rule()
        };
        let mut response = reply(200);
        response.body = "<html></html>".into();
        assert!(!matches(&response, Some(&rule)).unwrap());
    }

    // ---- redirect paths -----------------------------------------------------

    fn with_redirects(redirects: &[&str]) -> HttpReply {
        HttpReply {
            redirects: redirects.iter().map(|value| value.to_string()).collect(),
            ..reply(302)
        }
    }

    #[test]
    fn matches_a_wildcard_redirect_path() {
        let rule = ResponseRule {
            redirect_path: Some("/sign-in/*".into()),
            ..empty_rule()
        };
        assert!(matches(
            &with_redirects(&["http://service/sign-in/login"]),
            Some(&rule)
        )
        .unwrap());
        assert!(matches(
            &with_redirects(&["http://service/a", "http://service/sign-in/"]),
            Some(&rule)
        )
        .unwrap());
        assert!(!matches(&with_redirects(&["http://service/sign-in"]), Some(&rule)).unwrap());
        assert!(!matches(
            &with_redirects(&["http://service/other/login"]),
            Some(&rule)
        )
        .unwrap());
    }

    #[test]
    fn matches_an_exact_redirect_path_without_wildcards() {
        let rule = ResponseRule {
            redirect_path: Some("/login".into()),
            ..empty_rule()
        };
        assert!(matches(&with_redirects(&["http://service/login"]), Some(&rule)).unwrap());
        assert!(!matches(&with_redirects(&["http://service/login/x"]), Some(&rule)).unwrap());
    }

    #[test]
    fn matches_wildcards_in_the_middle_and_at_the_ends() {
        for (pattern, matched) in [
            ("/a/*/c", "/a/b/c"),
            ("/a/*/c", "/a/b/d/c"),
            ("/*/c", "/x/y/c"),
            ("/a/*", "/a/b/c"),
            ("*/c", "/a/b/c"),
            ("/a/*", "/a/"),
        ] {
            let rule = ResponseRule {
                redirect_path: Some(pattern.into()),
                ..empty_rule()
            };
            let reply = with_redirects(&[&format!("http://service{matched}")]);
            assert!(
                matches(&reply, Some(&rule)).unwrap(),
                "{pattern} ~ {matched}"
            );
        }
        let rule = ResponseRule {
            redirect_path: Some("/a/*/c".into()),
            ..empty_rule()
        };
        assert!(!matches(&with_redirects(&["http://service/a/c"]), Some(&rule)).unwrap());
    }

    #[test]
    fn ignores_unparseable_redirect_urls() {
        let rule = ResponseRule {
            redirect_path: Some("/sign-in/*".into()),
            ..empty_rule()
        };
        assert!(!matches(&with_redirects(&["not a url"]), Some(&rule)).unwrap());
    }

    // ---- auth errors --------------------------------------------------------

    #[test]
    fn status_401_is_an_auth_error() {
        assert!(is_auth_error(&reply(401), &config()).unwrap());
        assert!(!is_auth_error(&reply(200), &config()).unwrap());
        assert!(!is_auth_error(&reply(403), &config()).unwrap());
    }

    #[test]
    fn invalid_session_rule_is_an_auth_error() {
        let config = AuthConfig {
            invalid_session: Some(ResponseRule {
                statuses: Some(vec![419]),
                ..empty_rule()
            }),
            ..config()
        };
        assert!(is_auth_error(&reply(419), &config).unwrap());
        assert!(!is_auth_error(&reply(400), &config).unwrap());
    }

    #[test]
    fn html_instead_of_json_is_an_auth_error_only_when_json_is_expected() {
        let mut response = reply(200);
        response.body = "<html></html>".into();
        let without_expectation = config();
        assert!(!is_auth_error(&response, &without_expectation).unwrap());

        let with_expectation = AuthConfig {
            expect_json: Some(true),
            ..config()
        };
        assert!(is_auth_error(&response, &with_expectation).unwrap());
    }
}
