//! Agent-proxy configuration types.

use serde::{Deserialize, Serialize};

/// Public proxy settings; the password itself never crosses the API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProxySettings {
    /// Normalized proxy address (`http`, `https`, `socks5`, `socks5h`).
    pub url: String,
    /// Proxy login.
    pub username: String,
    /// Whether an encrypted password is stored.
    pub has_password: bool,
    /// Optional PEM certificate authorities.
    pub ca: Option<String>,
}

/// Decrypted proxy parameters for the loopback gateway.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyConnection {
    /// Normalized proxy address.
    pub url: String,
    /// Proxy login.
    pub username: String,
    /// Decrypted password; empty when none is stored.
    pub password: String,
    /// Optional PEM certificate authorities.
    pub ca: Option<String>,
}

/// Result of saving the proxy: the public view and the connection for the
/// gateway, when an address is configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAgentProxy {
    /// Public settings returned to the client.
    pub settings: AgentProxySettings,
    /// Decrypted connection to reconfigure the local gateway, when enabled.
    pub connection: Option<ProxyConnection>,
}
