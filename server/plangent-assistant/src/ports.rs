//! Boundary ports of the Assistant domain.
//!
//! The only temporary Rust ↔ Node boundary is the MCP configuration provider:
//! the Node MCP HTTP server owns session tokens and endpoints, while the
//! assistant chat context embeds them into `DynamicTurnContext.mcp_servers`.

use plangent_agents::AgentSessionRecord;
use serde_json::Value;

/// Provider of the MCP server list for one session.
pub trait McpConfigProvider: Send + Sync {
    /// MCP servers passed to a session launch. `http` reports whether the
    /// adapter supports HTTP transport.
    fn session_mcp_servers(&self, session: &AgentSessionRecord, http: bool) -> Vec<Value>;
}
