//! Shared domain-independent utilities for the Plangent Rust modules.
//!
//! Level 0 crate with small, stateless helpers: host OS detection (`os`),
//! containment checks and normalization for filesystem paths (`paths`), name
//! transliteration into `@key` slugs (`slugify`) and user regular expression
//! validation (`regex`). It has no local Cargo package dependencies and stays
//! free of heavy infrastructure crates so every domain can reuse it.

#![forbid(unsafe_code)]

pub mod os;
pub mod paths;
pub mod regex;
pub mod slugify;
