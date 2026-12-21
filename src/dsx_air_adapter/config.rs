//! Adapter configuration (`--config` TOML file).
//!
//! One adapter instance fronts one vbmc-rs simulate instance: it feeds that
//! instance's `/twin/v1/state` ingest with node state polled from the DSX Air
//! API, and serves the `control_webhook` that vbmc-rs relays control intents
//! to. Each `[[node]]` maps the twin's `system_id` to the Air simulation and
//! node it mirrors.

use std::collections::HashMap;

use anyhow::{Context, anyhow, bail};

#[derive(Debug, serde::Deserialize)]
pub struct AdapterConfig {
    pub air: AirConfig,
    pub ingest: IngestConfig,
    #[serde(default)]
    pub webhook: WebhookConfig,
    #[serde(default = "default_poll_interval_seconds")]
    pub poll_interval_seconds: u64,
    #[serde(default)]
    pub node: Vec<NodeMapping>,
}

#[derive(Debug, serde::Deserialize)]
pub struct AirConfig {
    #[serde(default = "default_api_url")]
    pub api_url: String,
    #[serde(default = "default_api_key_env")]
    pub api_key_env: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct IngestConfig {
    pub url: String,
}

#[derive(Debug, serde::Deserialize)]
pub struct WebhookConfig {
    #[serde(default = "default_bind_address")]
    pub bind_address: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

// A manual Default so `#[serde(default)]` on the parent's `webhook` field
// yields the same values as deserializing an absent table would.
impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            bind_address: default_bind_address(),
            port: default_port(),
        }
    }
}

#[derive(Debug, serde::Deserialize)]
pub struct NodeMapping {
    /// The twin's `[twin] system_id` in the mockup instance's `twin.toml`.
    pub system_id: String,
    /// Air simulation id the node belongs to (needed by the bulk operations).
    pub simulation: String,
    /// Air node id mirrored by this system.
    pub node: String,
    /// Redfish `Image` basename → Air image id, for InsertMedia intents that
    /// can be applied to a real (INACTIVE simulation) CD-ROM assignment.
    #[serde(default)]
    pub media: HashMap<String, String>,
}

fn default_api_url() -> String {
    "https://api.dsx-air.nvidia.com/api/v3/".to_string()
}

fn default_api_key_env() -> String {
    "AIR_API_KEY".to_string()
}

fn default_bind_address() -> String {
    "127.0.0.1".to_string()
}

fn default_port() -> u16 {
    8090
}

fn default_poll_interval_seconds() -> u64 {
    10
}

impl AdapterConfig {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let config: Self =
            toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> anyhow::Result<()> {
        if self.node.is_empty() {
            bail!("at least one [[node]] mapping is required");
        }
        let mut seen = std::collections::HashSet::new();
        for node in &self.node {
            if !seen.insert(&node.system_id) {
                bail!("duplicate [[node]] system_id \"{}\"", node.system_id);
            }
        }
        if self.poll_interval_seconds == 0 {
            bail!("poll_interval_seconds must be non-zero");
        }
        Ok(())
    }

    /// The NGC API key, read from the configured environment variable.
    pub fn api_key(&self) -> anyhow::Result<String> {
        std::env::var(&self.air.api_key_env)
            .map_err(|_| anyhow!("environment variable {} is not set", self.air.api_key_env))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = r#"
        [air]
        [ingest]
        url = "http://127.0.0.1:8000/twin/v1/state"

        [[node]]
        system_id = "tray-01"
        simulation = "sim-uuid"
        node = "node-uuid"
    "#;

    #[test]
    fn minimal_config_parses_with_defaults() {
        let config = toml::from_str::<AdapterConfig>(MINIMAL).unwrap();
        assert_eq!(config.air.api_url, "https://api.dsx-air.nvidia.com/api/v3/");
        assert_eq!(config.air.api_key_env, "AIR_API_KEY");
        assert_eq!(config.webhook.port, 8090);
        assert_eq!(config.poll_interval_seconds, 10);
        assert!(config.node[0].media.is_empty());
        config.validate().unwrap();
    }

    #[test]
    fn missing_nodes_are_rejected() {
        let config =
            toml::from_str::<AdapterConfig>("[air]\n[ingest]\nurl = \"http://x\"\n").unwrap();
        assert!(config.validate().is_err());
    }

    #[test]
    fn duplicate_system_ids_are_rejected() {
        let text = format!(
            "{MINIMAL}\n\n[[node]]\nsystem_id = \"tray-01\"\nsimulation = \"s\"\nnode = \"n\"\n"
        );
        let config = toml::from_str::<AdapterConfig>(&text).unwrap();
        assert!(config.validate().is_err());
    }
}
