//! The MCP server's switch, `CAMPBOOKS_MCP__ENABLED`.
//!
//! The server is on by default wherever Campbooks is its own issuer (an
//! agent needs a token for `<origin>/mcp`, which only the in-process issuer
//! mints). `CAMPBOOKS_MCP__ENABLED=off` (or `false`, `0`, `no`) turns it
//! off: `/mcp` is then not served. What the setting says is read
//! tolerantly: a missing or oddly shaped value means on, and never stops
//! the server from starting.

use campbooks_kernel::config::env_source;
use figment::Figment;
use serde_json::Value;

/// How the MCP server is composed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpConfig {
    /// Whether `/mcp` is served (`CAMPBOOKS_MCP__ENABLED`, default on).
    pub enabled: bool,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl McpConfig {
    /// Read `CAMPBOOKS_MCP__ENABLED` from the environment.
    pub fn from_env() -> Self {
        Self::from_figment(&env_source())
    }

    /// Read the `mcp` section of any figment source. Never fails.
    pub fn from_figment(figment: &Figment) -> Self {
        let value: Option<Value> = figment.extract_inner("mcp.enabled").ok();
        let off = match value {
            Some(Value::Bool(on)) => !on,
            Some(Value::String(text)) => matches!(
                text.trim().to_ascii_lowercase().as_str(),
                "false" | "0" | "no" | "off"
            ),
            Some(Value::Number(number)) => number.as_i64() == Some(0),
            _ => false,
        };
        Self { enabled: !off }
    }
}

#[cfg(test)]
mod tests {
    use figment::providers::Serialized;
    use serde_json::json;

    use super::*;

    fn read(value: Value) -> bool {
        McpConfig::from_figment(&Figment::from(Serialized::defaults(value))).enabled
    }

    #[test]
    fn on_unless_turned_off_plainly() {
        assert!(McpConfig::from_figment(&Figment::new()).enabled);
        assert!(McpConfig::default().enabled);
        assert!(read(json!({})));
        assert!(read(json!({"mcp": {"enabled": true}})));
        assert!(read(json!({"mcp": {"enabled": "on"}})));
        assert!(read(json!({"mcp": {"enabled": "sometimes"}})));
        assert!(read(json!({"mcp": {"enabled": [1]}})));
        for off in [
            json!(false),
            json!("off"),
            json!("OFF "),
            json!("false"),
            json!("0"),
            json!("no"),
            json!(0),
        ] {
            assert!(!read(json!({"mcp": {"enabled": off}})), "{off}");
        }
    }
}
