//! Temporary local credentials of the loopback agent proxy gateway.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use uuid::Uuid;

/// Temporary credentials generated once per process for the local gateway.
#[derive(Debug, Clone)]
pub struct LocalCredentials {
    token: String,
    authorization: String,
}

impl Default for LocalCredentials {
    fn default() -> Self {
        Self::generate()
    }
}

impl LocalCredentials {
    /// Generates fresh temporary credentials (`plangent:<token>`).
    pub fn generate() -> Self {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let authorization = format!("Basic {}", STANDARD.encode(format!("plangent:{token}")));
        Self {
            token,
            authorization,
        }
    }

    /// Token embedded in the local proxy URL.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Checked against the complete `Basic ...` header value. Comparison is
    /// constant-time to avoid leaking the token one byte at a time.
    pub fn authorized(&self, supplied: Option<&str>) -> bool {
        match supplied {
            Some(value) => constant_time_eq(value.as_bytes(), self.authorization.as_bytes()),
            None => false,
        }
    }

    /// Stable loopback URL for the gateway bound on `127.0.0.1:port`.
    pub fn local_url(&self, port: u16) -> String {
        format!("http://plangent:{}@127.0.0.1:{port}", self.token)
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    #[test]
    fn generated_credentials_produce_a_stable_authenticated_loopback_url() {
        let credentials = LocalCredentials::generate();
        assert_eq!(credentials.token().len(), 64);
        assert!(credentials
            .token()
            .chars()
            .all(|character| character.is_ascii_hexdigit()));
        let url = credentials.local_url(41234);
        assert!(url.starts_with("http://plangent:"));
        assert!(url.ends_with("@127.0.0.1:41234"));
        assert!(url.contains(credentials.token()));
        assert_eq!(credentials.local_url(41234), url);

        let encoded = STANDARD.encode(format!("plangent:{}", credentials.token()));
        assert!(credentials.authorized(Some(&format!("Basic {encoded}"))));
        assert!(!credentials.authorized(Some(&format!("Basic {}", "A".repeat(8)))));
        assert!(!credentials.authorized(None));
    }

    #[test]
    fn separate_generations_use_distinct_temporary_tokens() {
        let first = LocalCredentials::generate();
        let second = LocalCredentials::generate();
        assert_ne!(first.token(), second.token());
        assert!(!first.authorized(Some(&format!(
            "Basic {}",
            STANDARD.encode(format!("plangent:{}", second.token()))
        ))));
    }
}
