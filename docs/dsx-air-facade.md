# DSX Air Façade

> **Status.** Option B is **implemented** (`vbmc-rs-dsx-air-adapter`, feature
> `dsx-air-adapter`), including the vbmc-rs-side interception of `VirtualMedia`
> and settings PATCHes. Option A remains a proposal. See the [Option B
> quick start](#option-b--an-air-adapter-as-the-external-twin).
>
> This page explains how vbmc-rs can front [NVIDIA DSX
> Air](https://docs.nvidia.com/dsx-air/) simulation nodes as BMCs, so
> Redfish-first bare-metal toolchains (NVIDIA NICo, Ironic, monitoring stacks)
> can drive them as if they were physical hosts. Two implementation options are
> compared; the recommendation is at the end.

## Goal

DSX Air is a cloud-hosted network/AI-factory simulation platform. A *node* in a
DSX Air *simulation* is a real virtual machine (libvirt/QEMU on an Air worker):
it boots, runs an OS, PXE-installs, and passes traffic over a simulated fabric.
What Air does **not** provide is a BMC. This façade adds one:

- **Real** — everything observable about the machine's lifecycle: power state,
  reset, revert-to-checkpoint, and the guest OS itself.
- **Fabricated** — everything the Air API does not model: hardware identity
  (e.g. a GB200 NVL72 compute tray), TPM, BIOS attributes, firmware inventory,
  sensors, virtual media slots.

The façade must be honest about which is which: power state may never be
fabricated (clients cross-check it against the reachable host OS), while
inventory fields may be freely synthesized (clients read them and trust them).

## The Air control surface

What the Air REST API (`https://api.dsx-air.nvidia.com/api/v3/`, NGC bearer
key) offers per node, mapped to BMC semantics:

| BMC operation | Air API | Constraint |
|---|---|---|
| Power state query | `GET /simulations/nodes/{id}/` → `state`, `status_from_worker` (raw libvirt status) | — |
| Hard reset (per node) | `PATCH /simulations/nodes/bulk-reset/` | Simulation must be `ACTIVE`; state field does not change — confirm via `history/` |
| Revert to checkpoint (per node) | `PATCH /simulations/nodes/bulk-rebuild/` | Simulation `ACTIVE`; the analog of a "reimage" |
| Power on / off (all nodes) | `PATCH /simulations/{id}/start/`, `…/shutdown/` | **Simulation-wide**: no per-node on/off |
| Boot order, CD-ROM, SecureBoot | `PATCH /simulations/nodes/{id}/` (`advanced.boot`, `cdrom`, `advanced.secureboot`) | **Simulation must be `INACTIVE`** — config-time, not runtime |
| Guest command execution | `POST /simulations/nodes/{id}/instructions/` (Air Agent runs shell commands in the guest) | Best-effort; enables a real "graceful shutdown" via `poweroff` |
| Event log | `GET /simulations/{id}/history/` | — |
| Console | VNC over Teleport (`vnc_console_url`) | Not a serial stream |

Required NGC scopes: `air:simulation_read`, `air:simulation_edit`,
`air:simulation_start_stop`.

### What this means for a client like NICo

NICo (NVIDIA Infra Controller) is Redfish-first: IPMI is a narrow fallback
(chassis power reset, BMC cold reset, one OEM DPU reset) and cannot stand
alone. Its pre-install checklist requires per-host On/ForceOff/
GracefulShutdown/ForceRestart, TPM 2.0 via `TrustedModules`, UEFI posture via
`Bios` attributes, firmware versions matching HCL pins, and ≥2 VirtualMedia
slots. Its provisioning loop, however, only exercises a smaller subset against
vbmc-rs: discovery, power state, reset, and PXE-first boot order plus
`trigger_reboot_if_needed` (see `HANDOFF-extensible-architecture.md` in the
NICo repo — NICo already tolerates vbmc-rs's no-op boot-order path).

Consequences:

- **Reads** (identity, TPM, BIOS, firmware inventory, sensors) are fabricated
  freely — the same pattern as NICo's own `bmc-mock`, which ships GB200/GB300
  NVL and BlueField hardware profiles.
- **Reset** maps cleanly to `bulk-reset/`.
- **Per-node On/Off has no direct mapping.** Practical options: a
  one-host-per-simulation topology (simulation start/stop becomes host
  power), an Air Agent `poweroff` instruction (graceful shutdown), or
  `NotSupported`.
- **Boot override, runtime virtual media, and runtime SecureBoot are
  impossible** — Air only accepts those edits while the simulation is
  `INACTIVE`. The NICo-compatible fallback is a *persistent* PXE-first boot
  order baked into the node config, which matches the existing NICo lab flow.
- **Attestation evidence cannot be fabricated** — it is cryptographically
  verified; leave `NotSupported` and exclude it from any checklist.

## Existing seams in vbmc-rs

Two architectural seams already exist and both are candidates:

1. **The `VmmBackend` trait + `Backend` enum** (`src/backend/mod.rs`). Real
   backends (Cloud-Hypervisor, QEMU, libvirt, KubeVirt) translate typed
   backend operations into hypervisor calls. Manage-only backends set
   `manages_existing_vms()` and return `NotSupported` from lifecycle methods
   they cannot perform. Adding a backend follows a documented recipe
   (`ARCHITECTURE.md`, "Adding a new backend").

2. **The twin façade** (`docs/twin-facade.md`, `src/twin/mod.rs`,
   shipping in simulate mode). A mockup store (DMTF mockup directory or
   generated fleet) provides structure and static fields; a binding table
   overlays dynamic values from formulas or an **external twin**:
   - Ingest: `POST /twin/v1/state` writes timestamped samples; stale samples
     resolve to an offline resource (`UnavailableOffline`), mirroring a real
     BMC whose feed dropped.
   - Actuation: `ControlIntent { system_id, path, action, params }` is
   POSTed to a `control_webhook` (fire-and-forget) after an optimistic local
   mutation; today only `ComputerSystem.Reset` is intercepted
   (`src/redfish/mockup_control.rs`).
   - Streaming: SSE/EventService and TelemetryService are driven from the
     state-change bus; scenarios are replayable in CI.

The second seam is, in effect, a shipped implementation of "stacked backend":
a fabricated data layer plus a pluggable control layer — just at the Redfish
layer rather than the backend layer.

## Option A — `air` VmmBackend with an embedded hardware profile

A new backend in the libvirt/KubeVirt family: manage-only, feature-gated
(`air`), one module `src/backend/air/` implementing `VmmBackend` against the
Air REST API, plus a config-driven hardware profile for the fabricated fields.

```toml
backend = "air"

[air]
api_url = "https://api.dsx-air.nvidia.com/api/v3/"
# NGC service key, never in the file:
#   AIR_API_KEY environment variable
poll_interval_seconds = 10
# "simulation" maps per-node On/Off to simulation start/stop (one host
# per simulation); "none" returns NotSupported for On/Off.
power_granularity = "simulation"

[systems.tray-01]
name = "GB200 Compute Tray 01"
simulation = "3314c8cf-c988-49aa-aebb-d455da16292b"
node = "38e03df0-2ac8-424d-90ee-799e82245330"

# Fabricated hardware profile served by the Redfish layer.
[systems.tray-01.profile]
manufacturer = "NVIDIA"
model = "GB200-NVL72-COMPUTE"
serial_number = "NVL72-TRAY-01"
bios_version = "1.8.0"
tpm_present = true
firmware = [
  { name = "BMC",   version = "24.09.0" },
  { name = "UEFI",  version = "1.8.0" },
]
```

### Operation mapping

| `VmmBackend` method | Air mapping | Notes |
|---|---|---|
| `vm_info` | `GET /simulations/nodes/{id}/` | Power state from `state`/`status_from_worker`; CPU/memory/storage from the node (real); UUID from the node ID |
| `vm_reboot`, `vm_force_reboot` | `bulk-reset/` | Hard reset; confirm via history |
| `vm_boot` | `bulk-reset/` (boots a non-running node) | Degraded: a running node reboots instead of staying on |
| `vm_shutdown` | Air Agent instruction (`poweroff`) or simulation `shutdown/` | See `power_granularity` |
| `vm_force_off` | simulation `shutdown/` or `NotSupported` | Simulation-wide caveat |
| `vm_delete` | node `DELETE` (simulation `INACTIVE`) | |
| `vm_set_secure_boot` | node `PATCH` `advanced.secureboot` | Only while `INACTIVE`; error otherwise |
| `vm_insert_iso` / `vm_eject_iso` | node `PATCH` `cdrom` | Only while `INACTIVE`; single slot |
| `vm_counters` | zeroed | Air exposes no per-node I/O stats; sensors are synthetic anyway |
| `vm_serial_console` | `NotSupported` | Air's VNC-over-Teleport is not a serial stream |
| `vm_create`, `vm_add_disk`, `vm_remove_device`, `vm_power_button` | `NotSupported` | `manages_existing_vms() = true` |
| `vm_get/set_boot_override` | `NotSupported` at runtime | Persistent PXE-first `advanced.boot` is set at topology time — the pattern NICo's lab flow already uses |

### Touchpoints

Follows the "Adding a new backend" recipe: `src/backend/air/{mod.rs,client.rs}`,
`Cargo.toml` feature `air` (adds `reqwest` — already a dependency), `Backend`
enum variant, `BackendType` in `src/config.rs`, construction in `src/main.rs`,
`examples/config-air.toml`. Additionally, the fabricated fields need the
Redfish handlers (`update_service.rs`, `bios.rs`, `trusted_component.rs`,
`processors.rs`, …) to read from a `[systems.<id>.profile]` section where they
currently hardcode `"vbmc-rs"` / `"Virtual"` strings — a useful generalization
independent of Air.

### Assessment

- Typed semantics: reset actions flow through the real task/power handlers,
  boot-override machinery, state persistence (`state.rs`), RBAC — everything a
  first-class backend gets. Any Redfish client (Ironic included) benefits.
- The fabrication story is the weak spot: every fabricated resource must be
  threaded through typed handlers and the profile schema. Rich vendor trees
  (a full NVL72 mockup with GPU sensors per the DMTF layout) mean growing the
  profile schema indefinitely.
- An Air API mock is needed for integration tests (the Air API is a SaaS).

## Option B — an Air adapter as the external twin

Keep simulate mode exactly as shipped; write a small external adapter process
(the "Air twin") that bridges Air ⇄ the twin seam. **No core vbmc-rs changes
beyond extending `ControlIntent` interception.**

```
   Redfish client (NICo)
        ▲   GET/PATCH/SSE (Redfish)
        │
┌───────┴────────┐  ingest: POST /twin/v1/state   ┌─────────────────┐
│    vbmc-rs     │  (node state, telemetry)       │ dsx-air-adapter │
│ simulate mode  │ ─────────────────────────────► │ (external proc) │
│                │                                 │  polls Air API  │
│ NVL72 mockup   │  ControlIntent webhook          │  PATCH bulk-    │
│ tree (static   │ ◄─────────────────────────────  │  reset/, instr. │
│ + bindings)    │  {system_id, path, action,      └────────┬────────┘
└────────────────┘   params}                                 │
                                                     api.dsx-air.nvidia.com
```

Responsibilities of the adapter:

- **Poll** `GET /simulations/nodes/` on a tick; push each node's
  `state`/`status_from_worker` as `power` samples and (optionally) history
  entries as log samples via ingest. The freshness TTL gives
  offline-on-stale for free: if the Air API (or adapter) dies, the BMC
  reports `UnavailableOffline` instead of lying — exactly a real BMC's
  behaviour.
- **Receive `ControlIntent`s** and translate:
  - `ComputerSystem.Reset` with `ForceRestart`/`On` → `bulk-reset/`
  - `GracefulShutdown`/`ForceOff` → Air Agent `poweroff` instruction, or
    simulation `shutdown/` in a one-host-per-simulation layout
  - `VirtualMedia.InsertMedia` (after interception is extended) → accept and
    simulate locally; apply the real `cdrom` patch only if the simulation
    happens to be `INACTIVE`
- **Structure** comes from an NVL72 DMTF mockup directory (identity, TPM,
  BIOS attributes, firmware inventory, sensor resources, both VirtualMedia
  slots) — arbitrary depth, no schema work in vbmc-rs. Telemetry bindings
  use `Formula` sources by default, `External` keys from the adapter where
  real signals exist.

```toml
# twin.toml sidecar in the mockup directory
[twin]
mode = "external"
control = "webhook"
control_webhook = "http://127.0.0.1:8090/intents"
freshness_ttl_seconds = 30

[[twin.binding]]
path = "/redfish/v1/Systems/tray-01"
pointer = "/PowerState"
source = "external"
key = "power"

[[twin.binding]]
path = "/redfish/v1/Chassis/GPU_0/Sensors/Temp0"
pointer = "/Reading"
source = "formula"
formula = { kind = "sine", min = 55.0, max = 85.0, period_s = 300 }
```

### Touchpoints

- Implemented as `vbmc-rs-dsx-air-adapter` (`src/dsx_air_adapter/`, feature
  `dsx-air-adapter`): config loading, a thin Air REST client, pure
  intent→operation translation, the poll loop, and the `/intents` webhook
  endpoint. Example config in `examples/config-dsx-air-adapter.toml`; the
  interception seam is covered by `tests/control_intent.rs` and the adapter
  against a mock Air API in its unit tests.
- The vbmc-rs gap is closed: the mockup fallback now intercepts
  `VirtualMedia.InsertMedia`/`EjectMedia` (204, optimistic local
  insertion/ejection) and relays `PATCH`es of BIOS `Settings` and `SecureBoot`
  alongside the existing `ComputerSystem.Reset` relay
  (`src/redfish/mockup_control.rs`, `src/redfish/mod.rs`).
- Fleet shape: one vbmc-rs instance per host, or the aggregator for a rack
  (P5 fleet support already routes ingest/intents by `system_id`).

### Quick start

```bash
# 1. The BMC: an NVL72-shaped mockup tree with a twin sidecar
#    (mockup dir + twin.toml, see examples/config-dsx-air-adapter.toml for the
#    twin.toml sidecar that binds PowerState to the adapter and points
#    control_webhook at it)
vbmc-rs simulate --dir ./my-nvl72-mockup --port 8000

# 2. The adapter: polls Air, feeds ingest, serves /intents
export AIR_API_KEY=nvapi-...
cargo build --features dsx-air-adapter
vbmc-rs-dsx-air-adapter -c examples/config-dsx-air-adapter.toml
```

`poll_interval_seconds` must stay below the twin's `freshness_ttl_seconds`
(default 10s): the adapter pushes every tick so the BMC degrades to
`UnavailableOffline` when Air (or the adapter) becomes unreachable — the same
way a real BMC reports a dropped feed.

### Assessment

- Fastest path: the seam is implemented and battle-tested (P0–P6 done);
  the adapter is a few hundred lines of polling/translation. The scenario
  replay harness can test the whole setup in CI.
- The fabrication story is the strong suit: the full DMTF mockup tree
  (including a BlueField BMC tree for the DPU side, which NICo pairs by
  serial number) is data, not code.
- The control path is eventually consistent (optimistic flip, then the
  adapter's authoritative state on the next ingest tick). For NICo's
  reset-then-wait-for-boot loop this is fine; for a client that demands
  synchronous reset semantics it is mushier than Option A.
- Scoped to simulate mode: a client relying on typed backend behaviour
  (Ironic's inspection, boot-override-once) sees the mockup's versions.

## Deployment: the in-simulation lab (Single-Node OpenShift)

For end-to-end training labs — NICo, the façade, and the rest of the AI
factory inside one DSX Air simulation — deploy the façade onto a
Single-Node OpenShift instance running as an Air node, next to NICo:

```text
DSX Air simulation
├─ AI factory fabric (leaf-spine, BlueField DPUs) and simulated hosts
├─ OOB network + oob-mgmt-server
└─ SNO node (OpenShift on one Air VM)
   ├─ NICo
   ├─ vbmc-rs × N            (chart: <release>-bmc-<systemId> Services)
   ├─ vbmc-rs-dsx-air-adapter × N
   └─ other Red Hat services
```

The `charts/dsx-air-facade` chart creates one (vbmc-rs, adapter) pair per
`[[node]]` mapping, including the mockup tree and `twin.toml` wiring:

```bash
kubectl create namespace vbmc-dsx-air   # or let the chart create it
kubectl -n vbmc-dsx-air create secret generic air-api-key \
  --from-literal=AIR_API_KEY=nvapi-...   # the lab user's own NGC key
helm install lab charts/dsx-air-facade
```

NICo's site config points each host's BMC at
`http://lab-dsx-air-facade-bmc-<systemId>.vbmc-dsx-air.svc:8000`.

Requirements and knobs:

- **Egress**: the adapters poll `api.dsx-air.nvidia.com` — the SNO node needs
  an internet-reachable interface (an Air outbound link or the OOB network).
  Without it, every BMC correctly degrades to `UnavailableOffline`.
- **Sizing**: a full lab (fabric + hosts + SNO at ~8 vCPU / 32 GiB) lands
  around 35–45 vCPU, inside the 300 vCPU / 50,000-credit partner trial
  allocation. The façade itself is small (100m/128Mi per BMC, 20m/32Mi per
  adapter by default).
- **Identity must be a recognized fixture**: NICo is not a naive Redfish client
  — its driver matcher (`crates/bmc-drivers/src/rules.rs` in the
  infra-controller repo) selects vendor drivers from identity fields
  (`Match::vendor` reads the *Chassis* manufacturer; the GB200/GB300 rules key
  on system and chassis models). The façade must therefore serve the identity
  of a **recognized fixture** — a bmc-mock hardware profile
  (`crates/bmc-mock/src/hw/`) or a libredfish mockup crawl
  (`dsx-ai-factory/libredfish/tests/mockups/`) — never an invented machine.
  Verified for GB200: the chart's bootstrap tree defaults to the Wiwynn
  profile (`WIWYNN` / `GB200 NVL` → rules `nvidia-gbx00-wiwynn` +
  `nvidia-gb200`), and the `nvidia_gb200` libredfish crawl (real NVIDIA
  OpenBMC: ServiceRoot `Vendor: NVIDIA`, `Product: "GB200 NVL"` → rules
  `nvidia-gbx00` + `nvidia-gb200`) routes to the **identical driver set**,
  with richer real OEM content (`#NvidiaChassis.AuxPowerReset`,
  ResetActionInfo, Settings objects) that the advertised-action tolerance
  accepts. Serve fixtures with `vbmc-rs simulate --dir/--mockup`, or mount
  them in-cluster via `bmc.mockupConfigMap`.
- **OEM-action tolerance**: vendor drivers issue OEM actions the façade does
  not model; the mockup fallback accept-and-relays any action the resource
  *advertises* (the OEM actions fixture trees carry), so those flows degrade
  to a no-op instead of a hard 405 — while mistyped standard actions stay
  405.
- **Images**: `ghcr.io/<owner>/vbmc-rs` and `…/vbmc-rs-dsx-air-adapter`,
  published by `Containerfile.dsx-air` + `images.yml`. The release tarballs
  also ship `vbmc-rs-dsx-air-adapter` for non-OpenShift fallbacks.

## Comparison


| | Option A — `air` backend | Option B — Air twin adapter |
|---|---|---|
| Core vbmc-rs changes | New backend module + feature + profile config + handler work | Interception extension (landed) + feature-gated adapter binary |
| New code location | `src/backend/air/` | `src/dsx_air_adapter/` (feature-gated `vbmc-rs-dsx-air-adapter` binary) |
| Fabricated data | Typed handlers + profile schema (must grow per field) | Arbitrary DMTF mockup tree (data, not code) |
| Control semantics | Typed, synchronous, task-tracked | Optimistic + eventual consistency via ingest |
| Real/fake split enforced by | `VmInfo` fields from Air; profile for the rest | Bindings: `External` = real, `Formula`/static = fake |
| Stale-feed behaviour | Errors surface per request | `UnavailableOffline` on TTL expiry (BMC-like) |
| Boot override, runtime media | `NotSupported` (Air constraint) | Accept-and-simulate, real patch when `INACTIVE` |
| Testability | Needs an Air API mock | Scenario replay harness already covers it |
| Serves non-NICo clients (Ironic) | Yes, as a first-class backend | Only simulate-mode semantics |
| Effort | ~1–2 weeks | Days |

## Recommendation

**Option B is the landed answer.** It answers the actual question — "can NICo
manage a DSX Air node?" — with the least code, reuses a shipped and tested
seam, and keeps the real/fabricated split explicit in `twin.toml` bindings
(anyone can see which fields are real at a glance). The NVL72/BlueField
mockup trees and the adapter's Air-API knowledge carry over unchanged if this
graduates.

**Graduate to Option A** if Air nodes need to be a first-class backend for
broader Redfish clients, or if the optimistic/eventual control semantics prove
insufficient. At that point the profile work in Option A is the piece worth
building regardless.

A full backend-layer stacking generalization (Option C — composing any data
layer under any control layer at the `VmmBackend` level) is deliberately *not*
proposed: the twin seam already provides that composition at the Redfish
layer, and duplicating it in the backend layer would add a second dispatch
mechanism for no new capability.

## Open questions

1. **Simulation stop→start semantics**: does a restarted simulation resume
   disk state or revert to its last checkpoint? Determines whether
   `power_granularity = "simulation"` is a *power cycle* or a *reimage*.
2. **Per-host addressing**: NICo's site config carries one BMC address per
   host. One vbmc-rs instance per Air node (simple, more processes) vs. the
   aggregator (one endpoint per rack, `system_id`-routed ingest).
3. **NICo driver matching — resolved by fixture alignment.** NICo gates
   discovery on a recognized vendor and selects vendor drivers from identity
   fields. The façade therefore serves a **bmc-mock fixture identity** (never
   an invented machine), so the matcher routes to the vendor driver already
   proven against that fixture; OEM actions the façade does not model are
   accept-and-relayed rather than rejected. Residual gap: driver flows whose
   effects NICo verifies beyond Redfish (raw IPMI `0x32 0xA1`, DPU-side
   checks) still need either façade-side implementation or lab-mode waivers —
   enumerate them per chosen fixture before building the lab.
4. **DPU side**: Air emulates BlueField DPUs as devices with their own OS but
   no BMC. A second mockup tree can present a BlueField BMC for reads
   (serial-number pairing included), but NICo's DPU verification (`set_nic_mode`,
   rshim) probes the DPU itself — those flows stay unsimulated.
5. **Attestation**: excluded by design. Evidence is cryptographically
   verified against a CA; a façade cannot forge it and should not try. Leave
   the resources absent and let `nico-pre` waive them for simulated hosts.
