//! Application setting stored in the `app_settings` table.

use serde::{Deserialize, Serialize};

/// One row of `app_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSetting {
    /// Stored text value; an absent row reads as an empty string.
    pub value: String,
    /// Last write timestamp (`datetime('now')`), when the row exists.
    pub updated_at: Option<String>,
}

impl AppSetting {
    /// The default value returned for a missing row.
    pub fn empty() -> Self {
        Self {
            value: String::new(),
            updated_at: None,
        }
    }
}
