//! Agent proxy domain: loopback gateway, upstream tunneling, environment
//! resolution and connectivity diagnostics.

pub mod auth;
pub mod env;
pub mod gateway;
pub mod http;
pub mod socks5;
pub mod stream;
pub mod tls;
pub mod tunnel;

pub use auth::LocalCredentials;
pub use env::{
    agent_cli_path, agent_env, cli_bin_dirs, codex_proxy_config, enforce_agent_proxy,
    resolved_agent_env, ResolvedAgentEnvRequest,
};
pub use gateway::ProxyGateway;
pub use tunnel::{connect_through_proxy, PROXY_UNAVAILABLE_MESSAGE};

use crate::models::{AgentProxyCheck, ProxyCheckTarget, UpstreamProxyConfig};

/// Production diagnostic targets of `check_agent_proxy`.
pub const DEFAULT_PROXY_CHECK_TARGETS: [(&str, u16); 2] =
    [("api.openai.com", 443), ("api.anthropic.com", 443)];

/// Checks connectivity to each target through the configured upstream proxy.
///
/// Diagnostic connections are isolated: each one dials the supplied
/// configuration independently, is closed after the check and never
/// reconfigures or aborts active tunnels of [`ProxyGateway`]. Error messages
/// are safe strings without corporate credentials.
pub async fn check_agent_proxy(
    connection: &UpstreamProxyConfig,
    targets: &[(&str, u16)],
) -> AgentProxyCheck {
    let mut results = Vec::with_capacity(targets.len());
    for (host, port) in targets {
        match connect_through_proxy(connection, host, *port).await {
            Ok(mut stream) => {
                let _ = tokio::io::AsyncWriteExt::shutdown(&mut stream).await;
                results.push(ProxyCheckTarget {
                    host: (*host).to_string(),
                    ok: true,
                    error: None,
                });
            }
            Err(error) => results.push(ProxyCheckTarget {
                host: (*host).to_string(),
                ok: false,
                error: Some(error.to_string()),
            }),
        }
    }
    let ok = results.iter().all(|target| target.ok);
    AgentProxyCheck { ok, results }
}
