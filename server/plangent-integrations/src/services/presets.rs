//! Built-in connection templates.
//!
//! Ported from `server/core/integrations/presets.ts`. Presets are copied into
//! settings on save; editing a shipped preset never rewrites saved connections.
//! Templates contain configuration only, never secrets.

use serde_json::{json, Map, Value};

use crate::models::{
    AuthConfig, AuthStrategy, CheckDetail, CheckResultKey, HeaderRule, IntegrationPreset,
    ResponseRule,
};

/// Returns the three built-in presets in their shipped order.
pub fn list_presets() -> Vec<IntegrationPreset> {
    vec![atlassian_server_dc(), gitlab_token(), github_token()]
}

fn base_config(check_path: &str) -> AuthConfig {
    AuthConfig {
        check_path: check_path.to_string(),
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

fn empty_rule() -> ResponseRule {
    ResponseRule {
        statuses: None,
        redirect_path: None,
        header: None,
        html_instead_of_json: None,
    }
}

fn string_map(entries: &[(&str, &str)]) -> Map<String, Value> {
    entries
        .iter()
        .map(|(key, value)| (key.to_string(), Value::String(value.to_string())))
        .collect()
}

fn atlassian_server_dc() -> IntegrationPreset {
    IntegrationPreset {
        id: "atlassian-server-dc".to_string(),
        name: "Atlassian Server/DC".to_string(),
        description: "Для Confluence/Jira Server и Data Center с обычной формой входа; не для Cloud и SSO. Для Jira измените путь проверки пользователя и поле имени.".to_string(),
        auth_strategy: AuthStrategy::Auto,
        auth_config: AuthConfig {
            user_path: Some("displayName".to_string()),
            expect_json: Some(true),
            strategies: Some(json!(["basic", "form"])),
            login_path: Some("/dologin.action".to_string()),
            username_field: Some(json!("os_username")),
            password_field: Some(json!("os_password")),
            fields: Some(string_map(&[("os_destination", "/"), ("login", "Log in")])),
            headers: Some(string_map(&[("X-Atlassian-Token", "no-check")])),
            invalid_password: Some(ResponseRule {
                header: Some(HeaderRule {
                    name: "X-Seraph-LoginReason".to_string(),
                    value: "AUTHENTICATED_FAILED".to_string(),
                }),
                ..empty_rule()
            }),
            invalid_session: Some(ResponseRule {
                redirect_path: Some("/login.action*".to_string()),
                html_instead_of_json: Some(true),
                ..empty_rule()
            }),
            ..base_config("/rest/api/user/current")
        },
        code_host: None,
    }
}

fn gitlab_token() -> IntegrationPreset {
    IntegrationPreset {
        id: "gitlab-token".to_string(),
        name: "GitLab (токен)".to_string(),
        description: "GitLab API через PAT с правами api. Git настраивается отдельно.".to_string(),
        auth_strategy: AuthStrategy::Token,
        auth_config: AuthConfig {
            user_path: Some("name".to_string()),
            expect_json: Some(true),
            token_header: Some("PRIVATE-TOKEN".to_string()),
            token_prefix: Some(String::new()),
            check_details: Some(vec![
                CheckDetail {
                    path: "/api/v4/version".to_string(),
                    value_path: "version".to_string(),
                    result_key: CheckResultKey::Version,
                    label: "GitLab".to_string(),
                },
                CheckDetail {
                    path: "/api/v4/personal_access_tokens/self".to_string(),
                    value_path: "expires_at".to_string(),
                    result_key: CheckResultKey::TokenExpiresAt,
                    label: "Токен до".to_string(),
                },
            ]),
            ..base_config("/api/v4/user")
        },
        code_host: Some("gitlab".to_string()),
    }
}

fn github_token() -> IntegrationPreset {
    IntegrationPreset {
        id: "github-token".to_string(),
        name: "GitHub (токен)".to_string(),
        description: "GitHub API (github.com) через PAT с правом repo: создание Pull Request. Git настраивается отдельно.".to_string(),
        auth_strategy: AuthStrategy::Token,
        auth_config: AuthConfig {
            user_path: Some("login".to_string()),
            expect_json: Some(true),
            token_header: Some("Authorization".to_string()),
            token_prefix: Some("Bearer ".to_string()),
            headers: Some(string_map(&[
                ("Accept", "application/vnd.github+json"),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ])),
            ..base_config("/user")
        },
        code_host: Some("github".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AuthStrategy;
    use crate::services::validation::validate_auth_config;
    use serde_json::json;

    #[test]
    fn lists_three_presets_in_shipped_order() {
        let presets = list_presets();
        let ids: Vec<&str> = presets.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["atlassian-server-dc", "gitlab-token", "github-token"]);
    }

    #[test]
    fn preset_json_matches_the_node_templates() {
        let presets = list_presets();
        assert_eq!(
            serde_json::to_value(&presets).unwrap(),
            json!([
                {
                    "id": "atlassian-server-dc",
                    "name": "Atlassian Server/DC",
                    "description": "Для Confluence/Jira Server и Data Center с обычной формой входа; не для Cloud и SSO. Для Jira измените путь проверки пользователя и поле имени.",
                    "auth_strategy": "auto",
                    "auth_config": {
                        "check_path": "/rest/api/user/current",
                        "user_path": "displayName",
                        "expect_json": true,
                        "strategies": ["basic", "form"],
                        "login_path": "/dologin.action",
                        "username_field": "os_username",
                        "password_field": "os_password",
                        "fields": { "os_destination": "/", "login": "Log in" },
                        "headers": { "X-Atlassian-Token": "no-check" },
                        "invalid_password": { "header": { "name": "X-Seraph-LoginReason", "value": "AUTHENTICATED_FAILED" } },
                        "invalid_session": { "redirect_path": "/login.action*", "html_instead_of_json": true }
                    }
                },
                {
                    "id": "gitlab-token",
                    "name": "GitLab (токен)",
                    "description": "GitLab API через PAT с правами api. Git настраивается отдельно.",
                    "auth_strategy": "token",
                    "auth_config": {
                        "check_path": "/api/v4/user",
                        "user_path": "name",
                        "expect_json": true,
                        "token_header": "PRIVATE-TOKEN",
                        "token_prefix": "",
                        "check_details": [
                            { "path": "/api/v4/version", "value_path": "version", "result_key": "version", "label": "GitLab" },
                            { "path": "/api/v4/personal_access_tokens/self", "value_path": "expires_at", "result_key": "token_expires_at", "label": "Токен до" }
                        ]
                    },
                    "code_host": "gitlab"
                },
                {
                    "id": "github-token",
                    "name": "GitHub (токен)",
                    "description": "GitHub API (github.com) через PAT с правом repo: создание Pull Request. Git настраивается отдельно.",
                    "auth_strategy": "token",
                    "auth_config": {
                        "check_path": "/user",
                        "user_path": "login",
                        "expect_json": true,
                        "token_header": "Authorization",
                        "token_prefix": "Bearer ",
                        "headers": { "Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28" }
                    },
                    "code_host": "github"
                }
            ])
        );
    }

    #[test]
    fn preset_code_hosts_and_strategies() {
        let presets = list_presets();
        assert_eq!(presets[0].code_host, None);
        assert_eq!(presets[0].auth_strategy, AuthStrategy::Auto);
        assert_eq!(presets[1].code_host.as_deref(), Some("gitlab"));
        assert_eq!(presets[1].auth_strategy, AuthStrategy::Token);
        assert_eq!(presets[2].code_host.as_deref(), Some("github"));
        assert_eq!(presets[2].auth_strategy, AuthStrategy::Token);
    }

    #[test]
    fn every_preset_config_passes_validation() {
        for preset in list_presets() {
            let config = serde_json::to_value(&preset.auth_config).unwrap();
            validate_auth_config(preset.auth_strategy, &config)
                .unwrap_or_else(|error| panic!("preset {} invalid: {error}", preset.id));
        }
    }
}
