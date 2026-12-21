//! Control-intent relay over the mockup fallback (twin-facade P4, Air façade).
//!
//! Exercises the full actuation seam over HTTP: a Redfish client issues a
//! control action against a simulate-mode instance whose `twin.toml` configures
//! a `control_webhook`; the test captures what the twin would receive and
//! asserts both the optimistic local mutation and the relayed intent.
//!
//! Covered actions: `ComputerSystem.Reset`, `VirtualMedia.InsertMedia`,
//! `VirtualMedia.EjectMedia`, and the relays for `PATCH`es of BIOS `Settings`
//! and `SecureBoot` — the five actions the DSX Air adapter translates.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tower::ServiceExt;

use vbmc_rs::app_state::AppState;
use vbmc_rs::auth::accounts::AccountStore;
use vbmc_rs::backend::Backend;
use vbmc_rs::backend::mockup::{MockupBackend, MockupStore};
use vbmc_rs::config::AppConfig;

/// A raw one-request-per-connection HTTP listener that captures request bodies.
/// The relay is fire-and-forget reqwest POSTs, so this mirrors what a twin's
/// webhook endpoint would actually receive.
async fn webhook_listener() -> (String, mpsc::Receiver<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let mut read = 0usize;
                // Read headers, then Content-Length bytes of body.
                let header_end = loop {
                    let n = sock.read(&mut buf[read..]).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    read += n;
                    if let Some(pos) = find_header_end(&buf[..read]) {
                        break pos;
                    }
                };
                let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let content_length: usize = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())?
                    })
                    .unwrap_or(0);
                let mut body = buf[header_end..read].to_vec();
                while body.len() < content_length {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    body.extend_from_slice(&buf[..n]);
                }
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .ok();
                let _ = tx.send(String::from_utf8_lossy(&body).to_string()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}/intents"), rx)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

/// A minimal single-system mockup with a manager VirtualMedia slot.
fn fixture() -> HashMap<String, Value> {
    HashMap::from([
        (
            "/redfish/v1/Systems/Server1".into(),
            json!({
                "@odata.id": "/redfish/v1/Systems/Server1",
                "Id": "Server1",
                "Name": "Simulated Server 1",
                "PowerState": "Off",
                "Boot": {"BootSourceOverrideTarget": "None", "BootSourceOverrideEnabled": "Disabled"},
                "Actions": {
                    "#ComputerSystem.Reset": {
                        "target": "/redfish/v1/Systems/Server1/Actions/ComputerSystem.Reset"
                    },
                    "#OemManager.CustomPowerState": {
                        "target": "/redfish/v1/Systems/Server1/Actions/OemManager.CustomPowerState"
                    }
                },
            }),
        ),
        (
            "/redfish/v1/Managers/BMC/VirtualMedia/Cd".into(),
            json!({
                "@odata.id": "/redfish/v1/Managers/BMC/VirtualMedia/Cd",
                "Id": "Cd",
                "Name": "Virtual CD",
                "MediaTypes": ["CD", "DVD"],
                "Inserted": false,
            }),
        ),
        (
            "/redfish/v1/Systems/Server1/SecureBoot".into(),
            json!({
                "@odata.id": "/redfish/v1/Systems/Server1/SecureBoot",
                "Id": "SecureBoot",
                "SecureBootEnable": false,
            }),
        ),
        (
            "/redfish/v1/Systems/Server1/Bios/Settings".into(),
            json!({
                "@odata.id": "/redfish/v1/Systems/Server1/Bios/Settings",
                "Attributes": {},
            }),
        ),
    ])
}

async fn build_app(webhook: &str) -> (Router, Arc<MockupStore>) {
    let dir = tempfile::TempDir::new().unwrap();
    for (path, body) in fixture() {
        let resource_dir = dir.path().join(path.trim_start_matches('/'));
        std::fs::create_dir_all(&resource_dir).unwrap();
        std::fs::write(
            resource_dir.join("index.json"),
            serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
    }
    let twin_toml = format!("[twin]\nsystem_id = \"tray-01\"\ncontrol_webhook = \"{webhook}\"\n");
    std::fs::write(dir.path().join("twin.toml"), twin_toml).unwrap();

    let store = Arc::new(MockupStore::load(dir.path()).unwrap());
    let config = AppConfig::simulate(0);
    let state = Arc::new(AppState::new(
        config,
        Backend::Mockup(MockupBackend::new(store.clone())),
        AccountStore::default(),
        None,
        Some(store.clone()),
    ));
    (vbmc_rs::redfish::router(state), store)
}

async fn send(app: &Router, method: Method, uri: &str, body: Option<Value>) -> StatusCode {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(json) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&json).unwrap())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    response.status()
}

/// Next relayed intent, parsed. Fails the test if the relay stalls — the
/// fire-and-forget spawn must still deliver within a generous window.
async fn next_intent(rx: &mut mpsc::Receiver<String>) -> Value {
    let body = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("no control intent relayed within 5s")
        .expect("webhook listener dropped");
    serde_json::from_str(&body).expect("intent body is not JSON")
}

#[tokio::test]
async fn reset_insert_eject_and_settings_patch_relay_to_the_twin() {
    let (webhook, mut rx) = webhook_listener().await;
    let (app, store) = build_app(&webhook).await;

    // --- Reset: optimistic PowerState flip + intent relay ---
    let status = send(
        &app,
        Method::POST,
        "/redfish/v1/Systems/Server1/Actions/ComputerSystem.Reset",
        Some(json!({"ResetType": "ForceRestart"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        store.get("/redfish/v1/Systems/Server1").unwrap()["PowerState"],
        json!("On")
    );
    let intent = next_intent(&mut rx).await;
    assert_eq!(intent["action"], json!("ComputerSystem.Reset"));
    assert_eq!(intent["system_id"], json!("tray-01"));
    assert_eq!(intent["path"], json!("/redfish/v1/Systems/Server1"));
    assert_eq!(intent["params"], json!({"ResetType": "ForceRestart"}));

    // --- InsertMedia: 204, local insertion, intent with the image ---
    let status = send(
        &app,
        Method::POST,
        "/redfish/v1/Managers/BMC/VirtualMedia/Cd/Actions/VirtualMedia.InsertMedia",
        Some(json!({"Image": "https://mirror.example.com/ubuntu-22.04.iso"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let media = store
        .get("/redfish/v1/Managers/BMC/VirtualMedia/Cd")
        .unwrap();
    assert_eq!(media["Inserted"], json!(true));
    assert_eq!(media["ImageName"], json!("ubuntu-22.04.iso"));
    assert_eq!(
        media["Image"],
        json!("https://mirror.example.com/ubuntu-22.04.iso")
    );
    let intent = next_intent(&mut rx).await;
    assert_eq!(intent["action"], json!("VirtualMedia.InsertMedia"));
    assert_eq!(
        intent["path"],
        json!("/redfish/v1/Managers/BMC/VirtualMedia/Cd")
    );
    assert_eq!(
        intent["params"]["Image"],
        json!("https://mirror.example.com/ubuntu-22.04.iso")
    );

    // --- EjectMedia: 204, local ejection (nulls strip Image/ImageName) ---
    let status = send(
        &app,
        Method::POST,
        "/redfish/v1/Managers/BMC/VirtualMedia/Cd/Actions/VirtualMedia.EjectMedia",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let media = store
        .get("/redfish/v1/Managers/BMC/VirtualMedia/Cd")
        .unwrap();
    assert_eq!(media["Inserted"], json!(false));
    assert!(media.get("Image").is_none(), "Image should be removed");
    assert!(
        media.get("ImageName").is_none(),
        "ImageName should be removed"
    );
    let intent = next_intent(&mut rx).await;
    assert_eq!(intent["action"], json!("VirtualMedia.EjectMedia"));
    assert_eq!(
        intent["path"],
        json!("/redfish/v1/Managers/BMC/VirtualMedia/Cd")
    );

    // --- SecureBoot PATCH: relayed as a PATCH intent ---
    let status = send(
        &app,
        Method::PATCH,
        "/redfish/v1/Systems/Server1/SecureBoot",
        Some(json!({"SecureBootEnable": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        store.get("/redfish/v1/Systems/Server1/SecureBoot").unwrap()["SecureBootEnable"],
        json!(true)
    );
    let intent = next_intent(&mut rx).await;
    assert_eq!(intent["action"], json!("PATCH"));
    assert_eq!(
        intent["path"],
        json!("/redfish/v1/Systems/Server1/SecureBoot")
    );
    assert_eq!(intent["params"], json!({"SecureBootEnable": true}));

    // --- BIOS Settings PATCH: relayed as a PATCH intent ---
    let status = send(
        &app,
        Method::PATCH,
        "/redfish/v1/Systems/Server1/Bios/Settings",
        Some(json!({"Attributes": {"boot_mode": "Uefi"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let intent = next_intent(&mut rx).await;
    assert_eq!(intent["action"], json!("PATCH"));
    assert_eq!(
        intent["path"],
        json!("/redfish/v1/Systems/Server1/Bios/Settings")
    );
    assert_eq!(intent["params"]["Attributes"]["boot_mode"], json!("Uefi"));

    // --- An ordinary PATCH is NOT relayed (no noise on the webhook) ---
    let status = send(
        &app,
        Method::PATCH,
        "/redfish/v1/Systems/Server1",
        Some(json!({"IndicatorLED": "Off"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err(),
        "an ordinary PATCH must not be relayed"
    );

    // --- Advertised OEM action: 204, relayed verbatim ---
    let status = send(
        &app,
        Method::POST,
        "/redfish/v1/Systems/Server1/Actions/OemManager.CustomPowerState",
        Some(json!({"DesiredState": "LowPower"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let intent = next_intent(&mut rx).await;
    assert_eq!(intent["action"], json!("OemManager.CustomPowerState"));
    assert_eq!(intent["path"], json!("/redfish/v1/Systems/Server1"));
    assert_eq!(intent["params"], json!({"DesiredState": "LowPower"}));
    assert_eq!(intent["system_id"], json!("tray-01"));

    // --- A mistyped action is not advertised: 405, not accepted ---
    let status = send(
        &app,
        Method::POST,
        "/redfish/v1/Systems/Server1/Actions/ComputerSystem.ResetNope",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    // --- Unknown action on a missing resource: 404 ---
    let status = send(
        &app,
        Method::POST,
        "/redfish/v1/Systems/Missing/Actions/OemManager.CustomPowerState",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn virtual_media_actions_on_a_missing_slot_are_404() {
    let (webhook, _rx) = webhook_listener().await;
    let (app, _store) = build_app(&webhook).await;

    let status = send(
        &app,
        Method::POST,
        "/redfish/v1/Managers/BMC/VirtualMedia/Missing/Actions/VirtualMedia.InsertMedia",
        Some(json!({"Image": "https://mirror.example.com/x.iso"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
