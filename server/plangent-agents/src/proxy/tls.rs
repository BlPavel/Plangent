//! TLS client configuration for HTTPS upstream proxies.
//!
//! System roots stay trusted; an explicitly configured corporate PEM CA is
//! added on top of them. Certificate verification is never disabled.

use std::net::IpAddr;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};

use crate::models::{AgentsError, AgentsResult};

/// Parses one or more PEM `CERTIFICATE` blocks into DER certificates.
pub fn parse_pem_certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let mut certificates = Vec::new();
    let mut collecting: Option<String> = None;
    for raw_line in pem.lines() {
        let line = raw_line.trim();
        if line == "-----BEGIN CERTIFICATE-----" {
            if collecting.is_some() {
                return Err("nested PEM certificate block".to_string());
            }
            collecting = Some(String::new());
        } else if line == "-----END CERTIFICATE-----" {
            let Some(encoded) = collecting.take() else {
                return Err("unexpected PEM certificate end".to_string());
            };
            if encoded.is_empty() {
                return Err("empty PEM certificate".to_string());
            }
            let der = STANDARD
                .decode(encoded.as_bytes())
                .map_err(|_| "invalid base64 in PEM certificate".to_string())?;
            if der.is_empty() {
                return Err("empty PEM certificate".to_string());
            }
            certificates.push(CertificateDer::from(der));
        } else if let Some(encoded) = collecting.as_mut() {
            if !line.is_empty() {
                encoded.push_str(line);
            }
        }
    }
    if collecting.is_some() {
        return Err("unterminated PEM certificate block".to_string());
    }
    if certificates.is_empty() {
        return Err("no PEM certificate found".to_string());
    }
    Ok(certificates)
}

/// Builds the rustls client configuration for an HTTPS proxy connection.
///
/// `ca_cert_pem` is optional; when present it must contain valid PEM
/// certificate blocks. Invalid material is reported as a proxy error rather
/// than silently falling back to an unverified connection.
pub fn client_config(ca_cert_pem: Option<&str>) -> AgentsResult<ClientConfig> {
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for certificate in native.certs {
        let _ = roots.add(certificate);
    }
    if let Some(pem) = ca_cert_pem.filter(|pem| !pem.trim().is_empty()) {
        let certificates = parse_pem_certificates(pem).map_err(|message| {
            AgentsError::proxy(format!(
                "Не удалось загрузить CA-сертификат прокси: {message}"
            ))
        })?;
        for certificate in certificates {
            roots.add(certificate).map_err(|error| {
                AgentsError::proxy(format!(
                    "Не удалось загрузить CA-сертификат прокси: {error}"
                ))
            })?;
        }
    }
    Ok(ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Converts a proxy host name or IP literal into a rustls `ServerName`.
pub fn server_name(host: &str) -> Result<ServerName<'static>, String> {
    if let Ok(address) = host.parse::<IpAddr>() {
        return Ok(ServerName::IpAddress(address.into()));
    }
    if host.is_empty() {
        return Err("proxy host name is empty".to_string());
    }
    ServerName::try_from(host.to_string()).map_err(|_| "invalid proxy host name".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_CERT: &str = include_str!("../../../tests/support/proxy-test-cert.pem");

    #[test]
    fn parses_custom_pem_certificates_and_rejects_invalid_material() {
        let certificates = parse_pem_certificates(TEST_CERT).expect("parse certificate");
        assert_eq!(certificates.len(), 1);
        assert!(!certificates[0].as_ref().is_empty());

        assert!(parse_pem_certificates("").is_err());
        assert!(parse_pem_certificates("not a certificate").is_err());
        assert!(parse_pem_certificates(
            "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----"
        )
        .is_err());
        assert!(parse_pem_certificates("-----BEGIN CERTIFICATE-----\nAAAA\n").is_err());
        assert!(parse_pem_certificates(
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----"
        )
        .is_err());
    }

    #[test]
    fn builds_client_config_with_optional_custom_ca() {
        let _system_only = client_config(None).expect("system roots");
        let _custom = client_config(Some(TEST_CERT)).expect("custom CA");
        let _blank = client_config(Some("   ")).expect("blank CA ignored");

        let error = client_config(Some("not pem")).expect_err("invalid CA");
        assert_eq!(error.code(), "proxy");
        assert!(error.to_string().contains("CA"));
    }

    #[test]
    fn server_names_accept_ip_literals_and_dns_names() {
        assert!(matches!(
            server_name("127.0.0.1").expect("ipv4"),
            ServerName::IpAddress(_)
        ));
        assert!(matches!(
            server_name("::1").expect("ipv6"),
            ServerName::IpAddress(_)
        ));
        assert!(matches!(
            server_name("proxy.company").expect("dns"),
            ServerName::DnsName(_)
        ));
        assert!(server_name("").is_err());
    }
}
