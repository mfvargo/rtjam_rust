# VM isolation and two-cable ALSA feasibility spike

## Status and goal

**Pending:** implement and run a bounded feasibility spike for the
[client regression suite](client-regression.md). Establish whether a dedicated,
resettable Linux VM can safely contain test execution and provide two
independent ALSA loopback paths matching the client's real PCM requirements.
Produce repeatable probes and evidence the future runner can consume.

This work combines the relevant isolation preflight and cleanup requirements
from [T02](../archive/testing/client-test-runner.md#preflight-and-reproducibility-checks)
with the paired-loopback experiment from
[T07](../archive/testing/client-alsa-cases.md#dedicated-vm-feasibility-experiment).
It is not a claim that either design has already been implemented or proven.

## Scope and boundaries

- Use the current build environment as the stable starting point; record the
  actual VM, kernel, ALSA and tooling versions used. Adapt the spike when that
  environment changes. Reference-artifact selection and provenance remain
  separate [T01](../archive/testing/client-build-baseline.md) responsibilities.
- Provision a dedicated disposable Linux VM and a minimal guest-side preflight
  and PCM probe. Network and audio tests run inside that VM, not on the shared
  host. Separate setup/provisioning from offline test execution.
- Use only synthetic patterns and test-only resources. No production service,
  credentials, external service repository, physical audio device, GPIO/I2C,
  or user files are inputs to the spike.
- Keep any permitted installation, module loading, device setup, and firewall
  changes inside the dedicated guest. Do not change host configuration, load
  host modules, mount host user paths/devices, or alter existing VMs/services.
  Obtain approval for a VM allocation or privileged host setup if required.
- A complete regression runner, HTTP/WebSocket/UDP peers, product changes,
  physical Pi behavior, and PCM fault injection are outside this spike. No
  application seam is authorized.

## Suggested approach

### VM and isolation

Choose an available VM manager that supports a private guest kernel, disposable
disk overlay or snapshot, bounded launch/stop, and a controller channel that
does not provide an external network route or shared host filesystem. Record
the choice, exact image identity, VM configuration, architecture, synthetic
MAC, and reset procedure; do not assume a particular hypervisor exists.
Transfer only a digest-verified probe bundle through a controlled channel.
Use an unprivileged guest user for probe execution, granting only required
guest audio permissions.

Provide a repeatable, bounded guest preflight and a small controller procedure
that:

1. Inspect VM networking, guest IPv4/IPv6 routes, DNS, and firewall policy.
   Verify there is no uplink, NAT, default gateway, or external DNS forwarding.
   Controlled probes to reserved test destinations must be denied locally;
   never contact a real external service. Confirm the guest can still use
   loopback for local fixtures.
2. Verify no host user directories, shared filesystem mounts, physical
   audio/GPIO/I2C devices, or credentials are exposed. Place a synthetic
   sentinel outside the VM and verify it is not accessible from the guest;
   inspect VM device/mount configuration as well as guest-visible resources.
3. Check exclusive access to client UDP port `9991` and the selected virtual
   PCMs. A collision is a reported infrastructure failure, not permission to
   change the client port or use another case's device.
4. Prove process-tree cleanup using a harmless supervised fixture with a child
   process, including a forced teardown. Confirm no descendants, socket
   owners, or PCM handles remain; quarantine/reset the VM on cleanup failure.
5. Write a guest-owned marker, reset the VM, and confirm the marker and
   process/resource state are gone. Repeat the synthetic preflight from a fresh
   reset and compare configuration, identity, and results.
6. Exercise a safe **negative control inside the disposable VM**: deliberately
   introduce a detectable local preflight violation, such as a guest-owned
   competing UDP listener or unexpected guest mount, and prove preflight
   reports failure. Restore the snapshot afterward. Do not add an external
   uplink to test the guard.

A failed or indeterminate containment check blocks the entire suite. Failure
to resolve DNS alone is not evidence that egress is blocked; retain the
configuration and local-denial evidence.

### Two independent ALSA cables

Provision guest kernel support for `snd-aloop` and compatible ALSA userspace.
Resolve actual card/subdevice names in the guest rather than relying on a
fixed card index. Start with T07's proposed mapping:

| Cable | Probe source | Probe sink representing client endpoint |
| --- | --- | --- |
| A, client capture input | Playback `hw:Loopback,0,0` | Capture `hw:Loopback,1,0` |
| B, client playback output | Playback `hw:Loopback,1,1` | Capture `hw:Loopback,0,1` |

This is a hypothesis, not a confirmed mapping. The real client requests
two-channel native-endian signed 16-bit, 48 kHz, 128-frame periods; capture
uses `RWInterleaved` and a 256-frame buffer, while playback uses
`MMapInterleaved`, a 512-frame buffer, and its actual period/buffer-derived
software thresholds. Consult the [ALSA source](../../../src/sound/alsa_thread.rs)
and [T07 contract](../archive/testing/client-alsa-cases.md#source-backed-pcm-contract)
for exact requests and record actual negotiated hardware/software values.
Rate and period are requested with nearest-value negotiation; report any
difference and block cases requiring values the device cannot supply.

Use a small standalone ALSA probe, independent of product sample-conversion
helpers. It should open all four endpoints with explicit formats and bounded
timeouts; record requested/negotiated values, start/read/write results,
endpoint identities, raw captures and errors. Avoid implicit `default`/`plug`
conversion or `arecord`/`aplay` defaults as the only oracle.

1. Feed distinctive left-only and right-only marker patterns through the two
   paths simultaneously; verify exact channel identity and sample values over
   a declared capture window. Swap patterns, then independently silence each
   source and verify the corresponding sink is silent while the other carries
   its marker. Compare to literal probe inputs, not product-generated output.
2. Check that the actual client-side capture and playback access modes can be
   opened and configured, including mmap playback and the requested software
   parameters. Record any unsupported or changed configuration explicitly.
3. Try recorder-first, feeder-first, and client-endpoint-first open/start
   orders. Record readiness/error events and select a bounded order based on
   observations, not arbitrary sleeps.
4. Hold each PCM endpoint and attempt a competing open; record whether it
   fails busy. Release all handles and show the endpoints can be reopened
   after teardown and after a VM reset.
5. Repeat the complete independent-cable probe from a fresh reset and retain
   both sets of raw captures and logs. If crossfeed, bypass, channel swap, or
   unexpected data is observed, fail the probe; do not substitute a null PCM
   or silently accept a software conversion layer as equivalent.

If the proposed mapping fails, investigate another guest-only mapping and
document the evidence. If no suitable mapping can be demonstrated, report the
R3 audio tier **blocked** with the exact missing capability and next action.

## Deliverables and results

- Versioned VM configuration/reset and preflight procedure; versioned guest
  probe code/scripts under the proposed `tools/client-regression/` harness
  root. Keep the implementation minimal and separate from production code.
- A reproducible command or short command sequence for provisioning, each
  probe, reset, and teardown, with prerequisites, timeouts, and expected exit
  statuses. Commands must not mutate a shared host.
- A machine-readable result plus human-readable summary containing VM/image
  identity, kernel/ALSA versions, routes/DNS/isolation results, PCM mapping,
  requested and negotiated settings, chosen startup order, probe outcomes,
  cleanup/reset evidence, and raw capture/log locations with digests.
- Explicit `passed`, `blocked`, `harness_error`, `case_timeout`, and
  `cleanup_failure` outcomes consistent with
  [T02](../archive/testing/client-test-runner.md#observation-journal-and-result-model).
  Preserve the first failure and evidence; a diagnostic rerun is a separate
  result, not retry-until-green.

## Doneness

- VM containment checks pass twice from fresh reset, including the negative
  control and process-tree cleanup. Host-resource isolation and local denial
  evidence are recorded; no external traffic or host devices were used.
- Both loopback paths pass the marker, silence, channel isolation, access-mode,
  configuration, startup-order, busy-ownership, teardown, and reset checks
  above on two fresh runs. Negotiated values and any limitations are recorded.
- A reviewer can reproduce the results using the documented commands and
  inspect the saved raw evidence. The report distinguishes successful proof,
  blocked capability, probe failure, and cleanup failure.
- Incorporate verified current-state findings and commands into
  [runtime and development](../../architecture/runtime-and-development.md)
  and the affected suite design/implementation docs. Update navigation and
  unresolved blockers; move this work item to `work-items/archive/testing/`
  only after its deliverable and documentation updates are complete.

A blocked spike is an actionable result but does **not** satisfy the passing
VM/ALSA gate or establish client regression parity. Do not report the test
suite as implemented based on this spike.
