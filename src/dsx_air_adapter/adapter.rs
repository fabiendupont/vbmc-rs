//! The adapter itself: shared state plus the two bridges between vbmc-rs and
//! DSX Air.
//!
//! - [`Adapter::poll_once`] reads each mapped node's Air state and pushes it
//!   to vbmc-rs's ingest as the `power` external binding. Pushing every tick
//!   (not only on change) keeps the sample inside the twin's freshness TTL,
//!   so a dead adapter degrades the BMC to `UnavailableOffline` instead of
//!   serving a stale lie — the same way a real BMC reports a dropped feed.
//! - [`Adapter::handle_intent`] translates a relayed control intent into an
//!   Air API call. Failures are logged and swallowed: vbmc-rs already applied
//!   the optimistic local mutation, and the next poll re-asserts the truth.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tracing::{debug, info, warn};
use vbmc_rs::twin::ControlIntent;

use crate::air::AirClient;
use crate::config::NodeMapping;
use crate::translate::{self, AirOp};

pub struct Adapter {
    pub air: AirClient,
    pub nodes: HashMap<String, NodeMapping>,
    pub ingest_url: String,
    last_power: Mutex<HashMap<String, String>>,
}

impl Adapter {
    pub fn new(air: AirClient, nodes: Vec<NodeMapping>, ingest_url: String) -> Self {
        Self {
            air,
            nodes: nodes
                .into_iter()
                .map(|n| (n.system_id.clone(), n))
                .collect(),
            ingest_url,
            last_power: Mutex::new(HashMap::new()),
        }
    }

    /// Poll every mapped node and push the batch to ingest.
    pub async fn poll_once(&self) {
        let mut samples: Vec<(String, &'static str, Value)> = Vec::new();
        for mapping in self.nodes.values() {
            match self.air.get_node(&mapping.node).await {
                Ok(node) => {
                    let state = node
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown");
                    let power = translate::power_state(state);
                    debug!(system = %mapping.system_id, air_state = %state, redfish = %power, "polled");
                    samples.push((
                        mapping.system_id.clone(),
                        "power",
                        Value::String(power.to_string()),
                    ));
                    self.remember_power(&mapping.system_id, power);
                }
                Err(err) => {
                    warn!(system = %mapping.system_id, error = %err, "poll failed; serving last-known state");
                }
            }
        }
        if samples.is_empty() {
            return;
        }
        if let Err(err) = self.air.push_ingest(&self.ingest_url, &samples).await {
            warn!(error = %err, "ingest push failed; vbmc-rs will go offline on freshness TTL");
        }
    }

    /// Apply one relayed control intent to Air.
    pub async fn handle_intent(&self, intent: &ControlIntent) {
        let Some(mapping) = self.nodes.get(&intent.system_id) else {
            warn!(system = %intent.system_id, action = %intent.action, "intent for an unmapped system_id");
            return;
        };
        let last_power = self
            .last_power
            .lock()
            .expect("last_power lock poisoned")
            .get(&intent.system_id)
            .cloned();
        let op = translate::translate(intent, last_power.as_deref(), Some(&mapping.media));
        let result = match op {
            AirOp::BulkReset => {
                self.air
                    .bulk_reset(&mapping.simulation, &mapping.node)
                    .await
            }
            AirOp::ShellInstruction { commands } => self
                .air
                .shell_instruction(&mapping.node, &commands)
                .await
                .map(|_| ()),
            AirOp::AttachMedia { image_id } => {
                self.air.assign_cdrom(&mapping.node, Some(&image_id)).await
            }
            AirOp::EjectMedia => self.air.assign_cdrom(&mapping.node, None).await,
            AirOp::SetSecureBoot { enabled } => {
                self.air.set_secure_boot(&mapping.node, enabled).await
            }
            AirOp::None => {
                info!(system = %intent.system_id, action = %intent.action, "no Air translation; local simulation stands");
                return;
            }
        };
        if let Err(err) = result {
            warn!(system = %intent.system_id, action = %intent.action, error = %err, "Air operation failed; local simulation stands");
        }
    }

    fn remember_power(&self, system_id: &str, power: &str) {
        self.last_power
            .lock()
            .expect("last_power lock poisoned")
            .insert(system_id.to_string(), power.to_string());
    }
}

/// axum state for the webhook server.
pub type SharedAdapter = Arc<Adapter>;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Json;
    use axum::Router;
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::{get, patch, post};
    use serde_json::json;

    type Captured = Arc<Mutex<Vec<(String, String, Value)>>>;

    /// A mock Air API + vbmc-rs ingest on one listener, capturing every
    /// request as (method, path, body). The node reports `state: ACTIVE`.
    async fn spawn_mocks() -> (Captured, String) {
        let captured: Captured = Arc::new(Mutex::new(Vec::new()));

        let c_get = captured.clone();
        let c_node_patch = captured.clone();
        let c_reset = captured.clone();
        let c_instr = captured.clone();
        let c_ingest = captured.clone();

        let app = Router::new()
            .route(
                "/api/v3/simulations/nodes/{id}/",
                get(move |Path(id): Path<String>| {
                    let c = c_get.clone();
                    async move {
                        c.lock().unwrap().push((
                            "GET".into(),
                            format!("/simulations/nodes/{id}/"),
                            json!({}),
                        ));
                        Json(json!({"id": id, "state": "ACTIVE", "status_from_worker": "running"}))
                    }
                })
                .patch(move |Path(id): Path<String>, body: Json<Value>| {
                    let c = c_node_patch.clone();
                    async move {
                        c.lock().unwrap().push((
                            "PATCH".into(),
                            format!("/simulations/nodes/{id}/"),
                            body.0,
                        ));
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/api/v3/simulations/nodes/bulk-reset/",
                patch(move |body: Json<Value>| {
                    let c = c_reset.clone();
                    async move {
                        c.lock().unwrap().push((
                            "PATCH".into(),
                            "/simulations/nodes/bulk-reset/".into(),
                            body.0,
                        ));
                        StatusCode::NO_CONTENT
                    }
                }),
            )
            .route(
                "/api/v3/simulations/nodes/instructions/",
                post(move |body: Json<Value>| {
                    let c = c_instr.clone();
                    async move {
                        c.lock().unwrap().push((
                            "POST".into(),
                            "/simulations/nodes/instructions/".into(),
                            body.0,
                        ));
                        Json(json!({"id": "instr-1", "state": "NOT_READY"}))
                    }
                }),
            )
            .route(
                "/twin/v1/state",
                post(move |body: Json<Value>| {
                    let c = c_ingest.clone();
                    async move {
                        c.lock()
                            .unwrap()
                            .push(("POST".into(), "/twin/v1/state".into(), body.0));
                        Json(json!({"Accepted": 1}))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (captured, format!("http://{addr}"))
    }

    fn node_mapping(system_id: &str, media: Vec<(&str, &str)>) -> NodeMapping {
        NodeMapping {
            system_id: system_id.to_string(),
            simulation: "sim-uuid".to_string(),
            node: "node-uuid".to_string(),
            media: media
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn intent(action: &str, path: &str, params: Value) -> ControlIntent {
        ControlIntent {
            system_id: "tray-01".to_string(),
            path: path.to_string(),
            action: action.to_string(),
            params,
        }
    }

    fn requests(captured: &Captured, method: &str, path: &str) -> Vec<Value> {
        captured
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p, _)| m == method && p == path)
            .map(|(_, _, b)| b.clone())
            .collect()
    }

    #[tokio::test]
    async fn poll_feeds_ingest_and_intents_drive_air() {
        let (captured, base) = spawn_mocks().await;
        let air = AirClient::new(&format!("{base}/api/v3/"), "test-key".to_string());
        let ingest_url = format!("{base}/twin/v1/state");
        let adapter = Adapter::new(
            air,
            vec![node_mapping(
                "tray-01",
                vec![("ubuntu-22.04.iso", "air-image-uuid")],
            )],
            ingest_url,
        );

        // --- Poll: real node state reaches the twin ingest ---
        adapter.poll_once().await;
        assert_eq!(
            requests(&captured, "GET", "/simulations/nodes/node-uuid/").len(),
            1
        );
        let ingests = requests(&captured, "POST", "/twin/v1/state");
        assert_eq!(ingests.len(), 1);
        assert_eq!(
            ingests[0],
            json!([{"system_id": "tray-01", "key": "power", "value": "On"}]),
            "ingest batch must carry the mapped Redfish power state"
        );

        // --- Reset ForceRestart → per-node bulk-reset ---
        adapter
            .handle_intent(&intent(
                "ComputerSystem.Reset",
                "/redfish/v1/Systems/tray-01",
                json!({"ResetType": "ForceRestart"}),
            ))
            .await;
        let resets = requests(&captured, "PATCH", "/simulations/nodes/bulk-reset/");
        assert_eq!(resets.len(), 1);
        assert_eq!(
            resets[0],
            json!({"simulation": "sim-uuid", "nodes": [{"id": "node-uuid"}]})
        );

        // --- GracefulShutdown → guest poweroff instruction ---
        adapter
            .handle_intent(&intent(
                "ComputerSystem.Reset",
                "/redfish/v1/Systems/tray-01",
                json!({"ResetType": "GracefulShutdown"}),
            ))
            .await;
        let instructions = requests(&captured, "POST", "/simulations/nodes/instructions/");
        assert_eq!(instructions.len(), 1);
        assert_eq!(
            instructions[0],
            json!({
                "node": "node-uuid",
                "executor": "shell",
                "data": {"commands": ["poweroff"]},
                "wait_for_network": false,
            })
        );

        // --- InsertMedia with a mapped image → cdrom assignment ---
        adapter
            .handle_intent(&intent(
                "VirtualMedia.InsertMedia",
                "/redfish/v1/Managers/BMC/VirtualMedia/Cd",
                json!({"Image": "https://mirror.example.com/ubuntu-22.04.iso"}),
            ))
            .await;
        let patches = requests(&captured, "PATCH", "/simulations/nodes/node-uuid/");
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0], json!({"cdrom": {"image": "air-image-uuid"}}));

        // --- SecureBoot PATCH → merged advanced object ---
        adapter
            .handle_intent(&intent(
                "PATCH",
                "/redfish/v1/Systems/tray-01/SecureBoot",
                json!({"SecureBootEnable": true}),
            ))
            .await;
        let patches = requests(&captured, "PATCH", "/simulations/nodes/node-uuid/");
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[1]["advanced"]["secureboot"], json!(true));

        // --- PushPowerButton: last-known power is On → guest shutdown ---
        adapter
            .handle_intent(&intent(
                "ComputerSystem.Reset",
                "/redfish/v1/Systems/tray-01",
                json!({"ResetType": "PushPowerButton"}),
            ))
            .await;
        let instructions = requests(&captured, "POST", "/simulations/nodes/instructions/");
        assert_eq!(instructions.len(), 2);
        assert_eq!(instructions[1]["data"]["commands"], json!(["poweroff"]));

        // --- Unmapped image stays local: no extra Air call ---
        let before = requests(&captured, "PATCH", "/simulations/nodes/node-uuid/").len();
        adapter
            .handle_intent(&intent(
                "VirtualMedia.InsertMedia",
                "/redfish/v1/Managers/BMC/VirtualMedia/Cd",
                json!({"Image": "https://mirror.example.com/unmapped.iso"}),
            ))
            .await;
        assert_eq!(
            requests(&captured, "PATCH", "/simulations/nodes/node-uuid/").len(),
            before
        );
    }
}
