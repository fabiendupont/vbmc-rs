# Why vbmc-rs

Several tools exist for simulating BMCs in virtual environments. This document explains why vbmc-rs exists alongside them and when to use each.

All statements about other tools are verifiable facts, checked against their upstream source code and documentation (November 2026). Where a tool's own documentation states its scope, that statement is quoted directly.

## The landscape

### VirtualBMC

[VirtualBMC](https://opendev.org/openstack/virtualbmc) is a Python tool from the OpenStack community that presents an IPMI interface backed by libvirt. Its README states: "This software is intended for CI and development use only."

VirtualBMC is IPMI-only. It does not speak Redfish, so it cannot be used to test Redfish-based provisioning workflows.

### sushy-tools

[sushy-tools](https://opendev.org/openstack/sushy-tools) is the Redfish counterpart to VirtualBMC, also from the OpenStack community. It ships two simulators: a static Redfish responder (read-only, serves static JSON) and the dynamic `sushy-emulator` virtual BMC. Facts verified against the `master` branch source (November 2026):

- **Backends.** Four Systems drivers: libvirt, OpenStack (Nova), Ironic, and a fake driver for scale-testing Ironic without VMs. Chassis, Managers, Storage, Drives, Volumes, VirtualMedia, and IndicatorLED use static configuration.
- **Feature sets.** Configurable via `SUSHY_EMULATOR_FEATURE_SET`: `minimum` (Systems with boot settings only), `vmedia` (plus Managers, VirtualMedia, EthernetInterfaces), `full` (adds Chassis, Thermal, Processors, BIOS, SecureBoot, Storage, Volumes, Registries). AccountService, CertificateService, and UpdateService controllers exist; TaskService is a static stub.
- **Authentication.** Optional HTTP Basic backed by an htpasswd-style file with bcrypt entries (`SUSHY_EMULATOR_AUTH_FILE`). There is no SessionService and no token-based authentication.
- **TLS.** Optional server-side TLS (`--ssl-certificate`/`--ssl-key`). No client-certificate (mTLS) authentication.
- **OData.** Responses include `@odata.context` URIs, but there is no `$metadata` document endpoint and no ETag support.
- **Events.** No EventService.
- **State.** Some state persists when `SUSHY_EMULATOR_STATE_DIR` is configured (OpenStack driver: boot mode, virtual media); other resources are held in memory or static config.
- **Deployment.** No Kubernetes integration; runs as a Python process (Flask/Werkzeug development server).
- **Upstream scope.** The README states: "It is not designed for use outside of development and testing environments. Please do not run sushy-tools in a production environment of any kind."

### kubevirt/redfish-controller

[kubevirt/redfish-controller](https://github.com/kubevirt/redfish-controller) is a Go-based Redfish API server purpose-built for KubeVirt and OpenShift Virtualization. It exposes KubeVirt VMs (grouped as chassis per namespace) through Redfish, supports VM power actions and VirtualMedia via DataVolumes, and ships with a Helm chart and operator.

It is a KubeVirt-only tool: there is no support for Cloud-Hypervisor, QEMU, libvirt, or mockup backends. It serves a subset of Redfish resources (ServiceRoot, Systems, Chassis, Managers, Tasks, VirtualMedia) with no `$metadata` endpoint, no Redfish session authentication (HTTP Basic only, with per-chassis user mappings), no event service, and no published DMTF Redfish Service Validator runs. TLS is delegated to the OpenShift route layer. Boot-override-once support requires the alpha KubeVirt RebootPolicy API (KubeVirt 1.8 / OCP 4.22).

### redfishMockupServer

The DMTF's [redfishMockupServer](https://github.com/DMTF/Redfish-Mockup-Server) is a Python HTTP server that serves static mockup directories. It is read-only — power actions do not change state, PATCH requests are not persisted. It requires a Python runtime.

## Where vbmc-rs fits

vbmc-rs is designed for environments where Redfish fidelity matters:

**Standards conformance.** vbmc-rs passes the official DMTF Redfish Service Validator on every CI run. The conformance report is published on the project site. OData compliance (proper `$metadata`, `@odata.context`, ETags, Link headers) is enforced by a Tower middleware layer, not sprinkled across handlers.

**Multi-backend.** Four hypervisor backends (Cloud-Hypervisor, QEMU, libvirt, KubeVirt) plus a mockup backend. The backend abstraction is compile-time dispatched (no vtable overhead) with feature flags for each backend.

**Stateful mockup mode.** vbmc-rs can serve DMTF mockup directories as live Redfish services where power actions change state and PATCH requests persist — replacing both redfishMockupServer and sushy-tools for client testing.

**Production-grade security.** Session-based authentication with argon2 password hashing, role-based access control (Administrator, Operator, ReadOnly), account lockout, TLS and mTLS via rustls, certificate hot-reload, and JSONL audit logging.

**Kubernetes-native.** Sidecar injection webhook, aggregator with OAuth (TokenReview + SubjectAccessReview), mTLS between components, Helm chart. kubevirt/redfish-controller also deploys on Kubernetes, but only against KubeVirt; vbmc-rs runs natively on Kubernetes with any backend, including mixed fleets.

**Attestation.** Keylime, Trustee, and swtpm integration for remote attestation, exposed through Redfish ComponentIntegrity resources. Unique to vbmc-rs.

**Single binary.** Rust, statically compiled, no runtime dependencies (except libvirt-dev when using the libvirt backend). OCI images available for container deployments.

## When to use what

| Scenario | Recommended tool |
|----------|-----------------|
| Testing IPMI-based workflows against libvirt VMs | VirtualBMC |
| Ironic/Sushy library development and testing | sushy-tools (its stated purpose) or vbmc-rs |
| Testing Redfish provisioning (Ironic, MAAS, Tinkerbell) | vbmc-rs |
| Redfish client library development and CI | vbmc-rs (mockup mode) |
| KubeVirt VM management via Redfish | vbmc-rs (kubevirt backend) or kubevirt/redfish-controller |
| Managing KubeVirt VMs on OpenShift with minimal setup | kubevirt/redfish-controller (if Basic auth and the resource subset suffice) |
| Simulating BMC fleets for monitoring/dashboards | vbmc-rs (mockup mode) |
| Quick read-only mockup serving | redfishMockupServer (if stateful mutations are not needed) |
