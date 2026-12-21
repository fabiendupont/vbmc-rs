pub mod account_service;
pub mod assembly;
pub mod bios;
pub mod boot_options;
pub mod certificate_service;
pub mod chassis_certificates;
pub mod chassis_power;
pub mod chassis_power_subsystem;
pub mod chassis_thermal;
pub mod chassis_thermal_subsystem;
pub mod compliance;
pub mod component_integrity;
pub mod environment_metrics;
pub mod error;
pub mod ethernet;
pub mod event_service;
pub mod license_service;
pub mod log_service;
pub mod manager_network;
pub mod managers;
pub mod memory;
pub mod memory_metrics;
// Control-intent relay (webhook out to the twin) for mockup mode.
pub mod mockup_control;
// External-twin ingest endpoint (POST /twin/v1/state) for mockup mode.
pub mod mockup_ingest;
pub mod mockup_scenario;
// Stream-out (events + MetricReports) tick for mockup mode.
pub mod mockup_stream;
// Timed Task lifecycle for mockup mode, driven by the update handlers.
pub mod mockup_tasks;
// Firmware-update handlers for mockup mode.
pub mod mockup_update;
pub mod network_adapter;
pub mod network_interfaces;
pub mod odata;
pub mod pcie;
pub mod power;
pub mod processor_metrics;
pub mod processors;
pub mod registries;
pub mod secure_boot;
pub mod security_policy;
pub mod sensors;
pub mod serial_console;
pub mod service_root;
pub mod session_service;
pub mod storage;
pub mod storage_controllers;
pub mod systems;
pub mod task_service;
pub mod telemetry;
#[cfg(any(test, feature = "test-support"))]
pub mod test_harness;
pub mod trusted_component;
pub mod types;
pub mod update_service;
pub mod virtual_media;

use std::sync::Arc;

use axum::Router;
use axum::routing::{delete, get, post};
use tower::Layer;
use tower_http::normalize_path::{NormalizePath, NormalizePathLayer};

use crate::app_state::AppState;
use compliance::ODataComplianceLayer;

/// Redfish service, ready to serve, with trailing-slash path normalization.
///
/// Redfish clients request collections with a trailing slash — libredfish (used
/// by NVIDIA NICo) fetches `/redfish/v1/Managers/` and `/redfish/v1/Systems/` —
/// and a spec-compliant service must treat `/X` and `/X/` as the same resource.
/// axum matches paths exactly, and a layer added via `Router::layer` runs *after*
/// routing, so the trim must wrap the router from the outside. This returns
/// `NormalizePath<Router>` rather than folding the layer into [`router`], which
/// stays a plain `Router` so the integration tests can drive it directly.
pub fn service(state: Arc<AppState>) -> NormalizePath<Router> {
    NormalizePathLayer::trim_trailing_slash().layer(router(state))
}

pub fn router(state: Arc<AppState>) -> Router {
    if state.mockup_store.is_some() {
        return mockup_router(state);
    }
    Router::new()
        // Redfish root
        .route("/redfish", get(service_root::get_redfish_root))
        .route("/redfish/v1", get(service_root::get_service_root))
        .route("/redfish/v1/", get(service_root::get_service_root))
        // OData metadata and service document
        .route("/redfish/v1/$metadata", get(odata::get_metadata))
        .route("/redfish/v1/odata", get(odata::get_odata_service_document))
        // Systems
        .route("/redfish/v1/Systems", get(systems::get_systems))
        .route(
            "/redfish/v1/Systems/{system_id}",
            get(systems::get_system).patch(systems::patch_system),
        )
        // Power actions
        .route(
            "/redfish/v1/Systems/{system_id}/Actions/ComputerSystem.Reset",
            post(power::reset_system),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Actions/ComputerSystem.SetDefaultBootOrder",
            post(systems::set_default_boot_order),
        )
        // BIOS actions
        .route(
            "/redfish/v1/Systems/{system_id}/Bios/Actions/Bios.ResetBios",
            post(bios::reset_bios),
        )
        // Virtual Media
        .route(
            "/redfish/v1/Systems/{system_id}/VirtualMedia",
            get(virtual_media::get_virtual_media_collection),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/VirtualMedia/{media_id}",
            get(virtual_media::get_virtual_media),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/VirtualMedia/{media_id}/Actions/VirtualMedia.InsertMedia",
            post(virtual_media::insert_media),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/VirtualMedia/{media_id}/Actions/VirtualMedia.EjectMedia",
            post(virtual_media::eject_media),
        )
        // Ethernet Interfaces
        .route(
            "/redfish/v1/Systems/{system_id}/EthernetInterfaces",
            get(ethernet::get_ethernet_interfaces),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/EthernetInterfaces/{nic_id}",
            get(ethernet::get_ethernet_interface),
        )
        // Processors
        .route(
            "/redfish/v1/Systems/{system_id}/Processors",
            get(processors::get_processors),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Processors/{processor_id}",
            get(processors::get_processor),
        )
        // SimpleStorage
        .route(
            "/redfish/v1/Systems/{system_id}/SimpleStorage",
            get(storage::get_simple_storage_collection),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/SimpleStorage/{storage_id}",
            get(storage::get_simple_storage),
        )
        // Memory
        .route(
            "/redfish/v1/Systems/{system_id}/Memory",
            get(memory::get_memory_collection),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Memory/{dimm_id}",
            get(memory::get_memory),
        )
        // Storage (full)
        .route(
            "/redfish/v1/Systems/{system_id}/Storage",
            get(storage_controllers::get_storage_collection),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Storage/{ctrl_id}",
            get(storage_controllers::get_storage),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Storage/{ctrl_id}/Drives/{drive_id}",
            get(storage_controllers::get_drive),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Storage/{ctrl_id}/Volumes",
            get(storage_controllers::get_volumes),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Storage/{ctrl_id}/Volumes/{vol_id}",
            get(storage_controllers::get_volume),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Storage/{ctrl_id}/Controllers",
            get(storage_controllers::get_controllers),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Storage/{ctrl_id}/Controllers/{controller_id}",
            get(storage_controllers::get_controller),
        )
        // PCIe Devices
        .route(
            "/redfish/v1/Systems/{system_id}/PCIeDevices",
            get(pcie::get_pcie_devices),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/PCIeDevices/{dev_id}",
            get(pcie::get_pcie_device),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/PCIeDevices/{dev_id}/PCIeFunctions",
            get(pcie::get_pcie_functions),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/PCIeDevices/{dev_id}/PCIeFunctions/{func_id}",
            get(pcie::get_pcie_function),
        )
        // BIOS
        .route(
            "/redfish/v1/Systems/{system_id}/Bios",
            get(bios::get_bios),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Bios/Settings",
            get(bios::get_bios_settings).patch(bios::patch_bios_settings),
        )
        // LogServices (System)
        .route(
            "/redfish/v1/Systems/{system_id}/LogServices",
            get(log_service::get_system_log_services),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/LogServices/{log_id}",
            get(log_service::get_system_log_service),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/LogServices/{log_id}/Entries",
            get(log_service::get_system_log_entries),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/LogServices/{log_id}/Entries/{entry_id}",
            get(log_service::get_system_log_entry),
        )
        // Network Interfaces
        .route(
            "/redfish/v1/Systems/{system_id}/NetworkInterfaces",
            get(network_interfaces::get_network_interfaces),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/NetworkInterfaces/{nic_id}",
            get(network_interfaces::get_network_interface),
        )
        // Boot Options
        .route(
            "/redfish/v1/Systems/{system_id}/BootOptions",
            get(boot_options::get_boot_options),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/BootOptions/{option_id}",
            get(boot_options::get_boot_option),
        )
        // Processor Metrics
        .route(
            "/redfish/v1/Systems/{system_id}/Processors/{processor_id}/ProcessorMetrics",
            get(processor_metrics::get_processor_metrics),
        )
        // Memory Metrics
        .route(
            "/redfish/v1/Systems/{system_id}/Memory/{dimm_id}/MemoryMetrics",
            get(memory_metrics::get_memory_metrics),
        )
        // Secure Boot
        .route(
            "/redfish/v1/Systems/{system_id}/SecureBoot",
            get(secure_boot::get_secure_boot).patch(secure_boot::patch_secure_boot),
        )
        // Serial Console (WebSocket)
        .route(
            "/redfish/v1/Systems/{system_id}/SerialConsole",
            get(serial_console::serial_console_ws),
        )
        // Managers — all sub-routes use {manager_id} so the configurable
        // manager ID (default "1") is enforced in each handler.
        .route("/redfish/v1/Managers", get(managers::get_managers))
        .route(
            "/redfish/v1/Managers/{manager_id}",
            get(managers::get_manager),
        )
        .route(
            "/redfish/v1/Managers/{manager_id}/Actions/Manager.ResetToDefaults",
            post(managers::reset_to_defaults),
        )
        // Manager Network Protocol
        .route(
            "/redfish/v1/Managers/{manager_id}/NetworkProtocol",
            get(manager_network::get_network_protocol),
        )
        // Manager Ethernet Interfaces
        .route(
            "/redfish/v1/Managers/{manager_id}/EthernetInterfaces",
            get(manager_network::get_manager_ethernet_interfaces),
        )
        .route(
            "/redfish/v1/Managers/{manager_id}/EthernetInterfaces/{nic_id}",
            get(manager_network::get_manager_ethernet_interface),
        )
        // Manager LogServices
        .route(
            "/redfish/v1/Managers/{manager_id}/LogServices",
            get(log_service::get_manager_log_services),
        )
        .route(
            "/redfish/v1/Managers/{manager_id}/LogServices/{log_id}",
            get(log_service::get_manager_log_service),
        )
        .route(
            "/redfish/v1/Managers/{manager_id}/LogServices/{log_id}/Entries",
            get(log_service::get_manager_log_entries),
        )
        .route(
            "/redfish/v1/Managers/{manager_id}/LogServices/{log_id}/Entries/{entry_id}",
            get(log_service::get_manager_log_entry),
        )
        .route(
            "/redfish/v1/Managers/{manager_id}/LogServices/{log_id}/Actions/LogService.ClearLog",
            post(log_service::clear_manager_log),
        )
        // Task Service
        .route(
            "/redfish/v1/TaskService",
            get(task_service::get_task_service),
        )
        .route(
            "/redfish/v1/TaskService/Tasks",
            get(task_service::get_tasks),
        )
        .route(
            "/redfish/v1/TaskService/Tasks/{task_id}",
            get(task_service::get_task),
        )
        .route(
            "/redfish/v1/TaskService/TaskMonitors/{task_id}",
            get(task_service::get_task_monitor),
        )
        // Session Service
        .route(
            "/redfish/v1/SessionService",
            get(session_service::get_session_service),
        )
        .route(
            "/redfish/v1/SessionService/Sessions",
            get(session_service::get_sessions).post(session_service::create_session),
        )
        .route(
            "/redfish/v1/SessionService/Sessions/{session_id}",
            delete(session_service::delete_session),
        )
        // Account Service
        .route(
            "/redfish/v1/AccountService",
            get(account_service::get_account_service),
        )
        .route(
            "/redfish/v1/AccountService/Accounts",
            get(account_service::get_accounts).post(account_service::create_account),
        )
        .route(
            "/redfish/v1/AccountService/Accounts/{account_id}",
            get(account_service::get_account).patch(account_service::patch_account),
        )
        .route(
            "/redfish/v1/AccountService/Roles",
            get(account_service::get_roles),
        )
        .route(
            "/redfish/v1/AccountService/Roles/{role_id}",
            get(account_service::get_role),
        )
        // Event Service
        .route(
            "/redfish/v1/EventService",
            get(event_service::get_event_service),
        )
        .route(
            "/redfish/v1/EventService/Subscriptions",
            get(event_service::get_subscriptions).post(event_service::create_subscription),
        )
        .route(
            "/redfish/v1/EventService/Subscriptions/{sub_id}",
            get(event_service::get_subscription).delete(event_service::delete_subscription),
        )
        .route(
            "/redfish/v1/EventService/SSE",
            get(event_service::sse_stream),
        )
        // Certificate Service
        .route(
            "/redfish/v1/CertificateService",
            get(certificate_service::get_certificate_service),
        )
        .route(
            "/redfish/v1/CertificateService/CertificateLocations",
            get(certificate_service::get_certificate_locations),
        )
        .route(
            "/redfish/v1/CertificateService/Actions/CertificateService.GenerateCSR",
            post(certificate_service::generate_csr),
        )
        .route(
            "/redfish/v1/CertificateService/Actions/CertificateService.ReplaceCertificate",
            post(certificate_service::replace_certificate),
        )
        // Security Policy
        .route(
            "/redfish/v1/SecurityPolicy",
            get(security_policy::get_security_policy).patch(security_policy::patch_security_policy),
        )
        // Update Service
        .route(
            "/redfish/v1/UpdateService",
            get(update_service::get_update_service),
        )
        .route(
            "/redfish/v1/UpdateService/FirmwareInventory",
            get(update_service::get_firmware_inventory),
        )
        .route(
            "/redfish/v1/UpdateService/FirmwareInventory/{item_id}",
            get(update_service::get_firmware_inventory_item),
        )
        // License Service
        .route(
            "/redfish/v1/LicenseService",
            get(license_service::get_license_service),
        )
        .route(
            "/redfish/v1/LicenseService/Licenses",
            get(license_service::get_licenses).post(license_service::create_license),
        )
        .route(
            "/redfish/v1/LicenseService/Licenses/{license_id}",
            get(license_service::get_license),
        )
        // Chassis
        .route(
            "/redfish/v1/Chassis",
            get(trusted_component::get_chassis_collection),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}",
            get(trusted_component::get_chassis),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/Power",
            get(chassis_power::get_power),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/Thermal",
            get(chassis_thermal::get_thermal),
        )
        // PowerSubsystem (modern)
        .route(
            "/redfish/v1/Chassis/{chassis_id}/PowerSubsystem",
            get(chassis_power_subsystem::get_power_subsystem),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/PowerSubsystem/PowerSupplies",
            get(chassis_power_subsystem::get_power_supplies),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/PowerSubsystem/PowerSupplies/0",
            get(chassis_power_subsystem::get_power_supply),
        )
        // ThermalSubsystem (modern)
        .route(
            "/redfish/v1/Chassis/{chassis_id}/ThermalSubsystem",
            get(chassis_thermal_subsystem::get_thermal_subsystem),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/ThermalSubsystem/ThermalMetrics",
            get(chassis_thermal_subsystem::get_thermal_metrics),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/ThermalSubsystem/Fans",
            get(chassis_thermal_subsystem::get_fans),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/ThermalSubsystem/Fans/0",
            get(chassis_thermal_subsystem::get_fan),
        )
        // Sensors
        .route(
            "/redfish/v1/Chassis/{chassis_id}/Sensors",
            get(sensors::get_sensors),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/Sensors/{sensor_id}",
            get(sensors::get_sensor),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/NetworkAdapters",
            get(network_adapter::get_network_adapters),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/NetworkAdapters/{adapter_id}",
            get(network_adapter::get_network_adapter),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/NetworkAdapters/{adapter_id}/NetworkDeviceFunctions",
            get(network_adapter::get_network_device_functions),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/NetworkAdapters/{adapter_id}/NetworkDeviceFunctions/{func_id}",
            get(network_adapter::get_network_device_function),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/TrustedComponents",
            get(trusted_component::get_trusted_components),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/TrustedComponents/{component_id}",
            get(trusted_component::get_trusted_component),
        )
        // Assembly
        .route(
            "/redfish/v1/Chassis/{chassis_id}/Assembly",
            get(assembly::get_chassis_assembly),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/ThermalSubsystem/Fans/{fan_id}/Assembly",
            get(assembly::get_chassis_sub_assembly),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/PowerSubsystem/PowerSupplies/{psu_id}/Assembly",
            get(assembly::get_chassis_sub_assembly),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/NetworkAdapters/{adapter_id}/Assembly",
            get(assembly::get_chassis_sub_assembly),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Processors/{proc_id}/Assembly",
            get(assembly::get_system_sub_assembly),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Memory/{dimm_id}/Assembly",
            get(assembly::get_system_sub_assembly),
        )
        .route(
            "/redfish/v1/Systems/{system_id}/Storage/{ctrl_id}/Controllers/{cid}/Assembly",
            get(assembly::get_system_sub_assembly),
        )
        // EnvironmentMetrics
        .route(
            "/redfish/v1/Chassis/{chassis_id}/EnvironmentMetrics",
            get(environment_metrics::get_environment_metrics),
        )
        // Component Integrity
        .route(
            "/redfish/v1/ComponentIntegrity",
            get(component_integrity::get_component_integrity_collection),
        )
        .route(
            "/redfish/v1/ComponentIntegrity/{system_id}",
            get(component_integrity::get_component_integrity),
        )
        .route(
            "/redfish/v1/ComponentIntegrity/{system_id}/Actions/ComponentIntegrity.SPDMGetSignedMeasurements",
            post(component_integrity::spdm_get_signed_measurements),
        )
        .route(
            "/redfish/v1/ComponentIntegrity/{system_id}/Actions/ComponentIntegrity.SPDMGetSignedMeasurements/data",
            get(component_integrity::spdm_get_signed_measurements_data),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/Certificates",
            get(chassis_certificates::get_certificates_collection),
        )
        .route(
            "/redfish/v1/Chassis/{chassis_id}/Certificates/{cert_id}",
            get(chassis_certificates::get_certificate),
        )
        // Registries
        .route(
            "/redfish/v1/Registries",
            get(registries::get_registries),
        )
        .route(
            "/redfish/v1/Registries/{registry_id}",
            get(registries::get_registry),
        )
        // Telemetry Service
        .route(
            "/redfish/v1/TelemetryService",
            get(telemetry::get_telemetry_service),
        )
        .route(
            "/redfish/v1/TelemetryService/MetricDefinitions",
            get(telemetry::get_metric_definitions),
        )
        .route(
            "/redfish/v1/TelemetryService/MetricReports",
            get(telemetry::get_metric_reports),
        )
        .route(
            "/redfish/v1/TelemetryService/MetricDefinitions/{def_id}",
            get(telemetry::get_metric_definition),
        )
        .fallback(mockup_fallback)
        .layer(ODataComplianceLayer)
        .layer(axum::middleware::from_fn(crate::telemetry::metrics_middleware))
        .with_state(state)
}

fn mockup_router(state: Arc<AppState>) -> Router {
    Router::new()
        // Firmware-update entry points. Explicit routes take precedence over the
        // fallback, so these dynamic handlers mutate the store while every other
        // path falls through to the static fixture JSON.
        .route(
            "/redfish/v1/UpdateService/update-multipart",
            post(mockup_update::update_multipart),
        )
        .route(
            "/redfish/v1/UpdateService/update",
            post(mockup_update::update_push),
        )
        .route(
            "/redfish/v1/UpdateService/Actions/UpdateService.SimpleUpdate",
            post(mockup_update::simple_update),
        )
        // Stream-out: the fixture is fallback-only, so the SSE stream and the
        // (runtime) subscription lifecycle are mounted explicitly here. The
        // stream tick drives events over the same EventBus these read from.
        .route(
            "/redfish/v1/EventService/SSE",
            get(event_service::sse_stream),
        )
        .route(
            "/redfish/v1/EventService/Subscriptions",
            post(event_service::create_subscription),
        )
        .route(
            "/redfish/v1/EventService/Subscriptions/{sub_id}",
            get(event_service::get_subscription).delete(event_service::delete_subscription),
        )
        // External-twin ingest control-plane endpoint (outside the Redfish tree):
        // feeds `source = "external"` bindings resolved on the read/stream paths.
        .route(
            mockup_ingest::INGEST_PATH,
            post(mockup_ingest::ingest_state),
        )
        // Scenario trigger/lifecycle control-plane (P6 S2): arm a named scenario
        // on demand, list state, or reset. Also outside the Redfish tree.
        .route(
            mockup_scenario::SCENARIO_PATH,
            get(mockup_scenario::list_scenarios).delete(mockup_scenario::reset_scenarios),
        )
        .route(
            mockup_scenario::SCENARIO_ARM_PATH,
            post(mockup_scenario::arm_scenario),
        )
        .fallback(mockup_fallback)
        .layer(ODataComplianceLayer)
        .layer(axum::middleware::from_fn(
            crate::telemetry::metrics_middleware,
        ))
        .with_state(state)
}

/// Insert a completed Task into the mockup store and return its representation,
/// so the `@odata.id` handed back to the caller resolves on a follow-up GET.
/// The id is allocated store-wide so tasks never collide across callers.
fn complete_task(store: &crate::backend::mockup::MockupStore, name: &str) -> serde_json::Value {
    let id = store.next_task_id();
    let task_path = format!("/redfish/v1/TaskService/Tasks/{id}");
    let task = serde_json::json!({
        "@odata.id": task_path,
        "@odata.type": "#Task.v1_7_1.Task",
        "Id": id.to_string(),
        "Name": name,
        "TaskState": "Completed",
        "TaskStatus": "OK"
    });
    store.set(&task_path, task.clone());
    task
}

async fn mockup_fallback(
    axum::extract::State(state): axum::extract::State<Arc<AppState>>,
    req: axum::http::Request<axum::body::Body>,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let store = match &state.mockup_store {
        Some(s) => s,
        None => return StatusCode::NOT_FOUND.into_response(),
    };

    // Normalize: strip trailing slash so /redfish/v1/ and /redfish/v1 both hit the same key.
    let raw = req.uri().path();
    let path = if raw.len() > 1 {
        raw.trim_end_matches('/')
    } else {
        raw
    }
    .to_string();
    let method = req.method().clone();

    match method {
        axum::http::Method::GET => match store.get(&path) {
            Some(json) => axum::Json(json).into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        axum::http::Method::PATCH => {
            let body = match axum::body::to_bytes(req.into_body(), 1_000_000).await {
                Ok(b) => b,
                Err(_) => return StatusCode::BAD_REQUEST.into_response(),
            };
            let patch: serde_json::Value = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(_) => return StatusCode::BAD_REQUEST.into_response(),
            };
            store.patch(&path, &patch);
            // P4 actuation: settings that map to out-of-band configuration
            // (BIOS attributes, SecureBoot enablement) are relayed so the twin
            // can apply them to the real machine when it supports them.
            if path.ends_with("/Bios/Settings")
                || (path.starts_with("/redfish/v1/Systems/") && path.ends_with("/SecureBoot"))
            {
                mockup_control::relay_intent(store, &path, "PATCH", patch);
            }
            match store.get(&path) {
                Some(json) => axum::Json(json).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
        axum::http::Method::POST => {
            if path.ends_with("/Actions/ComputerSystem.Reset") {
                let system_path = path.split("/Actions/").next().unwrap_or(&path).to_string();
                let body = match axum::body::to_bytes(req.into_body(), 1_000_000).await {
                    Ok(b) => b,
                    Err(_) => return StatusCode::BAD_REQUEST.into_response(),
                };
                let action: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let reset_type = action
                    .get("ResetType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("On");
                let new_state = match reset_type {
                    "On" | "ForceOn" | "ForceRestart" | "GracefulRestart" => "On",
                    _ => "Off",
                };
                store.patch(&system_path, &serde_json::json!({"PowerState": new_state}));
                // P4 actuation: relay the intent to the twin (if configured) so
                // the model stays authoritative. The local flip above is instant
                // client feedback; the webhook call never blocks this response.
                mockup_control::relay_intent(store, &system_path, "ComputerSystem.Reset", action);
                StatusCode::OK.into_response()
            } else if path.ends_with("/Actions/VirtualMedia.InsertMedia") {
                let media_path = path.replace("/Actions/VirtualMedia.InsertMedia", "");
                if !store.contains(&media_path) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                let body = match axum::body::to_bytes(req.into_body(), 1_000_000).await {
                    Ok(b) => b,
                    Err(_) => return StatusCode::BAD_REQUEST.into_response(),
                };
                let action: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let image = action
                    .get("Image")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let image_name = image.rsplit('/').next().unwrap_or(image);
                let inserted = action
                    .get("Inserted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                // Optimistic local mutation for instant client feedback; the
                // twin (via the relayed intent) stays authoritative.
                store.patch(
                    &media_path,
                    &serde_json::json!({
                        "Inserted": inserted,
                        "Image": image,
                        "ImageName": image_name,
                    }),
                );
                mockup_control::relay_intent(
                    store,
                    &media_path,
                    "VirtualMedia.InsertMedia",
                    action,
                );
                StatusCode::NO_CONTENT.into_response()
            } else if path.ends_with("/Actions/VirtualMedia.EjectMedia") {
                let media_path = path.replace("/Actions/VirtualMedia.EjectMedia", "");
                if !store.contains(&media_path) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                // merge_json removes keys on null, so Image/ImageName disappear.
                store.patch(
                    &media_path,
                    &serde_json::json!({"Inserted": false, "Image": null, "ImageName": null}),
                );
                mockup_control::relay_intent(
                    store,
                    &media_path,
                    "VirtualMedia.EjectMedia",
                    serde_json::json!({}),
                );
                StatusCode::NO_CONTENT.into_response()
            } else if path.ends_with("/Actions/Bios.ResetBios") {
                // Reset pending BIOS settings. A merge patch of `{}` would not clear
                // existing attributes, so overwrite the Attributes object wholesale.
                let settings_path = path.replace("/Actions/Bios.ResetBios", "/Settings");
                match store.get(&settings_path) {
                    Some(mut settings) => {
                        if let Some(obj) = settings.as_object_mut() {
                            obj.insert("Attributes".to_string(), serde_json::json!({}));
                        }
                        store.set(&settings_path, settings);
                        StatusCode::OK.into_response()
                    }
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            } else if path.ends_with("/Actions/Manager.Reset") {
                // The simulated manager stays enabled; acknowledge the reset.
                // Only a Manager resource owns this action — a suffix match alone
                // would also accept e.g. /Systems/Server1/Actions/Manager.Reset.
                let manager_path = path.split("/Actions/").next().unwrap_or(&path);
                if manager_path.starts_with("/redfish/v1/Managers/") && store.contains(manager_path)
                {
                    StatusCode::OK.into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            } else if path.ends_with("/Certificates") && path.contains("SecureBootDatabases") {
                // Add a certificate to a SecureBoot database: atomically append a
                // member to the collection and serve a completed Task whose link
                // resolves.
                if !store.contains(&path) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                let body = match axum::body::to_bytes(req.into_body(), 1_000_000).await {
                    Ok(b) => b,
                    Err(_) => return StatusCode::BAD_REQUEST.into_response(),
                };
                let cert_req: serde_json::Value = match serde_json::from_slice(&body) {
                    Ok(v) => v,
                    Err(_) => return StatusCode::BAD_REQUEST.into_response(),
                };

                let cert_path_for_member = path.clone();
                let cert_id = match store.append_member(
                    &path,
                    |id| serde_json::json!({"@odata.id": format!("{cert_path_for_member}/{id}")}),
                ) {
                    Some(id) => id,
                    None => return StatusCode::NOT_FOUND.into_response(),
                };
                let cert_path = format!("{path}/{cert_id}");
                store.set(
                    &cert_path,
                    serde_json::json!({
                        "@odata.id": cert_path,
                        "@odata.type": "#Certificate.v1_9_0.Certificate",
                        "Id": cert_id.to_string(),
                        "Name": "Certificate",
                        "CertificateType": cert_req
                            .get("CertificateType")
                            .and_then(|v| v.as_str())
                            .unwrap_or("PEM"),
                        "CertificateString": cert_req
                            .get("CertificateString")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default(),
                    }),
                );

                let task = complete_task(store, "Add Certificate");
                axum::Json(task).into_response()
            } else if path.ends_with("/Actions/ComponentIntegrity.SPDMGetSignedMeasurements") {
                // Trigger evidence collection. Serve a completed Task whose link
                // resolves, but only if the target component actually exists.
                let component_path = path.split("/Actions/").next().unwrap_or(&path);
                if !store.contains(component_path) {
                    return StatusCode::NOT_FOUND.into_response();
                }
                let task = complete_task(store, "SPDM Get Signed Measurements");
                axum::Json(task).into_response()
            } else if path.contains("/Actions/") {
                // OEM actions: act only on what the resource advertises.
                // Vendor drivers (NICo) issue OEM actions the facade does not
                // model, but fixtures advertise them; a mistyped standard
                // action is not advertised and stays a 405. Advertised
                // actions are accept-and-relayed: the twin decides what, if
                // anything, to do with them, and the local state stands.
                let (base, action_name) = match path.split_once("/Actions/") {
                    Some((base, name)) => (base.to_string(), name.to_string()),
                    None => (path.clone(), String::new()),
                };
                let Some(resource) = store.get(&base) else {
                    return StatusCode::NOT_FOUND.into_response();
                };
                let advertised = resource
                    .get("Actions")
                    .and_then(|a| a.as_object())
                    .map(|actions| {
                        actions.iter().any(|(key, value)| {
                            key.trim_start_matches('#') == action_name
                                || value.get("target").and_then(|t| t.as_str())
                                    == Some(path.as_str())
                        })
                    })
                    .unwrap_or(false);
                if !advertised {
                    return StatusCode::METHOD_NOT_ALLOWED.into_response();
                }
                let body = match axum::body::to_bytes(req.into_body(), 1_000_000).await {
                    Ok(b) => b,
                    Err(_) => return StatusCode::BAD_REQUEST.into_response(),
                };
                let action: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                mockup_control::relay_intent(store, &base, &action_name, action);
                StatusCode::NO_CONTENT.into_response()
            } else {
                StatusCode::METHOD_NOT_ALLOWED.into_response()
            }
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}
