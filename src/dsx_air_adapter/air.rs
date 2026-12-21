//! DSX Air REST API client (`https://api.dsx-air.nvidia.com/api/v3/`).
//!
//! Thin reqwest wrapper: every call carries the NGC bearer token, every error
//! carries the response body so Air's structured `400` reasons (e.g. "the
//! simulation is not INACTIVE") surface in the adapter's logs.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tracing::{debug, warn};

pub struct AirClient {
    http: reqwest::Client,
    base: String,
    api_key: String,
}

impl AirClient {
    pub fn new(api_url: &str, api_key: String) -> Self {
        Self {
            http: reqwest::Client::new(),
            base: normalize_base(api_url),
            api_key,
        }
    }

    /// `GET /simulations/nodes/{id}/` — the node's `state` and
    /// `status_from_worker`.
    pub async fn get_node(&self, node_id: &str) -> Result<Value> {
        self.get(&format!("simulations/nodes/{node_id}/"))
            .await
            .with_context(|| format!("get node {node_id}"))
    }

    /// `PATCH /simulations/nodes/bulk-reset/` — a hard per-node power cycle;
    /// also boots a node that is not running. Requires the simulation ACTIVE.
    /// The node/simulation `state` does not change; confirmation arrives via
    /// the next poll (Air records it in the simulation history).
    pub async fn bulk_reset(&self, simulation_id: &str, node_id: &str) -> Result<()> {
        let body = json!({
            "simulation": simulation_id,
            "nodes": [{"id": node_id}],
        });
        self.patch("simulations/nodes/bulk-reset/", &body)
            .await
            .with_context(|| format!("bulk-reset node {node_id}"))
    }

    /// `POST /simulations/nodes/instructions/` — shell commands the Air Agent
    /// runs in the guest once it is running. Allowed while the simulation is
    /// ACTIVE or INACTIVE. Used for the shutdown intents (Air has no per-node
    /// power-off API).
    pub async fn shell_instruction(&self, node_id: &str, commands: &[String]) -> Result<Value> {
        let body = json!({
            "node": node_id,
            "executor": "shell",
            "data": {"commands": commands},
            "wait_for_network": false,
        });
        self.post("simulations/nodes/instructions/", &body)
            .await
            .with_context(|| format!("shell instruction on node {node_id}"))
    }

    /// `PATCH /simulations/nodes/{id}/` `cdrom` assignment. Air only accepts
    /// node edits while the simulation is `INACTIVE`; while it is running the
    /// request fails 400 and the local vbmc-rs simulation stands.
    pub async fn assign_cdrom(&self, node_id: &str, image_id: Option<&str>) -> Result<()> {
        let cdrom = match image_id {
            Some(id) => json!({"image": id}),
            None => Value::Null,
        };
        let body = json!({"cdrom": cdrom});
        self.patch(&format!("simulations/nodes/{node_id}/"), &body)
            .await
            .with_context(|| format!("assign cdrom on node {node_id}"))
    }

    /// `advanced.secureboot` on the node's `advanced` object. The Air node
    /// PATCH replaces `advanced` wholesale, so the current object is fetched
    /// and merged first. Same `INACTIVE` constraint as the cdrom assignment.
    pub async fn set_secure_boot(&self, node_id: &str, enabled: bool) -> Result<()> {
        let node = self
            .get_node(node_id)
            .await
            .with_context(|| format!("read advanced for secure boot on node {node_id}"))?;
        let mut advanced = node.get("advanced").cloned().unwrap_or_else(|| json!({}));
        if let Some(obj) = advanced.as_object_mut() {
            obj.insert("secureboot".to_string(), json!(enabled));
        }
        let body = json!({"advanced": advanced});
        self.patch(&format!("simulations/nodes/{node_id}/"), &body)
            .await
            .with_context(|| format!("set secure boot on node {node_id}"))
    }

    /// Push a fleet-form ingest batch (`[{system_id, key, value}, ...]`) to a
    /// vbmc-rs simulate instance's `/twin/v1/state` endpoint. No bearer token:
    /// this is vbmc-rs's control plane, not the Air API.
    pub async fn push_ingest(
        &self,
        ingest_url: &str,
        samples: &[(String, &str, Value)],
    ) -> Result<()> {
        let batch: Vec<Value> = samples
            .iter()
            .map(|(system_id, key, value)| {
                json!({"system_id": system_id, "key": key, "value": value})
            })
            .collect();
        let resp = self
            .http
            .post(ingest_url)
            .json(&batch)
            .send()
            .await
            .with_context(|| format!("POST {ingest_url}"))?;
        let status = resp.status();
        if !status.is_success() {
            bail!("ingest rejected: {status}");
        }
        debug!(systems = samples.len(), "ingest pushed");
        Ok(())
    }

    async fn get(&self, suffix: &str) -> Result<Value> {
        let resp = self.request(reqwest::Method::GET, suffix, None).await?;
        resp.json::<Value>()
            .await
            .with_context(|| format!("decode GET {suffix}"))
    }

    async fn post(&self, suffix: &str, body: &Value) -> Result<Value> {
        self.request(reqwest::Method::POST, suffix, Some(body))
            .await?
            .json::<Value>()
            .await
            .with_context(|| format!("decode POST {suffix}"))
    }

    async fn patch(&self, suffix: &str, body: &Value) -> Result<()> {
        self.request(reqwest::Method::PATCH, suffix, Some(body))
            .await?;
        Ok(())
    }

    async fn request(
        &self,
        method: reqwest::Method,
        suffix: &str,
        body: Option<&Value>,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{suffix}", self.base);
        let mut req = self
            .http
            .request(method, &url)
            .bearer_auth(&self.api_key)
            .header("Accept", "application/json");
        if let Some(body) = body {
            req = req.json(body);
        }
        let resp = req.send().await.with_context(|| url.to_string())?;
        let status = resp.status();
        if !status.is_success() {
            let detail = resp
                .text()
                .await
                .unwrap_or_else(|_| "<no body>".to_string());
            // A 400 from a node PATCH is expected while the simulation is
            // ACTIVE (Air only accepts node edits while it is INACTIVE): the
            // optimistic local mutation in vbmc-rs stands. Log it, don't
            // escalate.
            if status.as_u16() == 400 {
                warn!(url = %suffix, %detail, "Air API rejected the request");
                bail!("Air API rejected the request: 400 {detail}");
            }
            bail!("Air API error {status} from {suffix}: {detail}");
        }
        Ok(resp)
    }
}

fn normalize_base(api_url: &str) -> String {
    let trimmed = api_url.trim_end_matches('/');
    format!("{trimmed}/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_is_normalized_with_trailing_slash() {
        assert_eq!(
            normalize_base("https://api.dsx-air.nvidia.com/api/v3"),
            "https://api.dsx-air.nvidia.com/api/v3/"
        );
        assert_eq!(
            normalize_base("https://api.dsx-air.nvidia.com/api/v3/"),
            "https://api.dsx-air.nvidia.com/api/v3/"
        );
    }
}
