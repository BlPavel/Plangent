//! SOCKS5 / SOCKS5h handshake codec with remote DNS resolution.
//!
//! Both schemes encode non-IP target host names as domain addresses so the
//! proxy resolves the provider hostname, never the local machine.

use std::net::{Ipv4Addr, Ipv6Addr};

use thiserror::Error;

/// SOCKS5 protocol version.
pub const VERSION: u8 = 5;

/// SOCKS5 codec failure classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum Socks5Error {
    /// Greeting reply has an unexpected version or shape.
    #[error("invalid SOCKS5 greeting reply")]
    InvalidGreeting,
    /// Proxy selected an authentication method the client did not offer.
    #[error("unsupported SOCKS5 authentication method")]
    UnsupportedAuthentication,
    /// Username or password cannot be encoded in a SOCKS5 auth request.
    #[error("invalid SOCKS5 credentials")]
    InvalidCredentials,
    /// Username/password verification was rejected.
    #[error("SOCKS5 authentication failed")]
    AuthenticationFailed,
    /// Reply has an unexpected version, reserved byte or address type.
    #[error("invalid SOCKS5 reply")]
    InvalidReply,
    /// Target host cannot be encoded as a SOCKS5 address.
    #[error("invalid SOCKS5 target address")]
    InvalidAddress,
    /// Proxy refused the CONNECT request.
    #[error("SOCKS5 proxy refused the connection")]
    Refused,
}

/// Address type of a SOCKS5 CONNECT reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressKind {
    /// IPv4 address (4 bytes).
    Ipv4,
    /// IPv6 address (16 bytes).
    Ipv6,
    /// Domain length byte followed by the domain name.
    Domain,
}

/// Builds the client greeting advertising no-auth or username/password.
pub fn greeting(authenticated: bool) -> Vec<u8> {
    vec![VERSION, 1, if authenticated { 2 } else { 0 }]
}

/// Validates the proxy's method-selection reply.
pub fn parse_greeting_reply(reply: &[u8], authenticated: bool) -> Result<(), Socks5Error> {
    if reply.len() != 2 || reply[0] != VERSION {
        return Err(Socks5Error::InvalidGreeting);
    }
    let expected = if authenticated { 2 } else { 0 };
    if reply[1] != expected {
        return Err(Socks5Error::UnsupportedAuthentication);
    }
    Ok(())
}

/// Builds a username/password authentication request (RFC 1929).
pub fn userpass_request(username: &str, password: &str) -> Result<Vec<u8>, Socks5Error> {
    let user = username.as_bytes();
    let password = password.as_bytes();
    if user.is_empty() || user.len() > 255 || password.len() > 255 {
        return Err(Socks5Error::InvalidCredentials);
    }
    let mut output = Vec::with_capacity(3 + user.len() + password.len());
    output.push(1);
    output.push(u8::try_from(user.len()).map_err(|_| Socks5Error::InvalidCredentials)?);
    output.extend_from_slice(user);
    output.push(u8::try_from(password.len()).map_err(|_| Socks5Error::InvalidCredentials)?);
    output.extend_from_slice(password);
    Ok(output)
}

/// Validates the username/password authentication reply.
pub fn parse_userpass_reply(reply: &[u8]) -> Result<(), Socks5Error> {
    if reply.len() != 2 || reply[0] != 1 {
        return Err(Socks5Error::InvalidReply);
    }
    if reply[1] != 0 {
        return Err(Socks5Error::AuthenticationFailed);
    }
    Ok(())
}

/// Encodes an IPv4, IPv6 or remote-domain destination address.
pub fn encode_address(host: &str) -> Result<Vec<u8>, Socks5Error> {
    if let Ok(address) = host.parse::<Ipv4Addr>() {
        let mut output = vec![1];
        output.extend_from_slice(&address.octets());
        return Ok(output);
    }
    if let Ok(address) = host.parse::<Ipv6Addr>() {
        let mut output = vec![4];
        output.extend_from_slice(&address.octets());
        return Ok(output);
    }
    if host.is_empty() || !host.is_ascii() {
        return Err(Socks5Error::InvalidAddress);
    }
    let domain = host.as_bytes();
    if domain.is_empty() || domain.len() > 255 {
        return Err(Socks5Error::InvalidAddress);
    }
    let mut output = vec![
        3,
        u8::try_from(domain.len()).map_err(|_| Socks5Error::InvalidAddress)?,
    ];
    output.extend_from_slice(domain);
    Ok(output)
}

/// Builds a SOCKS5 CONNECT request for `host:port`.
pub fn connect_request(host: &str, port: u16) -> Result<Vec<u8>, Socks5Error> {
    let mut output = vec![VERSION, 1, 0];
    output.extend_from_slice(&encode_address(host)?);
    output.extend_from_slice(&port.to_be_bytes());
    Ok(output)
}

/// Parses the first four bytes of a CONNECT reply.
pub fn parse_connect_reply_prefix(reply: &[u8]) -> Result<AddressKind, Socks5Error> {
    if reply.len() != 4 || reply[0] != VERSION {
        return Err(Socks5Error::InvalidReply);
    }
    if reply[1] != 0 {
        return Err(Socks5Error::Refused);
    }
    if reply[2] != 0 {
        return Err(Socks5Error::InvalidReply);
    }
    match reply[3] {
        1 => Ok(AddressKind::Ipv4),
        4 => Ok(AddressKind::Ipv6),
        3 => Ok(AddressKind::Domain),
        _ => Err(Socks5Error::InvalidReply),
    }
}

/// Byte count of the bound address tail plus two-byte port, excluding the
/// leading domain length byte when `kind` is [`AddressKind::Domain`].
pub fn connect_reply_tail_len(
    kind: AddressKind,
    domain_len: Option<u8>,
) -> Result<usize, Socks5Error> {
    match kind {
        AddressKind::Ipv4 => Ok(6),
        AddressKind::Ipv6 => Ok(18),
        AddressKind::Domain => domain_len
            .map(|length| usize::from(length) + 2)
            .ok_or(Socks5Error::InvalidReply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greeting_and_method_selection_distinguish_authenticated_and_open_proxies() {
        assert_eq!(greeting(false), vec![5, 1, 0]);
        assert_eq!(greeting(true), vec![5, 1, 2]);
        assert_eq!(parse_greeting_reply(&[5, 0], false), Ok(()));
        assert_eq!(parse_greeting_reply(&[5, 2], true), Ok(()));
        assert_eq!(
            parse_greeting_reply(&[5, 255], true),
            Err(Socks5Error::UnsupportedAuthentication)
        );
        assert_eq!(
            parse_greeting_reply(&[4, 0], false),
            Err(Socks5Error::InvalidGreeting)
        );
        assert_eq!(
            parse_greeting_reply(&[5], false),
            Err(Socks5Error::InvalidGreeting)
        );
    }

    #[test]
    fn username_password_codec_encodes_and_validates_credentials() {
        let request = userpass_request("employee", "secret").expect("request");
        assert_eq!(
            request,
            vec![
                1, 8, b'e', b'm', b'p', b'l', b'o', b'y', b'e', b'e', 6, b's', b'e', b'c', b'r',
                b'e', b't'
            ]
        );
        assert!(userpass_request("", "secret").is_err());
        assert!(userpass_request(&"u".repeat(256), "secret").is_err());
        assert!(userpass_request("user", &"p".repeat(256)).is_err());
        assert_eq!(parse_userpass_reply(&[1, 0]), Ok(()));
        assert_eq!(
            parse_userpass_reply(&[1, 1]),
            Err(Socks5Error::AuthenticationFailed)
        );
        assert_eq!(
            parse_userpass_reply(&[2, 0]),
            Err(Socks5Error::InvalidReply)
        );
    }

    #[test]
    fn addresses_include_ipv4_ipv6_and_remote_domain_forms() {
        assert_eq!(
            encode_address("127.0.0.1").expect("ipv4"),
            vec![1, 127, 0, 0, 1]
        );
        let ipv6 = encode_address("::1").expect("ipv6");
        assert_eq!(ipv6[0], 4);
        assert_eq!(ipv6.len(), 17);
        assert_eq!(&ipv6[1..], &Ipv6Addr::LOCALHOST.octets());

        let domain = encode_address("provider.invalid").expect("domain");
        assert_eq!(domain[0], 3);
        assert_eq!(domain[1] as usize, "provider.invalid".len());
        assert_eq!(&domain[2..], b"provider.invalid");

        assert!(encode_address("").is_err());
        assert!(encode_address(&"a".repeat(256)).is_err());
        assert!(encode_address("provider.\u{00e9}").is_err());
    }

    #[test]
    fn connect_request_and_reply_codec_encode_remote_dns_and_ports() {
        let request = connect_request("provider.invalid", 443).expect("connect");
        assert_eq!(&request[..5], &[5, 1, 0, 3, 16]);
        assert_eq!(&request[5..21], b"provider.invalid");
        assert_eq!(&request[21..], &[1, 187]);

        assert_eq!(
            parse_connect_reply_prefix(&[5, 0, 0, 1]),
            Ok(AddressKind::Ipv4)
        );
        assert_eq!(
            parse_connect_reply_prefix(&[5, 0, 0, 4]),
            Ok(AddressKind::Ipv6)
        );
        assert_eq!(
            parse_connect_reply_prefix(&[5, 0, 0, 3]),
            Ok(AddressKind::Domain)
        );
        assert_eq!(
            parse_connect_reply_prefix(&[5, 5, 0, 1]),
            Err(Socks5Error::Refused)
        );
        assert_eq!(
            parse_connect_reply_prefix(&[5, 0, 1, 1]),
            Err(Socks5Error::InvalidReply)
        );
        assert_eq!(connect_reply_tail_len(AddressKind::Ipv4, None), Ok(6));
        assert_eq!(connect_reply_tail_len(AddressKind::Ipv6, None), Ok(18));
        assert_eq!(connect_reply_tail_len(AddressKind::Domain, Some(4)), Ok(6));
        assert_eq!(
            connect_reply_tail_len(AddressKind::Domain, None),
            Err(Socks5Error::InvalidReply)
        );
    }
}
