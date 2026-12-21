//! Intent translation: a relayed [`ControlIntent`] becomes an Air API
//! operation plan, or nothing (vbmc-rs already applied the optimistic local
//! mutation, so untranslatable intents degrade to local-only behaviour).
//!
//! Pure functions, no I/O — the mapping rules are the part worth testing:
//!
//! - `ComputerSystem.Reset` → per-node `bulk-reset/` (a hard power-cycle that
//!   also boots a non-running node) for on/restart types; Air exposes no
//!   per-node power-off, so shutdown types become an Air Agent `poweroff`
//!   instruction executed inside the guest.
//! - `VirtualMedia.InsertMedia`/`EjectMedia` → the node's `cdrom` assignment,
//!   which Air only accepts while the simulation is `INACTIVE`; elsewhere the
//!   call fails and the local simulation stands.
//! - `SecureBoot` PATCH → the node's `advanced.secureboot` (same `INACTIVE`
//!   constraint).
//! - BIOS `Settings` PATCH → nothing to translate (Air has no BIOS analog);
//!   vbmc-rs simulates it locally.

use std::collections::HashMap;

use vbmc_rs::twin::ControlIntent;

/// A Redfish PowerState for an Air node state string.
pub fn power_state(node_state: &str) -> &'static str {
    match node_state {
        "ACTIVE" => "On",
        "BOOTING" | "REBUILDING" => "PoweringOn",
        "SHUTTING_DOWN" => "PoweringOff",
        "INACTIVE" => "Off",
        _ => "Unknown",
    }
}

/// What to do with a relayed intent, as Air API terms.
#[derive(Debug, PartialEq)]
pub enum AirOp {
    /// `PATCH /simulations/nodes/bulk-reset/` for this simulation+node.
    BulkReset,
    /// A shell instruction executed in the guest by the Air Agent.
    ShellInstruction { commands: Vec<String> },
    /// `PATCH /simulations/nodes/{id}/` `cdrom` assignment (Air image id).
    AttachMedia { image_id: String },
    /// The same PATCH with `cdrom: null`.
    EjectMedia,
    /// `advanced.secureboot` on the node's `advanced` object.
    SetSecureBoot { enabled: bool },
    /// Nothing to apply to Air; the optimistic local mutation stands.
    None,
}

/// Map a relayed control intent to an Air operation.
///
/// `last_power` is the last Redfish PowerState pushed for the node, used to
/// resolve `PushPowerButton` (a toggle). `media` maps a Redfish `Image`
/// basename to an Air image id.
pub fn translate(
    intent: &ControlIntent,
    last_power: Option<&str>,
    media: Option<&HashMap<String, String>>,
) -> AirOp {
    match intent.action.as_str() {
        "ComputerSystem.Reset" => reset_op(intent, last_power),
        "VirtualMedia.InsertMedia" => {
            let image = intent.params.get("Image").and_then(|v| v.as_str());
            let Some(image) = image else {
                return AirOp::None;
            };
            match media.and_then(|m| m.get(image_basename(image))) {
                Some(image_id) => AirOp::AttachMedia {
                    image_id: image_id.clone(),
                },
                None => AirOp::None,
            }
        }
        "VirtualMedia.EjectMedia" => AirOp::EjectMedia,
        "PATCH" if intent.path.ends_with("/SecureBoot") => {
            match intent
                .params
                .get("SecureBootEnable")
                .and_then(|v| v.as_bool())
            {
                Some(enabled) => AirOp::SetSecureBoot { enabled },
                None => AirOp::None,
            }
        }
        _ => AirOp::None,
    }
}

fn reset_op(intent: &ControlIntent, last_power: Option<&str>) -> AirOp {
    let reset_type = intent
        .params
        .get("ResetType")
        .and_then(|v| v.as_str())
        .unwrap_or("On");
    match reset_type {
        // bulk-reset power-cycles, and boots a node that is not running.
        "On" | "ForceOn" | "ForceRestart" | "GracefulRestart" | "PowerCycle" => AirOp::BulkReset,
        // Air has no per-node power-off; run poweroff in the guest instead.
        "GracefulShutdown" | "GracefulOff" => AirOp::ShellInstruction {
            commands: vec!["poweroff".to_string()],
        },
        "ForceOff" => AirOp::ShellInstruction {
            commands: vec!["poweroff -f".to_string()],
        },
        // A power button toggles: on → shut down, off → (re)boot.
        "PushPowerButton" => match last_power {
            Some("On") => AirOp::ShellInstruction {
                commands: vec!["poweroff".to_string()],
            },
            _ => AirOp::BulkReset,
        },
        _ => AirOp::None,
    }
}

/// The basename of a Redfish `Image` URI (the `ImageName` vbmc-rs records).
pub fn image_basename(image: &str) -> &str {
    image.rsplit('/').next().unwrap_or(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn intent(action: &str, path: &str, params: serde_json::Value) -> ControlIntent {
        ControlIntent {
            system_id: "tray-01".to_string(),
            path: path.to_string(),
            action: action.to_string(),
            params,
        }
    }

    #[test]
    fn air_node_states_map_to_redfish_power_states() {
        assert_eq!(power_state("ACTIVE"), "On");
        assert_eq!(power_state("INACTIVE"), "Off");
        assert_eq!(power_state("BOOTING"), "PoweringOn");
        assert_eq!(power_state("REBUILDING"), "PoweringOn");
        assert_eq!(power_state("SHUTTING_DOWN"), "PoweringOff");
        assert_eq!(power_state("ERROR"), "Unknown");
        assert_eq!(power_state("whatever"), "Unknown");
    }

    #[test]
    fn on_and_restart_reset_types_bulk_reset() {
        for reset_type in [
            "On",
            "ForceOn",
            "ForceRestart",
            "GracefulRestart",
            "PowerCycle",
        ] {
            let intent = intent(
                "ComputerSystem.Reset",
                "/redfish/v1/Systems/tray-01",
                json!({"ResetType": reset_type}),
            );
            assert_eq!(translate(&intent, None, None), AirOp::BulkReset);
        }
    }

    #[test]
    fn shutdown_reset_types_become_guest_poweroff() {
        let graceful = intent(
            "ComputerSystem.Reset",
            "/redfish/v1/Systems/tray-01",
            json!({"ResetType": "GracefulShutdown"}),
        );
        assert_eq!(
            translate(&graceful, None, None),
            AirOp::ShellInstruction {
                commands: vec!["poweroff".to_string()]
            }
        );

        let force_off = intent(
            "ComputerSystem.Reset",
            "/redfish/v1/Systems/tray-01",
            json!({"ResetType": "ForceOff"}),
        );
        assert_eq!(
            translate(&force_off, None, None),
            AirOp::ShellInstruction {
                commands: vec!["poweroff -f".to_string()]
            }
        );
    }

    #[test]
    fn push_power_button_toggles_on_last_known_state() {
        let intent = intent(
            "ComputerSystem.Reset",
            "/redfish/v1/Systems/tray-01",
            json!({"ResetType": "PushPowerButton"}),
        );
        assert_eq!(
            translate(&intent, Some("On"), None),
            AirOp::ShellInstruction {
                commands: vec!["poweroff".to_string()]
            }
        );
        assert_eq!(translate(&intent, Some("Off"), None), AirOp::BulkReset);
        assert_eq!(translate(&intent, None, None), AirOp::BulkReset);
    }

    #[test]
    fn insert_media_maps_image_basename_to_air_image_id() {
        let mut media = HashMap::new();
        media.insert("ubuntu-22.04.iso".to_string(), "air-image-uuid".to_string());
        let intent = intent(
            "VirtualMedia.InsertMedia",
            "/redfish/v1/Managers/BMC/VirtualMedia/Cd",
            json!({"Image": "https://mirror.example.com/ubuntu-22.04.iso"}),
        );
        assert_eq!(
            translate(&intent, None, Some(&media)),
            AirOp::AttachMedia {
                image_id: "air-image-uuid".to_string()
            }
        );
    }

    #[test]
    fn insert_media_with_unknown_image_stays_local() {
        let intent = intent(
            "VirtualMedia.InsertMedia",
            "/redfish/v1/Managers/BMC/VirtualMedia/Cd",
            json!({"Image": "https://mirror.example.com/unknown.iso"}),
        );
        assert_eq!(translate(&intent, None, None), AirOp::None);
    }

    #[test]
    fn eject_media_translates_without_params() {
        let intent = intent(
            "VirtualMedia.EjectMedia",
            "/redfish/v1/Managers/BMC/VirtualMedia/Cd",
            json!({}),
        );
        assert_eq!(translate(&intent, None, None), AirOp::EjectMedia);
    }

    #[test]
    fn secure_boot_patch_translates_and_bios_settings_do_not() {
        let secure_boot = intent(
            "PATCH",
            "/redfish/v1/Systems/Server1/SecureBoot",
            json!({"SecureBootEnable": true}),
        );
        assert_eq!(
            translate(&secure_boot, None, None),
            AirOp::SetSecureBoot { enabled: true }
        );

        let bios = intent(
            "PATCH",
            "/redfish/v1/Systems/Server1/Bios/Settings",
            json!({"Attributes": {"boot_mode": "Uefi"}}),
        );
        assert_eq!(translate(&bios, None, None), AirOp::None);

        let ordinary = intent(
            "PATCH",
            "/redfish/v1/Systems/Server1",
            json!({"IndicatorLED": "Off"}),
        );
        assert_eq!(translate(&ordinary, None, None), AirOp::None);
    }
}
