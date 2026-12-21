//! `vbmc-rs-dsx-air-adapter` — the DSX Air twin (see docs/dsx-air-facade.md).
//!
//! Bridges a vbmc-rs simulate instance to NVIDIA DSX Air simulation nodes:
//! polls the Air API for real node state and pushes it to vbmc-rs's
//! `/twin/v1/state` ingest, and serves the `control_webhook` that vbmc-rs
//! relays control intents to, translating them into Air API calls.
//!
//! The machine is real (an Air node: it boots, PXE-installs, passes traffic);
//! only the hardware inventory is fabricated — that lives in the mockup tree
//! vbmc-rs serves, not here. Power state is never fabricated: it comes from
//! Air, and a dead adapter degrades the BMC to `UnavailableOffline` via the
//! twin freshness TTL.
//!
//! ```text
//!    Redfish client (NICo, Ironic, …)
//!         ▲   GET/PATCH/SSE (Redfish)
//!    ┌────┴─────┐  ingest: POST /twin/v1/state   ┌───────────────┐
//!    │ vbmc-rs  │ ◄────────────────────────────  │ vbmc-rs-dsx-  │
//!    │ simulate │                                 │ air-adapter   │
//!    │ +twin.toml│ ControlIntent webhook          │ (this binary) │
//!    └────┬─────┘ ─────────────────────────────► └──────┬────────┘
//!                                                api.dsx-air.nvidia.com
//! ```

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use clap::Parser;
use tracing::info;
use vbmc_rs::twin::ControlIntent;

mod adapter;
mod air;
mod config;
mod translate;

use adapter::{Adapter, SharedAdapter};
use air::AirClient;
use config::AdapterConfig;

#[derive(Parser)]
#[command(
    name = "vbmc-rs-dsx-air-adapter",
    about = "Bridge a vbmc-rs simulate instance to NVIDIA DSX Air nodes (the DSX Air twin)"
)]
struct Args {
    /// Adapter configuration file (see examples/config-dsx-air-adapter.toml).
    #[arg(short, long)]
    config: std::path::PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "vbmc_rs_dsx_air_adapter=info".into()),
        )
        .init();

    let cli = Args::parse();
    let config = AdapterConfig::load(&cli.config)?;
    let api_key = config.api_key()?;
    let air = AirClient::new(&config.air.api_url, api_key);
    let adapter = Arc::new(Adapter::new(air, config.node, config.ingest.url.clone()));

    let node_count = adapter.nodes.len();
    let app = Router::new()
        .route("/intents", post(handle_intent))
        .with_state(adapter.clone());
    let bind = SocketAddr::new(config.webhook.bind_address.parse()?, config.webhook.port);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    info!(
        %bind,
        ingest = %config.ingest.url,
        nodes = node_count,
        poll_seconds = config.poll_interval_seconds,
        "control-intent webhook listening"
    );
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            tracing::error!(error = %err, "webhook server failed");
        }
    });

    let poll = tokio::spawn(async move {
        // First tick fires immediately, so the BMC starts from the real state.
        let mut ticker = tokio::time::interval(Duration::from_secs(config.poll_interval_seconds));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            adapter.poll_once().await;
        }
    });

    tokio::signal::ctrl_c().await?;
    info!("shutting down");
    server.abort();
    poll.abort();
    Ok(())
}

/// The twin's `control_webhook` endpoint: fire-and-forget, matching vbmc-rs's
/// relay — failures were already logged when the Air call failed, and the
/// optimistic local mutation already gave the Redfish client its feedback.
async fn handle_intent(
    State(adapter): State<SharedAdapter>,
    Json(intent): Json<ControlIntent>,
) -> StatusCode {
    adapter.handle_intent(&intent).await;
    StatusCode::NO_CONTENT
}
