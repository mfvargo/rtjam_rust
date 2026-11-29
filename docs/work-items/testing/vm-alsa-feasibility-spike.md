# VM isolation and two-cable ALSA feasibility spike

## Status and goal

**In progress:** implement and run a bounded feasibility spike for the
[client regression suite](client-regression.md). Establish whether the chosen
test environment can safely contain execution and provide two independent ALSA
loopback paths matching the client's real PCM requirements.
Produce repeatable probes and evidence the future runner can consume.

This work combines the relevant isolation preflight and cleanup requirements
from [T02](../archive/testing/client-test-runner.md#preflight-and-reproducibility-checks)
with the paired-loopback experiment from
[T07](../archive/testing/client-alsa-cases.md#dedicated-vm-feasibility-experiment).
It is not a claim that either design has already been implemented or proven.

## Execution direction and initial observations

The owner selected Docker on the shared `genie1` host for this spike, with
test ownership of its audio resources. The VM-specific procedure below is the
original proposal, not an instruction to alter or provision a VM; it needs to
be revised for the chosen container/host boundary before the isolation gate
can be evaluated. A container shares the host kernel and cannot reset
host-level ALSA state by being recreated.

On 2026-11-29, read-only inspection found the `genie1` Docker context available
and its host running Debian 13 with kernel `6.12.96+deb13-amd64`. The
`snd-aloop` module was available but not loaded; it was loaded with owner
approval and left loaded. The resulting virtual `Loopback` card was index 1,
with devices 0 and 1 each advertising eight playback and capture substreams.
An existing HDA controller is also listed; it must not be used by the spike.
The host `wireplumber` process had the virtual card's control node open; no
PCM node owners were observed by the unprivileged check. This does not prove
exclusive ownership or prevent later contention. The owner reports that the
headless host has no audio needs and that `wireplumber` passively monitors
through PipeWire.

The owner chose to leave `wireplumber` running and detect interference. A
network-disabled, read-only container ran as an unprivileged user with all
capabilities dropped and only the five loopback control/PCM nodes exposed.
Those nodes were visible with audio-group permissions. The existing
`rtjam-app:latest` image lacked the ALSA development package according to
`pkg-config`, so a separate probe image was built.

The [parameter probe](../../../tools/client-regression/alsa/probe/pcm-parameters.c)
opened and configured all four proposed endpoints simultaneously in restricted
fresh containers, both by numeric card index and by `Loopback` name. The
container could not read `/proc/asound/cards`, but name-based opens succeeded
with the virtual control node exposed. Each opening was nonblocking; this
does not establish the behavior of the client's blocking opens. The two
named-device runs negotiated:

| Endpoint | Access | Rate | Channels / format | Buffer / period | Start threshold / avail-min |
| --- | --- | --- | --- | --- | --- |
| Feeder | RW interleaved | 48000 | 2 / S16_LE | 512 / 128 | 1 / 128 |
| Client capture | RW interleaved | 48000 | 2 / S16_LE | 256 / 128 | 1 / 128 |
| Client playback | mmap interleaved | 48000 | 2 / S16_LE | 512 / 128 | 384 / 128 |
| Recorder | RW interleaved | 48000 | 2 / S16_LE | 256 / 128 | 1 / 128 |

These are observed settings, not proof of streaming or data isolation. The
probe rejected missing arguments and reported a missing loopback device.
After the repeated run, an unprivileged `fuser` check observed no PCM owners;
`wireplumber` still held the control node. The image ID was
`sha256:9f277b506386c8a6c5378a715741b5400652477db526007095c47c4c331c2a18`.
The session's retained output for the repeat had SHA-256
`ae1c132cc5638737a56e3c6a0330023a4ff88ffe14b7e0800984a0a68ea75324`.

No cable, parameter-negotiation, full containment, or reset gate has passed
yet. The recorded card index is an observation, not a stable configuration.
Demonstrate resource ownership and detect interference without changing
unrelated services. Design and verify container isolation, teardown and ALSA
reset independently of VM snapshots.

### Reproducing the parameter-only probe

The [Dockerfile](../../../tools/client-regression/alsa/probe/Dockerfile) builds
the probe independently of the product. Image provisioning requires package
repository access; test execution uses `--network none`. Build from the
repository root:

```sh
docker --context genie1 build --tag rtjam-alsa-probe:spike tools/client-regression/alsa/probe
```

Before each run, resolve the `Loopback` card on the host, inspect its virtual
nodes and group ownership, and check for competing PCM users. The following
example is specific to the observed card index 1 and group ID 29; do not run
it unchanged if either has changed. It must not expose the HDA card. A
successful exit means all endpoints were configured and closed; compare the
printed negotiated values with the case requirements separately. It does not
test sample flow.

```sh
docker --context genie1 run --rm --name rtjam-alsa-param-probe \
  --pull never --network none --read-only --user 65534:65534 \
  --group-add 29 --cap-drop ALL --security-opt no-new-privileges \
  --pids-limit 32 --memory 128m \
  --device /dev/snd/controlC1 \
  --device /dev/snd/pcmC1D0c --device /dev/snd/pcmC1D0p \
  --device /dev/snd/pcmC1D1c --device /dev/snd/pcmC1D1p \
  rtjam-alsa-probe:spike \
  hw:Loopback,0,0 hw:Loopback,1,0 hw:Loopback,1,1 hw:Loopback,0,1
```

Afterward, verify the specific container is gone and the PCM nodes have no
owners. A future runner needs bounded cleanup and stronger ownership checks;
an unprivileged `fuser` observation alone is not proof of exclusivity.

### Initial streaming experiments

The [streaming probe](../../../tools/client-regression/alsa/probe/pcm-stream.c)
uses simultaneous independent feeder and playback writers with capture
readers. It checks literal stereo markers, retains captured native-endian
samples as hex, and reports the first PCM error without recovery or retries.
It is a probe, not the client or a finished regression oracle.

The first marker attempt received partial correct samples on both cables but
failed with `EPIPE` while waiting on the recorder. A separate diagnostic
attempt with timestamped operations also received partial correct samples but
failed with `EPIPE` on the feeder. Both attempts exited nonzero; neither
establishes a successful capture window or cable independence. The respective
raw log SHA-256 digests are
`3594192b67ca2add7f02be1d36419679e66e70ca8f4223a8641d0a5e01b56fc5`
and `852570cd87075f9bd3a094c48c9d405c6123062782403e27bcb8ecef4e06e41b`.
The diagnostic image ID was
`sha256:8496c2c198392d1e7078aa225efc147918ba095771a28667165b65e8f1ff785a`.
No PCM owners were observed by unprivileged checks afterward.

The host uses `CONFIG_HZ=250` and the loopback module's default jiffies timer;
the system timer reports 4 ms resolution. A 128-frame period at 48 kHz is
about 2.67 ms, so timing is a plausible contributor, not a proven root cause.
The first probe also used small fixture-side buffers, even though only the
client-side buffers must match the product. Investigate fixture buffering and
startup separately without changing client parameters or concealing failures.

A separate owner-approved experiment increased only the feeder and recorder
buffers to 2048 frames. Client capture and playback remained at 256 and 512
frames, respectively. The recorder captured 512 expected frames and client
capture received 384 expected frames before client playback failed with
`EPIPE`; this experiment also exited nonzero. Its diagnostic trace includes
playback wait intervals of approximately 8 and 12 ms. These observations do
not isolate the cause or establish that a larger fixture buffer fixes the
client-side timing issue. The raw log SHA-256 is
`9a52497f5beaf942bbe133260659bf97f50930ba24d9a80eb9f7f7e8797f1b8a`,
and the image ID is
`sha256:acbeb4bfc53112ded510708edf8e839654fc9c795c6ee9fcdf5607110277bfbe`.
The container exited and no loopback PCM owners were observed by an
unprivileged check afterward. Marker swapping, silence controls, fault
controls, and repeatability remain unproven.

To reproduce the larger-fixture experiment, apply the same host identity,
permissions, ownership, and teardown checks as the parameter probe. In the
example command above, add `--entrypoint /usr/local/bin/pcm-stream` before the
image name and append `markers` after the four PCM names. The supported
phases also include `swapped`, `silence-a`, and `silence-b`.
Capture the complete output and exit status; each capture line includes raw
S16 native-endian interleaved sample bytes encoded as hex. The probe's
10-second internal deadline does not replace a supervisor's outer watchdog
and explicit container cleanup.

### Virtual-clock investigation

The host provides `snd-dummy` with an `hrtimer` parameter and has
`CONFIG_HIGH_RES_TIMERS=y`; `snd-dummy` was not loaded during the read-only
inspection. The loopback card's `/proc/asound/card1/timer_source` is writable
by root and was empty, selecting the default timer. The module parameter's
`modinfo` description describes a PCM sound-card timer source; do not assume
the newer driver's direct `hrtimer` option exists on this kernel.

Upstream Linux 6.12's [dummy driver](https://github.com/torvalds/linux/blob/v6.12/sound/drivers/dummy.c)
has a high-resolution PCM timer, while its
[loopback driver](https://github.com/torvalds/linux/blob/v6.12/sound/drivers/aloop.c)
can use a PCM timer source and checks that timer resolution matches the PCM
period. These source observations motivate, but do not prove, a possible
experiment: run a 48 kHz, 128-frame virtual dummy PCM as a clock, point the
loopback card at its PCM timer, and repeat the streaming probe. Confirm the
host's actual driver behavior, clock lifetime, loopback negotiation and
cleanup, and ensure the clock cannot silently stop or underrun.

With owner approval, `snd-dummy` was loaded with `hrtimer=1`. The
[controller](../../../tools/client-regression/alsa/probe/run-virtual-clock.sh)
temporarily selects `hw:Dummy,0,0` as the loopback timer, runs an unprivileged,
network-disabled container with only the virtual nodes, and attempts to
restore the original timer and check PCM ownership on exit. An intentional
container-start failure confirmed restoration on that error path. This does
not prove cleanup after a host crash, forced controller termination, or loss
of access; preflight must fail closed if the source is unexpectedly set.
Both virtual modules remain loaded.

The virtual-clock probe ran the `markers`, `swapped`, `silence-a`, and
`silence-b` phases twice, each in a fresh container. Each endpoint captured
512 frames matching the literal stereo pattern or silence; the clock was
running and progressed, and the controller reported timer restoration and no
PCM owners after each attempt. The independent
[capture verifier](../../../tools/client-regression/alsa/probe/verify-captures.mjs)
checked all 16 raw S16_LE windows and rejected a deliberately corrupted
capture. Earlier jiffies-timer failures remain separate evidence.

These are short windows on the same host, not fresh kernel resets, a long-run
stability test, or a full suite isolation proof. The probe discards initial
silence while aligning non-silent markers; constant sample values cannot prove
frame ordering or detect missing or duplicated identical frames. The first run
used image
`sha256:415a9a6e4b6ff8181f6e169d6cc1c99ea920a3a3d8f9bf2f1e6d9bbc27250227`;
the retained evidence bundle has SHA-256
`0f1f4a356bdb10db24e29497930a9edaaf40b80f262b5e8e81a371de49993b26`.
Startup-order variations, competing opens, forced process-tree teardown,
reset semantics, longer-duration stability, and the full containment gate
remain open.

To reproduce one phase, first ensure the two virtual modules are available,
the dummy `hrtimer` is enabled, and no other work uses the virtual PCMs. Build
the image using the command above and record its image ID. The controller
requires remote Docker access and noninteractive `sudo -A` for PCM ownership
checks and temporary timer changes:

```sh
ssh genie1-docker 'bash -s -- IMAGE_SHA256 markers' \
  < tools/client-regression/alsa/probe/run-virtual-clock.sh
```

Replace `IMAGE_SHA256` with the actual `sha256:...` image ID, save the entire
output and exit status, and verify restoration independently. Run the other
three phases separately. On a little-endian host, validate each saved log with
`node tools/client-regression/alsa/probe/verify-captures.mjs PHASE LOG`.

[ALSA's file and null plugins](https://www.alsa-project.org/alsa-doc/alsa-lib/pcm_plugins.html)
are userspace-only candidates for supplemental tests; their mmap and timing
behavior remain unverified. The
[virtualalsa/pcmtest driver](https://github.com/ivanorlov2206/virtualalsa)
offers pattern generation and fault injection but documents restrictions that
make it unsuitable to assume as a substitute for the stereo cable proof.

## Original VM proposal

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
With `alsa` 0.9.1 the client's rate and period setters call the non-`_near`
ALSA functions despite the `ValueOr::Nearest` direction argument. The C probe
uses `*_near` instead. Record actual values and setter mode; block cases
requiring values the device cannot supply.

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
