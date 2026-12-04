//! Pure network layer of the integrations domain.
//!
//! `transport` sends requests and owns the bounded same-origin redirect loop,
//! `cookies` parses and filters `Set-Cookie` values for form logins, and
//! `response_rules` matches responses against configured rules. The layer does
//! not know about storage, secret vaults, sessions or `SingleFlight`.

pub mod cookies;
pub mod response_rules;
pub mod transport;

pub use cookies::{cookie_header, now_ms, receive_cookies};
pub use response_rules::{is_auth_error, matches};
pub use transport::{
    send_with_redirects, HttpTransport, RawHttpRequest, RawHttpResponse, RedirectRules,
    ReqwestTransport, MAX_REDIRECTS,
};
