//! Upstream proxy dialing for HTTP, HTTPS (with optional PEM CA), SOCKS5 and
//! SOCKS5h. The only outbound dial is to the configured upstream proxy; there
//! is no direct fallback.

use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::{Host, Url};

use crate::models::{AgentsError, AgentsResult, UpstreamProxyConfig};

use super::http::{
    basic_authorization, classify_connect_response, format_authority, ConnectResponse,
    MAX_HEADER_BYTES,
};
use super::socks5::{
    connect_reply_tail_len, connect_request, greeting, parse_connect_reply_prefix,
    parse_greeting_reply, parse_userpass_reply, userpass_request, AddressKind,
};
use super::stream::{Buffered, TunnelStream};
use super::tls;

const TIMEOUT: Duration = Duration::from_secs(15);

/// Safe external error used for every upstream proxy connection or handshake
/// failure. Upstream responses and URLs may contain credentials, so they are
/// never relayed to agents, logs or callers.
pub const PROXY_UNAVAILABLE_MESSAGE: &str =
    "Прокси недоступен, отклонил соединение или не принял учётные данные";

fn proxy_unavailable() -> AgentsError {
    AgentsError::proxy(PROXY_UNAVAILABLE_MESSAGE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProxyScheme {
    Http,
    Https,
    Socks5,
}

#[derive(Debug)]
struct ParsedProxyUrl {
    scheme: ProxyScheme,
    host: String,
    port: u16,
}

fn parse_proxy_url(url: &str) -> AgentsResult<ParsedProxyUrl> {
    let parsed = Url::parse(url).map_err(|_| AgentsError::proxy("Некорректный адрес прокси"))?;
    let scheme = match parsed.scheme() {
        "http" => ProxyScheme::Http,
        "https" => ProxyScheme::Https,
        "socks5" | "socks5h" => ProxyScheme::Socks5,
        _ => return Err(AgentsError::proxy("Неподдерживаемый протокол прокси")),
    };
    let host = match parsed.host() {
        Some(Host::Domain(domain)) if !domain.is_empty() => domain.to_string(),
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => address.to_string(),
        _ => return Err(AgentsError::proxy("Некорректный адрес прокси")),
    };
    let port = parsed.port().unwrap_or(match scheme {
        ProxyScheme::Http => 80,
        ProxyScheme::Https => 443,
        ProxyScheme::Socks5 => 1080,
    });
    if port == 0 {
        return Err(AgentsError::proxy("Некорректный адрес прокси"));
    }
    Ok(ParsedProxyUrl { scheme, host, port })
}

async fn http_handshake<S>(
    stream: &mut Buffered<S>,
    config: &UpstreamProxyConfig,
    host: &str,
    port: u16,
) -> AgentsResult<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let authority = format_authority(host, port);
    let auth = basic_authorization(&config.username, &config.password)
        .map(|value| format!("Proxy-Authorization: {value}\r\n"))
        .unwrap_or_default();
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n{auth}\r\n");
    stream
        .write_and_flush(request.as_bytes())
        .await
        .map_err(|_| proxy_unavailable())?;
    let head = stream
        .read_head(MAX_HEADER_BYTES)
        .await
        .map_err(|_| proxy_unavailable())?;
    match classify_connect_response(&head) {
        ConnectResponse::Established => Ok(()),
        _ => Err(proxy_unavailable()),
    }
}

async fn socks_handshake<S>(
    stream: &mut Buffered<S>,
    config: &UpstreamProxyConfig,
    host: &str,
    port: u16,
) -> AgentsResult<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let authenticated = !config.username.is_empty() || !config.password.is_empty();
    stream
        .write_and_flush(&greeting(authenticated))
        .await
        .map_err(|_| proxy_unavailable())?;
    let reply = stream
        .read_exact_bytes(2)
        .await
        .map_err(|_| proxy_unavailable())?;
    parse_greeting_reply(&reply, authenticated).map_err(|_| proxy_unavailable())?;
    if authenticated {
        let request = userpass_request(&config.username, &config.password)
            .map_err(|_| proxy_unavailable())?;
        stream
            .write_and_flush(&request)
            .await
            .map_err(|_| proxy_unavailable())?;
        let reply = stream
            .read_exact_bytes(2)
            .await
            .map_err(|_| proxy_unavailable())?;
        parse_userpass_reply(&reply).map_err(|_| proxy_unavailable())?;
    }
    let request = connect_request(host, port).map_err(|_| proxy_unavailable())?;
    stream
        .write_and_flush(&request)
        .await
        .map_err(|_| proxy_unavailable())?;
    let prefix = stream
        .read_exact_bytes(4)
        .await
        .map_err(|_| proxy_unavailable())?;
    let kind = parse_connect_reply_prefix(&prefix).map_err(|_| proxy_unavailable())?;
    let tail_len = match kind {
        AddressKind::Domain => {
            let length = stream
                .read_exact_bytes(1)
                .await
                .map_err(|_| proxy_unavailable())?;
            connect_reply_tail_len(kind, Some(length[0])).map_err(|_| proxy_unavailable())?
        }
        _ => connect_reply_tail_len(kind, None).map_err(|_| proxy_unavailable())?,
    };
    let _ = stream
        .read_exact_bytes(tail_len)
        .await
        .map_err(|_| proxy_unavailable())?;
    Ok(())
}

/// Connects to `host:port` through the configured upstream proxy and returns a
/// tunnel stream with any early tunneled bytes preserved in its read buffer.
pub async fn connect_through_proxy(
    config: &UpstreamProxyConfig,
    host: &str,
    port: u16,
) -> AgentsResult<TunnelStream> {
    let parsed = parse_proxy_url(&config.url)?;
    let tls_setup = match parsed.scheme {
        ProxyScheme::Https => {
            let client_config = tls::client_config(config.ca_cert_pem.as_deref())?;
            let name = tls::server_name(&parsed.host).map_err(|_| proxy_unavailable())?;
            Some((Arc::new(client_config), name))
        }
        _ => None,
    };
    let scheme = parsed.scheme;
    let connect = async move {
        let tcp = TcpStream::connect((parsed.host.as_str(), parsed.port))
            .await
            .map_err(|_| proxy_unavailable())?;
        let _ = tcp.set_nodelay(true);
        match scheme {
            ProxyScheme::Http => {
                let mut stream = Buffered::new(tcp);
                http_handshake(&mut stream, config, host, port).await?;
                Ok(TunnelStream::Plain(stream))
            }
            ProxyScheme::Https => {
                let Some((client_config, name)) = tls_setup else {
                    return Err(proxy_unavailable());
                };
                let connector = TlsConnector::from(client_config);
                let tls_stream = connector
                    .connect(name, tcp)
                    .await
                    .map_err(|_| proxy_unavailable())?;
                let mut stream = Buffered::new(tls_stream);
                http_handshake(&mut stream, config, host, port).await?;
                Ok(TunnelStream::Tls(Box::new(stream)))
            }
            ProxyScheme::Socks5 => {
                let mut stream = Buffered::new(tcp);
                socks_handshake(&mut stream, config, host, port).await?;
                Ok(TunnelStream::Plain(stream))
            }
        }
    };
    match tokio::time::timeout(TIMEOUT, connect).await {
        Ok(result) => result,
        Err(_) => Err(proxy_unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_supported_proxy_schemes_and_default_ports() {
        let http = parse_proxy_url("http://proxy.company").expect("http");
        assert_eq!(http.scheme, ProxyScheme::Http);
        assert_eq!(http.host, "proxy.company");
        assert_eq!(http.port, 80);

        let https = parse_proxy_url("https://proxy.company:8443").expect("https");
        assert_eq!(https.scheme, ProxyScheme::Https);
        assert_eq!(https.port, 8443);

        for scheme in ["socks5", "socks5h"] {
            let socks = parse_proxy_url(&format!("{scheme}://[::1]")).expect("socks");
            assert_eq!(socks.scheme, ProxyScheme::Socks5);
            assert_eq!(socks.host, "::1");
            assert_eq!(socks.port, 1080);
        }
    }

    #[test]
    fn rejects_unsupported_or_malformed_proxy_urls_without_echoing_credentials() {
        for invalid in [
            "socks4://employee:private@proxy:1080",
            "not a url",
            "http://:1080",
        ] {
            let error = parse_proxy_url(invalid).expect_err("invalid url");
            assert_eq!(error.code(), "proxy");
            assert!(!error.to_string().contains("private"));
        }
        let config = UpstreamProxyConfig {
            url: "socks4://proxy:1080".to_string(),
            username: String::new(),
            password: String::new(),
            ca_cert_pem: None,
        };
        let error = connect_through_proxy(&config, "provider.invalid", 443);
        let message = futures_lite_block_on(error)
            .err()
            .expect("unsupported")
            .to_string();
        assert!(!message.contains("private"));
    }

    fn futures_lite_block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(future)
    }
}
