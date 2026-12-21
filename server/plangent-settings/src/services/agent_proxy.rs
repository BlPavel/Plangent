//! Agent-proxy configuration: URL/PEM validation and encrypted storage.

use std::sync::OnceLock;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use percent_encoding::percent_decode_str;
use plangent_platform::secrets::{SecretVault, SecretVaultError};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;
use x509_parser::pem::parse_x509_pem;

use crate::models::{
    AgentProxySettings, ProxyConnection, SavedAgentProxy, SettingsError, SettingsResult,
};
use crate::repositories::{AgentRuntimeGuard, SettingsRepository};

/// Key of the proxy row in `app_settings`.
pub const AGENT_PROXY_KEY: &str = "agent-proxy";
/// Maximum PEM bundle length in bytes.
const MAX_CA_BYTES: usize = 65_536;
/// Maximum SOCKS5 credential length in bytes.
const MAX_SOCKS_CREDENTIAL_BYTES: usize = 255;

/// Stored shape of the proxy row (`app_settings['agent-proxy']`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct StoredProxy {
    url: String,
    username: String,
    secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ca: Option<String>,
}

impl StoredProxy {
    fn public(&self) -> AgentProxySettings {
        AgentProxySettings {
            url: self.url.clone(),
            username: self.username.clone(),
            has_password: !self.secret.is_empty(),
            ca: self.ca.clone(),
        }
    }
}

fn validation(message: impl Into<String>) -> SettingsError {
    SettingsError::Validation {
        message: message.into(),
    }
}

fn stored(repo: &dyn SettingsRepository) -> SettingsResult<StoredProxy> {
    let Some(setting) = repo.read(AGENT_PROXY_KEY)? else {
        return Ok(StoredProxy::default());
    };
    // Node lets `JSON.parse` failures escape as an unexpected server error.
    serde_json::from_str(&setting.value).map_err(|error| SettingsError::Internal {
        message: error.to_string(),
    })
}

fn connection(value: &StoredProxy, vault: &dyn SecretVault) -> SettingsResult<ProxyConnection> {
    if value.url.is_empty() {
        return Err(validation(
            "Для агента включён прокси. Сначала настройте его в «Настройки → Агенты → Прокси для агентов».",
        ));
    }
    let password = if value.secret.is_empty() {
        String::new()
    } else {
        let blob = BASE64.decode(value.secret.as_bytes()).map_err(|_| {
            SettingsError::VaultUnavailable {
                message: SecretVaultError.to_string(),
            }
        })?;
        vault.decrypt(&blob)?
    };
    Ok(ProxyConnection {
        url: value.url.clone(),
        username: value.username.clone(),
        password,
        ca: value.ca.clone(),
    })
}

/// Public proxy settings (without the password).
pub fn agent_proxy_settings(repo: &dyn SettingsRepository) -> SettingsResult<AgentProxySettings> {
    Ok(stored(repo)?.public())
}

/// Decrypted proxy connection for the loopback gateway.
pub fn agent_proxy_connection(
    repo: &dyn SettingsRepository,
    vault: &dyn SecretVault,
) -> SettingsResult<ProxyConnection> {
    let value = stored(repo)?;
    connection(&value, vault)
}

fn pem_certificate_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"(?s)-----BEGIN CERTIFICATE-----.+?-----END CERTIFICATE-----")
            .expect("PEM certificate pattern is valid")
    })
}

fn validate_ca(ca: &str) -> SettingsResult<()> {
    let message = "Укажите сертификат CA в формате PEM, без закрытого ключа";
    if ca.len() > MAX_CA_BYTES {
        return Err(validation(message));
    }
    let regex = pem_certificate_regex();
    let certificates: Vec<&str> = regex.find_iter(ca).map(|found| found.as_str()).collect();
    if certificates.is_empty() || !regex.replace_all(ca, "").trim().is_empty() {
        return Err(validation(message));
    }
    for certificate in certificates {
        let (rest, pem) =
            parse_x509_pem(certificate.as_bytes()).map_err(|_| validation(message))?;
        if !rest.is_empty() || pem.label != "CERTIFICATE" {
            return Err(validation(message));
        }
        pem.parse_x509().map_err(|_| validation(message))?;
    }
    Ok(())
}

fn decode_credentials(encoded: &str) -> SettingsResult<String> {
    // Node decodes userinfo with `decodeURIComponent`, which rejects malformed
    // `%` escapes; `percent_decode_str` alone leaves them untouched.
    let bytes = encoded.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let escape = bytes.get(index + 1..index + 3);
            if !escape.is_some_and(|escape| escape.iter().all(u8::is_ascii_hexdigit)) {
                return Err(validation("Некорректные учётные данные прокси"));
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    percent_decode_str(encoded)
        .decode_utf8()
        .map(|decoded| decoded.into_owned())
        .map_err(|_| validation("Некорректные учётные данные прокси"))
}

fn normalize_url(
    raw: &str,
    username: &mut Option<String>,
    password: &mut Option<String>,
) -> SettingsResult<String> {
    let mut parsed = Url::parse(raw)
        .map_err(|_| validation("Укажите адрес с протоколом: http://, https:// или socks5://"))?;
    if !["http", "https", "socks5", "socks5h"].contains(&parsed.scheme())
        || parsed.host_str().unwrap_or_default().is_empty()
        || !["", "/"].contains(&parsed.path())
        || parsed.query().is_some_and(|query| !query.is_empty())
        || parsed
            .fragment()
            .is_some_and(|fragment| !fragment.is_empty())
    {
        return Err(validation(
            "Поддерживаются HTTP, HTTPS и SOCKS5: укажите только сервер и порт",
        ));
    }
    if username.as_deref().unwrap_or_default().is_empty() {
        *username = Some(decode_credentials(parsed.username())?);
    }
    if password.is_none() && !parsed.password().unwrap_or_default().is_empty() {
        *password = Some(decode_credentials(parsed.password().unwrap_or_default())?);
    }
    let credentials_message = || validation("Некорректные учётные данные прокси");
    parsed.set_username("").map_err(|_| credentials_message())?;
    parsed
        .set_password(None)
        .map_err(|_| credentials_message())?;
    parsed.set_path("");
    parsed.set_query(None);
    parsed.set_fragment(None);
    let normalized = parsed.to_string();
    Ok(normalized
        .strip_suffix('/')
        .unwrap_or(&normalized)
        .to_string())
}

fn read_string<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key).and_then(Value::as_str)
}

/// Validates input, encrypts the password and stores the proxy settings.
///
/// After the row is written, notifies the runtime guard synchronously so the
/// proxy gateway closes tunnels using the previous upstream configuration.
pub fn save_agent_proxy(
    repo: &dyn SettingsRepository,
    vault: &dyn SecretVault,
    guard: &dyn AgentRuntimeGuard,
    input: &Value,
) -> SettingsResult<SavedAgentProxy> {
    let object = match input {
        Value::Object(object) => object,
        _ => return Err(validation("Некорректные настройки прокси")),
    };
    let Some(raw_url) = read_string(object, "url") else {
        return Err(validation(
            "Адрес, логин, пароль и сертификат должны быть строками",
        ));
    };
    for key in ["username", "password", "ca"] {
        if object.get(key).is_some_and(|value| !value.is_string()) {
            return Err(validation(
                "Адрес, логин, пароль и сертификат должны быть строками",
            ));
        }
    }

    let mut url = raw_url.trim().to_string();
    let mut username = read_string(object, "username").map(str::to_string);
    let mut password = read_string(object, "password").map(str::to_string);
    let previous = stored(repo)?;
    let ca = if url.is_empty() {
        String::new()
    } else {
        read_string(object, "ca")
            .map(str::to_string)
            .or_else(|| previous.ca.clone())
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    if !ca.is_empty() {
        validate_ca(&ca)?;
    }

    if url.is_empty() {
        username = Some(String::new());
        password = Some(String::new());
    } else {
        url = normalize_url(&url, &mut username, &mut password)?;
        let username_value = username.as_deref().unwrap_or_default();
        let password_value = password.as_deref().unwrap_or_default();
        if username_value.contains(['\r', '\n', '\0'])
            || password_value.contains(['\r', '\n', '\0'])
        {
            return Err(validation("Некорректные учётные данные прокси"));
        }
        if url.starts_with("socks")
            && (username_value.len() > MAX_SOCKS_CREDENTIAL_BYTES
                || (password.is_some() && password_value.len() > MAX_SOCKS_CREDENTIAL_BYTES))
        {
            return Err(validation(
                "Логин и пароль SOCKS5 не должны превышать 255 байт",
            ));
        }
    }

    let username = username.unwrap_or_default();
    let keep_secret = url == previous.url && username == previous.username;
    let secret = match password.as_deref() {
        None if keep_secret => previous.secret.clone(),
        None => String::new(),
        Some("") => String::new(),
        Some(password) => BASE64.encode(vault.encrypt(password)?),
    };
    let value = StoredProxy {
        url,
        username,
        secret,
        ca: (!ca.is_empty()).then_some(ca),
    };
    let upstream = if value.url.is_empty() {
        None
    } else {
        Some(connection(&value, vault)?)
    };
    let encoded = serde_json::to_string(&value).map_err(|error| SettingsError::Internal {
        message: error.to_string(),
    })?;
    repo.write(AGENT_PROXY_KEY, &encoded)?;
    guard.on_proxy_config_changed(upstream.clone())?;
    Ok(SavedAgentProxy {
        settings: value.public(),
        connection: upstream,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::NoopAgentRuntimeGuard;
    use crate::test_support::{memory_repository, MockAgentRuntimeGuard};
    use plangent_platform::secrets::InMemoryVault;
    use serde_json::json;

    const TEST_CERTIFICATE: &str = r#"-----BEGIN CERTIFICATE-----
MIIDFzCCAf+gAwIBAgIUWdEBLdQYyVnW6yXy2oN62b1PYFYwDQYJKoZIhvcNAQEL
BQAwGzEZMBcGA1UEAwwQUGxhbmdlbnQgVGVzdCBDQTAeFw0yNjEyMTYwODUyMjNa
Fw0zNjEyMTMwODUyMjNaMBsxGTAXBgNVBAMMEFBsYW5nZW50IFRlc3QgQ0EwggEi
MA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQDtqs/zpYimbRcc6JPlgXGWnLPO
Ozm2okrPRfavCSyKYVwg+lFcHJPyOHo6He9AJCuB0o/2RFzCjSehNTD7qzRFhHe+
qTFp3ezGNsTI3Ce8vQ/oK8j1VB9vfxl3XQEtn6B/k1disgQfpHrVmnKkRrgYPGFV
5qwLkjdRdaqaGcLABqMYos16Gv32xf60ENdzUpc+qK6o6/lyo/GpD8YWGPzQfZ+/
hrIKCUQxzeCZnB1Ab58U7jxiJTYbjkYW/aNkoyLz662WysjX2xt7TwZGgonH00Ds
/HXY8MRM+5ZvMNw0nFnmzfD/n7kUdjr0rLpfdAlyATyggr/Q1nkj/u3Mcw63AgMB
AAGjUzBRMB0GA1UdDgQWBBSB/4xTn4NrDonc0dAakX3/rxfkAjAfBgNVHSMEGDAW
gBSB/4xTn4NrDonc0dAakX3/rxfkAjAPBgNVHRMBAf8EBTADAQH/MA0GCSqGSIb3
DQEBCwUAA4IBAQA7zToW72eV6dBtg01lpdaSksQ8AIFp08H03YzzXOkXF9gHXciy
CjPnsuPANPDytlNteyCH76aE9jY3kAkYJhAbKMVQGi0dR3HrLSK6hwKorKUyxgpt
damuMPtuoQ5/kumwpz1dbGVxA+FVq1RHWyLSmqSNlTGzlxWyT7z/dO+rk+IMG3YC
KffZDrWz+ThL9dgCoZAkb6hA0mRuKazCx9xAsdlWaY009c5Zu6x7ge9vQBQuUwkM
90kJb002sUHqt+2Ns7oZrJpTc9YQxYE9a51qUfteG41FlLoZBuCINR9uogQYYX1Q
XfycR3haZYOrDjdoDzHUO8veGe+X/4u8q6R5
-----END CERTIFICATE-----
"#;

    fn save(
        repo: &dyn SettingsRepository,
        vault: &dyn SecretVault,
        value: Value,
    ) -> SettingsResult<SavedAgentProxy> {
        save_agent_proxy(repo, vault, &NoopAgentRuntimeGuard, &value)
    }

    #[test]
    fn notifies_the_runtime_guard_when_proxy_is_saved_and_cleared() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        let guard = MockAgentRuntimeGuard::new();
        let saved = save_agent_proxy(
            repo.as_ref(),
            &vault,
            &guard,
            &json!({
                "url": "http://proxy.example:3128",
                "username": "alice",
                "password": "secret",
            }),
        )
        .expect("save");
        let calls = guard.proxy_calls();
        assert_eq!(calls.len(), 1);
        let connection = calls[0].as_ref().expect("configured connection");
        assert_eq!(connection.url, "http://proxy.example:3128");
        assert_eq!(connection.username, "alice");
        assert_eq!(connection.password, "secret");
        assert_eq!(saved.connection.as_ref(), Some(connection));

        let cleared =
            save_agent_proxy(repo.as_ref(), &vault, &guard, &json!({ "url": "" })).expect("clear");
        assert_eq!(cleared.connection, None);
        let calls = guard.proxy_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1], None);

        // Rejected input never reaches the guard.
        assert!(
            save_agent_proxy(repo.as_ref(), &vault, &guard, &json!({ "url": "invalid" })).is_err()
        );
        assert_eq!(guard.proxy_calls().len(), 2);
    }

    #[test]
    fn reads_empty_settings_before_configuration() {
        let repo = memory_repository();
        assert_eq!(
            agent_proxy_settings(repo.as_ref()).expect("settings"),
            AgentProxySettings::default()
        );
    }

    #[test]
    fn saves_url_username_and_encrypted_password() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        let saved = save(
            repo.as_ref(),
            &vault,
            json!({
                "url": "http://proxy.example:3128",
                "username": "alice",
                "password": "secret",
            }),
        )
        .expect("save");
        assert_eq!(saved.settings.url, "http://proxy.example:3128");
        assert_eq!(saved.settings.username, "alice");
        assert!(saved.settings.has_password);
        assert_eq!(saved.settings.ca, None);
        assert_eq!(
            saved.connection.as_ref().expect("connection").password,
            "secret"
        );
        assert_eq!(
            agent_proxy_settings(repo.as_ref()).expect("settings"),
            saved.settings
        );

        let row = repo.read(AGENT_PROXY_KEY).expect("row").expect("stored");
        let stored: StoredProxy = serde_json::from_str(&row.value).expect("json");
        assert!(!stored.secret.is_empty());
        assert_ne!(stored.secret, "secret");
        assert_eq!(
            agent_proxy_connection(repo.as_ref(), &vault)
                .expect("connection")
                .password,
            "secret"
        );
    }

    #[test]
    fn keeps_the_password_for_the_same_address_and_username() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        save(
            repo.as_ref(),
            &vault,
            json!({
                "url": "http://proxy.example:3128",
                "username": "alice",
                "password": "secret",
            }),
        )
        .expect("save");
        let first = repo.read(AGENT_PROXY_KEY).unwrap().unwrap().value;
        let kept = save(
            repo.as_ref(),
            &vault,
            json!({ "url": "http://proxy.example:3128", "username": "alice" }),
        )
        .expect("save");
        assert!(kept.settings.has_password);
        assert_eq!(
            agent_proxy_connection(repo.as_ref(), &vault)
                .unwrap()
                .password,
            "secret"
        );
        let second = repo.read(AGENT_PROXY_KEY).unwrap().unwrap().value;
        let first: Value = serde_json::from_str(&first).unwrap();
        let second: Value = serde_json::from_str(&second).unwrap();
        assert_eq!(first["secret"], second["secret"]);
    }

    #[test]
    fn clears_the_password_when_the_address_or_username_changes() {
        for next in [
            json!({ "url": "http://other.example:3128", "username": "alice" }),
            json!({ "url": "http://proxy.example:3128", "username": "bob" }),
            json!({ "url": "http://proxy.example:3128", "username": "alice", "password": "" }),
        ] {
            let repo = memory_repository();
            let vault = InMemoryVault::new();
            save(
                repo.as_ref(),
                &vault,
                json!({
                    "url": "http://proxy.example:3128",
                    "username": "alice",
                    "password": "secret",
                }),
            )
            .expect("save");
            let saved = save(repo.as_ref(), &vault, next.clone()).expect("save");
            assert!(!saved.settings.has_password, "{next}");
            assert_eq!(saved.connection.unwrap().password, "", "{next}");
        }
    }

    #[test]
    fn replaces_the_password_when_a_new_one_is_given() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        save(
            repo.as_ref(),
            &vault,
            json!({ "url": "http://proxy.example:3128", "password": "first" }),
        )
        .expect("save");
        save(
            repo.as_ref(),
            &vault,
            json!({ "url": "http://proxy.example:3128", "password": "second" }),
        )
        .expect("save");
        assert_eq!(
            agent_proxy_connection(repo.as_ref(), &vault)
                .unwrap()
                .password,
            "second"
        );
    }

    #[test]
    fn clearing_the_url_clears_the_password_and_ca() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        save(
            repo.as_ref(),
            &vault,
            json!({
                "url": "https://proxy.example:3128",
                "username": "alice",
                "password": "secret",
                "ca": TEST_CERTIFICATE,
            }),
        )
        .expect("save");
        let saved = save(
            repo.as_ref(),
            &vault,
            json!({ "url": "", "ca": TEST_CERTIFICATE }),
        )
        .expect("clear");
        assert_eq!(saved.settings, AgentProxySettings::default());
        assert_eq!(saved.connection, None);
        let error = agent_proxy_connection(repo.as_ref(), &vault).expect_err("no url");
        assert_eq!(
            error.to_string(),
            "Для агента включён прокси. Сначала настройте его в «Настройки → Агенты → Прокси для агентов»."
        );
        assert!(matches!(error, SettingsError::Validation { .. }));
    }

    #[test]
    fn accepts_http_https_and_socks_addresses() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        for (url, expected) in [
            ("http://proxy.example:3128", "http://proxy.example:3128"),
            ("https://proxy.example", "https://proxy.example"),
            ("http://proxy.example/", "http://proxy.example"),
            ("socks5://proxy.example:1080", "socks5://proxy.example:1080"),
            (
                "socks5h://proxy.example:1080",
                "socks5h://proxy.example:1080",
            ),
        ] {
            let saved = save(repo.as_ref(), &vault, json!({ "url": url })).expect(url);
            assert_eq!(saved.settings.url, expected, "{url}");
        }
    }

    #[test]
    fn rejects_invalid_addresses() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        for url in [
            "proxy.example:3128",
            "ftp://proxy.example:3128",
            "http://proxy.example:3128/path",
            "http://proxy.example:3128?query=1",
            "http://proxy.example:3128#fragment",
            "http://",
            "://proxy.example",
        ] {
            let error = save(repo.as_ref(), &vault, json!({ "url": url })).expect_err(url);
            assert!(matches!(error, SettingsError::Validation { .. }), "{url}");
        }
    }

    #[test]
    fn removes_credentials_from_the_address_and_decodes_them() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        let saved = save(
            repo.as_ref(),
            &vault,
            json!({ "url": "http://alice:p%40ss@proxy.example:3128" }),
        )
        .expect("save");
        assert_eq!(saved.settings.url, "http://proxy.example:3128");
        assert_eq!(saved.settings.username, "alice");
        let connection = saved.connection.expect("connection");
        assert_eq!(connection.username, "alice");
        assert_eq!(connection.password, "p@ss");

        // An explicit username and password win over the URL credentials.
        let explicit = save(
            repo.as_ref(),
            &vault,
            json!({
                "url": "http://url-user:url-pass@proxy.example:3128",
                "username": "explicit-user",
                "password": "explicit-pass",
            }),
        )
        .expect("save");
        assert_eq!(explicit.settings.username, "explicit-user");
        assert_eq!(explicit.connection.unwrap().password, "explicit-pass");
    }

    #[test]
    fn rejects_malformed_credentials() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        for value in [
            json!({ "url": "http://proxy.example", "username": "bad\nname" }),
            json!({ "url": "http://proxy.example", "password": "bad\0pass" }),
            json!({ "url": "http://proxy.example", "username": "bad\rname" }),
            json!({ "url": "http://%zz@proxy.example" }),
        ] {
            let error = save(repo.as_ref(), &vault, value).expect_err("credentials");
            assert!(matches!(error, SettingsError::Validation { .. }));
        }
    }

    #[test]
    fn limits_socks_credentials_to_255_bytes() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        let allowed = "a".repeat(255);
        save(
            repo.as_ref(),
            &vault,
            json!({ "url": "socks5://proxy.example", "username": allowed }),
        )
        .expect("255 bytes");
        for value in [
            json!({ "url": "socks5://proxy.example", "username": "a".repeat(256) }),
            json!({
                "url": "socks5h://proxy.example",
                "password": "p".repeat(256),
            }),
        ] {
            let error = save(repo.as_ref(), &vault, value).expect_err("too long");
            assert_eq!(
                error.to_string(),
                "Логин и пароль SOCKS5 не должны превышать 255 байт"
            );
        }
        // HTTP credentials are not limited by the SOCKS rule.
        save(
            repo.as_ref(),
            &vault,
            json!({ "url": "http://proxy.example", "username": "a".repeat(256) }),
        )
        .expect("http credentials");
    }

    #[test]
    fn validates_the_ca_certificate() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        let saved = save(
            repo.as_ref(),
            &vault,
            json!({
                "url": "https://proxy.example:3128",
                "ca": TEST_CERTIFICATE,
            }),
        )
        .expect("valid pem");
        assert_eq!(saved.settings.ca.as_deref(), Some(TEST_CERTIFICATE.trim()));

        let bundle = format!("{TEST_CERTIFICATE}{TEST_CERTIFICATE}");
        save(
            repo.as_ref(),
            &vault,
            json!({ "url": "https://proxy.example", "ca": bundle }),
        )
        .expect("two certificates");
    }

    #[test]
    fn rejects_invalid_ca_bundles() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        let private_key = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----";
        let invalid_der = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----";
        for ca in [
            "not a certificate".to_string(),
            private_key.to_string(),
            format!("{TEST_CERTIFICATE}{private_key}"),
            format!("junk{TEST_CERTIFICATE}"),
            invalid_der.to_string(),
            "x".repeat(MAX_CA_BYTES + 1),
        ] {
            let error = save(
                repo.as_ref(),
                &vault,
                json!({ "url": "https://proxy.example", "ca": ca }),
            )
            .expect_err("invalid ca");
            assert_eq!(
                error.to_string(),
                "Укажите сертификат CA в формате PEM, без закрытого ключа"
            );
        }
    }

    #[test]
    fn keeps_the_previous_ca_when_the_field_is_omitted() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        save(
            repo.as_ref(),
            &vault,
            json!({ "url": "https://proxy.example", "ca": TEST_CERTIFICATE }),
        )
        .expect("save");
        let saved = save(
            repo.as_ref(),
            &vault,
            json!({ "url": "https://proxy.example" }),
        )
        .expect("save");
        assert!(saved.settings.ca.is_some());
        // An explicit empty string removes the CA.
        let cleared = save(
            repo.as_ref(),
            &vault,
            json!({ "url": "https://proxy.example", "ca": "" }),
        )
        .expect("save");
        assert_eq!(cleared.settings.ca, None);
    }

    #[test]
    fn rejects_invalid_input_shapes() {
        let repo = memory_repository();
        let vault = InMemoryVault::new();
        for value in [json!(null), json!([]), json!("proxy"), json!({})] {
            let error = save(repo.as_ref(), &vault, value).expect_err("shape");
            assert!(matches!(error, SettingsError::Validation { .. }));
        }
        for value in [
            json!({ "url": 1 }),
            json!({ "url": "http://proxy.example", "username": 1 }),
            json!({ "url": "http://proxy.example", "password": false }),
            json!({ "url": "http://proxy.example", "ca": [] }),
        ] {
            let error = save(repo.as_ref(), &vault, value).expect_err("types");
            assert_eq!(
                error.to_string(),
                "Адрес, логин, пароль и сертификат должны быть строками"
            );
        }
    }

    #[test]
    fn rejects_corrupt_stored_rows() {
        let repo = memory_repository();
        repo.write(AGENT_PROXY_KEY, "not json").expect("write");
        let error = agent_proxy_settings(repo.as_ref()).expect_err("corrupt");
        assert!(matches!(error, SettingsError::Internal { .. }));
        assert_eq!(error.status(), 500);
    }

    #[test]
    fn maps_vault_failures_to_vault_unavailable() {
        struct UnavailableVault;
        impl SecretVault for UnavailableVault {
            fn kind(&self) -> plangent_platform::secrets::VaultKind {
                plangent_platform::secrets::VaultKind::InMemory
            }
            fn is_available(&self) -> bool {
                false
            }
            fn encrypt(&self, _plain: &str) -> plangent_platform::secrets::SecretResult<Vec<u8>> {
                Err(SecretVaultError)
            }
            fn decrypt(&self, _blob: &[u8]) -> plangent_platform::secrets::SecretResult<String> {
                Err(SecretVaultError)
            }
        }
        let repo = memory_repository();
        let error = save(
            repo.as_ref(),
            &UnavailableVault,
            json!({ "url": "http://proxy.example", "password": "secret" }),
        )
        .expect_err("vault");
        assert!(matches!(error, SettingsError::VaultUnavailable { .. }));
        assert_eq!(agent_proxy_settings(repo.as_ref()).unwrap().url, "");
    }
}
