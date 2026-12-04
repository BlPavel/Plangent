//! Business logic and rules of the integrations domain.
//!
//! Services work through the repository, secret-vault and HTTP-transport
//! contracts; they never touch SQLite or the network directly. The pure rule
//! modules (`validation`, `presets`), the CRUD services (`organizations`,
//! `credentials`, `connections`), the authentication lifecycle (`auth`) and
//! the request/check scenarios (`requests`) live here.

pub mod auth;
pub mod connections;
pub mod credentials;
pub mod organizations;
pub mod presets;
pub mod requests;
pub mod validation;
