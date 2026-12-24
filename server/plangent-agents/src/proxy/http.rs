//! Minimal HTTP/1.x parsing and framing helpers for the loopback proxy.
//!
//! The gateway accepts authenticated CONNECT tunnels and absolute-form HTTP
//! proxy requests, forwards one request per client connection with
//! `Connection: close`, and streams the response without buffering the body.

use std::net::Ipv6Addr;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use url::{Host, Url};

/// Maximum size of an HTTP header block accepted from clients and upstreams.
pub const MAX_HEADER_BYTES: usize = 16_384;

/// Parsed request head of an HTTP proxy request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHead {
    /// HTTP method.
    pub method: String,
    /// Request target (absolute-form URI or CONNECT authority).
    pub target: String,
    /// HTTP version token.
    pub version: String,
    /// Headers in original order.
    pub headers: Vec<(String, String)>,
}

/// Parsed response head from an origin server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseHead {
    /// HTTP version token.
    pub version: String,
    /// Status code.
    pub status: u16,
    /// Reason phrase.
    pub reason: String,
    /// Headers in original order.
    pub headers: Vec<(String, String)>,
}

/// Validated absolute-form HTTP target of a forward proxy request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardTarget {
    /// Target host without IPv6 brackets.
    pub host: String,
    /// Target port (80 when omitted).
    pub port: u16,
    /// Origin-form path and query.
    pub origin_form: String,
    /// Value of the `Host` header sent to the origin.
    pub host_header: String,
}

/// Message body framing of an HTTP message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyFraming {
    /// Fixed `Content-Length` byte count.
    ContentLength(u64),
    /// `Transfer-Encoding: chunked`.
    Chunked,
    /// Body ends when the connection closes.
    CloseDelimited,
    /// No body is present.
    Empty,
}

/// Classification of an upstream proxy's CONNECT response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectResponse {
    /// `200` status: tunnel established.
    Established,
    /// `407`: upstream proxy authentication failed.
    AuthRequired,
    /// Other non-2xx refusal.
    Refused,
    /// Malformed response.
    Invalid,
}

fn header_token(name: &str) -> Result<(), String> {
    if name.is_empty() || name.bytes().any(|byte| byte <= 32 || byte >= 127) {
        return Err("invalid header name".to_string());
    }
    Ok(())
}

fn parse_header_lines(
    lines: &mut std::str::Split<'_, &str>,
) -> Result<Vec<(String, String)>, String> {
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            return Ok(headers);
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| "malformed header line".to_string())?;
        let name = name.trim();
        header_token(name)?;
        headers.push((name.to_string(), value.trim().to_string()));
    }
    Ok(headers)
}

fn head_text(bytes: &[u8]) -> Result<&str, String> {
    if bytes.len() > MAX_HEADER_BYTES {
        return Err("HTTP header is too large".to_string());
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "invalid HTTP header encoding".to_string())?;
    if !text.ends_with("\r\n\r\n") {
        return Err("incomplete HTTP header".to_string());
    }
    Ok(&text[..text.len() - 4])
}

/// Parses a complete HTTP request head (including the trailing `\r\n\r\n`).
pub fn parse_request_head(bytes: &[u8]) -> Result<RequestHead, String> {
    let head = head_text(bytes)?;
    let mut lines = head.split("\r\n");
    let start = lines
        .next()
        .ok_or_else(|| "missing request line".to_string())?;
    let mut parts = start.split(' ');
    let method = parts
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing request method".to_string())?;
    let target = parts
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing request target".to_string())?;
    let version = parts
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing HTTP version".to_string())?;
    if parts.next().is_some() {
        return Err("unexpected request line fields".to_string());
    }
    if !version.starts_with("HTTP/1.") {
        return Err("unsupported HTTP version".to_string());
    }
    let headers = parse_header_lines(&mut lines)?;
    Ok(RequestHead {
        method: method.to_string(),
        target: target.to_string(),
        version: version.to_string(),
        headers,
    })
}

/// Parses a complete HTTP response head (including the trailing `\r\n\r\n`).
pub fn parse_response_head(bytes: &[u8]) -> Result<ResponseHead, String> {
    let head = head_text(bytes)?;
    let mut lines = head.split("\r\n");
    let start = lines
        .next()
        .ok_or_else(|| "missing status line".to_string())?;
    let mut parts = start.splitn(3, ' ');
    let version = parts
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "missing HTTP version".to_string())?;
    if !version.starts_with("HTTP/1.") {
        return Err("unsupported HTTP version".to_string());
    }
    let status_text = parts
        .next()
        .ok_or_else(|| "missing status code".to_string())?;
    let status = status_text
        .parse::<u16>()
        .map_err(|_| "invalid status code".to_string())?;
    if !(100..=999).contains(&status) {
        return Err("invalid status code".to_string());
    }
    let reason = parts.next().unwrap_or("").trim().to_string();
    let headers = parse_header_lines(&mut lines)?;
    Ok(ResponseHead {
        version: version.to_string(),
        status,
        reason,
        headers,
    })
}

/// Case-insensitive lookup of the first header value.
pub fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(header, _)| header.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn connection_tokens(headers: &[(String, String)]) -> Vec<String> {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("connection"))
        .flat_map(|(_, value)| value.split(','))
        .map(|token| token.trim().to_ascii_lowercase())
        .filter(|token| !token.is_empty())
        .collect()
}

fn is_chunked(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("transfer-encoding"))
        .flat_map(|(_, value)| value.split(','))
        .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
}

fn parse_port(raw: &str) -> Result<u16, String> {
    let port = raw
        .parse::<u16>()
        .map_err(|_| "invalid target port".to_string())?;
    if port == 0 {
        return Err("invalid target port".to_string());
    }
    Ok(port)
}

/// Parses a CONNECT authority (`host:port` or `[ipv6]:port`).
pub fn parse_connect_authority(authority: &str) -> Result<(String, u16), String> {
    if authority.is_empty()
        || authority.bytes().any(|byte| {
            byte.is_ascii_whitespace()
                || matches!(byte, b'/' | b'?' | b'#' | b'@' | b'\\')
                || byte.is_ascii_control()
        })
    {
        return Err("invalid CONNECT target".to_string());
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| "invalid IPv6 CONNECT target".to_string())?;
        let port = after
            .strip_prefix(':')
            .ok_or_else(|| "CONNECT target requires a port".to_string())?;
        let address: Ipv6Addr = host
            .parse()
            .map_err(|_| "invalid IPv6 CONNECT target".to_string())?;
        let port = parse_port(port)?;
        return Ok((address.to_string(), port));
    }
    if authority.contains('[') || authority.contains(']') {
        return Err("invalid CONNECT target".to_string());
    }
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| "CONNECT target requires a port".to_string())?;
    if host.is_empty() || host.contains(':') {
        return Err("invalid CONNECT target".to_string());
    }
    let port = parse_port(port)?;
    Ok((host.to_string(), port))
}

/// Formats an authority for an upstream CONNECT request.
pub fn format_authority(host: &str, port: u16) -> String {
    if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn host_header(host: &str, port: u16, default_port: u16) -> String {
    let bracketed = if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    if port == default_port {
        bracketed
    } else {
        format!("{bracketed}:{port}")
    }
}

/// Validates and parses an absolute-form `http://` proxy request target.
pub fn parse_forward_target(uri: &str) -> Result<ForwardTarget, String> {
    let url = Url::parse(uri).map_err(|_| "invalid target URL".to_string())?;
    if url.scheme() != "http" {
        return Err("unsupported target protocol".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("target credentials are not allowed".to_string());
    }
    if url.fragment().is_some() {
        return Err("target fragment is not allowed".to_string());
    }
    let host = match url.host() {
        Some(Host::Domain(domain)) if !domain.is_empty() => domain.to_string(),
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => address.to_string(),
        _ => return Err("target host is required".to_string()),
    };
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "target port is required".to_string())?;
    if port == 0 {
        return Err("invalid target port".to_string());
    }
    let mut origin_form = url.path().to_string();
    if origin_form.is_empty() {
        origin_form.push('/');
    }
    if let Some(query) = url.query() {
        origin_form.push('?');
        origin_form.push_str(query);
    }
    Ok(ForwardTarget {
        host_header: host_header(&host, port, 80),
        host,
        port,
        origin_form,
    })
}

/// Encodes Basic credentials for the upstream proxy; `None` when both are empty.
pub fn basic_authorization(username: &str, password: &str) -> Option<String> {
    if username.is_empty() && password.is_empty() {
        None
    } else {
        Some(format!(
            "Basic {}",
            STANDARD.encode(format!("{username}:{password}"))
        ))
    }
}

/// Builds an origin-form HTTP/1.1 request over an established tunnel. Hop-by-hop
/// proxy headers and the original `Host` are removed; `Connection: close` makes
/// the origin close after the response so the gateway can stream it to EOF.
pub fn build_origin_request(head: &RequestHead, target: &ForwardTarget) -> Vec<u8> {
    let tokens = connection_tokens(&head.headers);
    let chunked = is_chunked(&head.headers);
    let mut output = Vec::new();
    output.extend_from_slice(
        format!("{} {} HTTP/1.1\r\n", head.method, target.origin_form).as_bytes(),
    );
    for (name, value) in &head.headers {
        let lower = name.to_ascii_lowercase();
        let skip = matches!(
            lower.as_str(),
            "host"
                | "proxy-authorization"
                | "proxy-connection"
                | "connection"
                | "keep-alive"
                | "expect"
        ) || tokens.contains(&lower)
            || (chunked && lower == "content-length");
        if skip {
            continue;
        }
        output.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    output.extend_from_slice(format!("Host: {}\r\n", target.host_header).as_bytes());
    output.extend_from_slice(b"Connection: close\r\n\r\n");
    output
}

/// Determines how the client request body is framed.
pub fn request_framing(head: &RequestHead) -> Result<BodyFraming, String> {
    if is_chunked(&head.headers) {
        return Ok(BodyFraming::Chunked);
    }
    if let Some(value) = header_value(&head.headers, "content-length") {
        let length = value
            .trim()
            .parse::<u64>()
            .map_err(|_| "invalid Content-Length".to_string())?;
        return Ok(BodyFraming::ContentLength(length));
    }
    Ok(BodyFraming::Empty)
}

/// Determines how the origin response body is framed.
pub fn response_framing(method: &str, head: &ResponseHead) -> Result<BodyFraming, String> {
    if method.eq_ignore_ascii_case("HEAD")
        || head.status == 204
        || head.status == 304
        || (100..200).contains(&head.status)
    {
        return Ok(BodyFraming::Empty);
    }
    if is_chunked(&head.headers) {
        return Ok(BodyFraming::Chunked);
    }
    if let Some(value) = header_value(&head.headers, "content-length") {
        let length = value
            .trim()
            .parse::<u64>()
            .map_err(|_| "invalid Content-Length".to_string())?;
        return Ok(BodyFraming::ContentLength(length));
    }
    Ok(BodyFraming::CloseDelimited)
}

/// Builds the response head sent to the local client with hop-by-hop headers
/// replaced by `Connection: close`.
pub fn format_response_head(head: &ResponseHead) -> Vec<u8> {
    let tokens = connection_tokens(&head.headers);
    let reason = if head.reason.is_empty() {
        ""
    } else {
        head.reason.as_str()
    };
    let mut output = format!("HTTP/1.1 {} {reason}\r\n", head.status).into_bytes();
    for (name, value) in &head.headers {
        let lower = name.to_ascii_lowercase();
        let skip = matches!(
            lower.as_str(),
            "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "upgrade"
        ) || tokens.contains(&lower);
        if skip {
            continue;
        }
        output.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    output.extend_from_slice(b"Connection: close\r\n\r\n");
    output
}

/// Classifies an upstream proxy's CONNECT response head.
pub fn classify_connect_response(head: &[u8]) -> ConnectResponse {
    let text = String::from_utf8_lossy(head);
    let line = text.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let Some(version) = parts.next() else {
        return ConnectResponse::Invalid;
    };
    if !version.starts_with("HTTP/1.") {
        return ConnectResponse::Invalid;
    }
    let Some(status) = parts.next().and_then(|raw| raw.parse::<u16>().ok()) else {
        return ConnectResponse::Invalid;
    };
    match status {
        200 => ConnectResponse::Established,
        407 => ConnectResponse::AuthRequired,
        _ => ConnectResponse::Refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_request_and_response_heads_with_case_insensitive_headers() {
        let request = parse_request_head(
            b"CONNECT model.provider.invalid:443 HTTP/1.1\r\nHost: model.provider.invalid:443\r\nProxy-Authorization: Basic abc\r\n\r\n",
        )
        .expect("parse request");
        assert_eq!(request.method, "CONNECT");
        assert_eq!(request.target, "model.provider.invalid:443");
        assert_eq!(request.version, "HTTP/1.1");
        assert_eq!(
            header_value(&request.headers, "proxy-authorization"),
            Some("Basic abc")
        );
        assert_eq!(header_value(&request.headers, "missing"), None);

        let response = parse_response_head(
            b"HTTP/1.1 200 Connection Established\r\nContent-Length: 5\r\nX-Test: a:b\r\n\r\n",
        )
        .expect("parse response");
        assert_eq!(response.status, 200);
        assert_eq!(response.reason, "Connection Established");
        assert_eq!(header_value(&response.headers, "x-test"), Some("a:b"));

        let empty_headers = parse_request_head(b"GET / HTTP/1.1\r\n\r\n").expect("empty headers");
        assert!(empty_headers.headers.is_empty());
        assert!(parse_response_head(b"HTTP/1.1 nope OK\r\n\r\n").is_err());
        assert!(parse_request_head(b"GET / HTTP/1.1\r\nBroken\r\n\r\n").is_err());
        assert!(parse_request_head(b"GET / HTTP/1.1\r\n").is_err());
    }

    #[test]
    fn parses_connect_authority_and_formats_authority() {
        assert_eq!(
            parse_connect_authority("model.provider.invalid:443").expect("host"),
            ("model.provider.invalid".to_string(), 443)
        );
        assert_eq!(
            parse_connect_authority("[::1]:8443").expect("ipv6"),
            ("::1".to_string(), 8443)
        );
        assert_eq!(
            format_authority("model.provider.invalid", 443),
            "model.provider.invalid:443"
        );
        assert_eq!(format_authority("::1", 443), "[::1]:443");

        for invalid in [
            "provider.invalid",
            "user@provider.invalid:443",
            "provider.invalid:0",
            "provider.invalid:65536",
            "provider.invalid:443/path",
            "[::1]",
            "[not-ipv6]:443",
            "::1:443",
        ] {
            assert!(
                parse_connect_authority(invalid).is_err(),
                "accepted {invalid}"
            );
        }
    }

    #[test]
    fn parses_forward_target_absolute_http_urls_only() {
        let target =
            parse_forward_target("http://model.provider.invalid:8080/v1?q=1").expect("target");
        assert_eq!(target.host, "model.provider.invalid");
        assert_eq!(target.port, 8080);
        assert_eq!(target.origin_form, "/v1?q=1");
        assert_eq!(target.host_header, "model.provider.invalid:8080");

        let default_port = parse_forward_target("http://127.0.0.1/").expect("default port");
        assert_eq!(default_port.port, 80);
        assert_eq!(default_port.origin_form, "/");
        assert_eq!(default_port.host_header, "127.0.0.1");

        let ipv6 = parse_forward_target("http://[::1]:9000/path").expect("ipv6");
        assert_eq!(ipv6.host, "::1");
        assert_eq!(ipv6.host_header, "[::1]:9000");

        for invalid in [
            "https://model.provider.invalid/",
            "http://user:pass@model.provider.invalid/",
            "http://model.provider.invalid/#fragment",
            "/relative",
            "not a url",
        ] {
            assert!(parse_forward_target(invalid).is_err(), "accepted {invalid}");
        }
    }

    #[test]
    fn builds_origin_request_without_proxy_headers_and_with_close_connection() {
        let head = parse_request_head(
            b"POST http://model.provider.invalid:8080/v1?q=1 HTTP/1.1\r\nHost: ignored\r\nProxy-Authorization: Basic local\r\nProxy-Connection: keep-alive\r\nConnection: keep-alive, x-hop\r\nX-Hop: secret\r\nContent-Type: application/json\r\nX-Keep: yes\r\n\r\n",
        )
        .expect("head");
        let target =
            parse_forward_target("http://model.provider.invalid:8080/v1?q=1").expect("target");
        let request = build_origin_request(&head, &target);
        let text = String::from_utf8(request).expect("request text");
        assert!(text.starts_with("POST /v1?q=1 HTTP/1.1\r\n"));
        assert!(text.contains("Host: model.provider.invalid:8080\r\n"));
        assert!(text.contains("Connection: close\r\n"));
        assert!(text.contains("Content-Type: application/json\r\n"));
        assert!(text.contains("X-Keep: yes\r\n"));
        assert!(!text.contains("Proxy-Authorization"));
        assert!(!text.contains("Proxy-Connection"));
        assert!(!text.contains("X-Hop"));
        assert!(!text.contains("Host: ignored"));
        assert!(text.ends_with("\r\n\r\n"));
    }

    #[test]
    fn determines_request_and_response_framing() {
        let chunked = parse_request_head(
            b"POST http://host:80/ HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n",
        )
        .expect("chunked");
        assert_eq!(
            request_framing(&chunked).expect("framing"),
            BodyFraming::Chunked
        );
        let target = parse_forward_target("http://host/").expect("target");
        let built = String::from_utf8(build_origin_request(&chunked, &target)).expect("built");
        assert!(!built.to_ascii_lowercase().contains("content-length"));

        let with_length =
            parse_request_head(b"POST http://host:80/ HTTP/1.1\r\nContent-Length: 12\r\n\r\n")
                .expect("length");
        assert_eq!(
            request_framing(&with_length).expect("framing"),
            BodyFraming::ContentLength(12)
        );
        let no_body = parse_request_head(b"GET http://host:80/ HTTP/1.1\r\n\r\n").expect("get");
        assert_eq!(
            request_framing(&no_body).expect("framing"),
            BodyFraming::Empty
        );

        let chunked_response =
            parse_response_head(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .expect("chunked response");
        assert_eq!(
            response_framing("GET", &chunked_response).expect("framing"),
            BodyFraming::Chunked
        );
        assert_eq!(
            response_framing("HEAD", &chunked_response).expect("head framing"),
            BodyFraming::Empty
        );
        let close_response = parse_response_head(b"HTTP/1.0 200 OK\r\n\r\n").expect("close");
        assert_eq!(
            response_framing("GET", &close_response).expect("framing"),
            BodyFraming::CloseDelimited
        );
        let length_response =
            parse_response_head(b"HTTP/1.1 201 Created\r\nContent-Length: 4\r\n\r\n").expect("len");
        assert_eq!(
            response_framing("GET", &length_response).expect("framing"),
            BodyFraming::ContentLength(4)
        );
        for status in [204u16, 304] {
            let response = parse_response_head(
                format!("HTTP/1.1 {status} Status\r\nContent-Length: 4\r\n\r\n").as_bytes(),
            )
            .expect("status");
            assert_eq!(
                response_framing("GET", &response).expect("framing"),
                BodyFraming::Empty
            );
        }
    }

    #[test]
    fn formats_response_head_without_hop_by_hop_headers() {
        let head = parse_response_head(
            b"HTTP/1.1 200 OK\r\nConnection: keep-alive, X-Hop\r\nX-Hop: secret\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n",
        )
        .expect("head");
        let text = String::from_utf8(format_response_head(&head)).expect("response text");
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(text.contains("Connection: close\r\n"));
        assert!(text.contains("Content-Type: text/plain\r\n"));
        assert!(text.contains("Content-Length: 2\r\n"));
        assert!(!text.contains("keep-alive"));
        assert!(!text.contains("X-Hop"));
        assert!(text.ends_with("\r\n\r\n"));
    }

    #[test]
    fn classifies_connect_responses_and_encodes_basic_auth() {
        assert_eq!(
            classify_connect_response(b"HTTP/1.1 200 Connection Established\r\n\r\n"),
            ConnectResponse::Established
        );
        assert_eq!(
            classify_connect_response(b"HTTP/1.0 407 Proxy Authentication Required\r\n\r\n"),
            ConnectResponse::AuthRequired
        );
        assert_eq!(
            classify_connect_response(b"HTTP/1.1 403 Forbidden\r\n\r\n"),
            ConnectResponse::Refused
        );
        assert_eq!(
            classify_connect_response(b"garbage"),
            ConnectResponse::Invalid
        );

        assert_eq!(basic_authorization("", ""), None);
        let encoded = basic_authorization("employee", "private-password").expect("auth");
        assert_eq!(
            encoded,
            format!("Basic {}", STANDARD.encode("employee:private-password"))
        );
    }
}
