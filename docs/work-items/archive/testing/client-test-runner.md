# Client regression suite: isolated runner and observation journal

## Purpose and status

Define the test VM, per-case resource ownership, child-process lifecycle,
readiness evidence, observation journal, result categories, and first vertical
slice for the [client regression suite](../../testing/client-regression.md).

**Planning status:** complete for T02. No VM, supervisor, mock peer, virtual
PCM, or isolation check has been provisioned or executed. The initial runner
launches the T01 executable directly; this does not select the production
distribution format. The open native-versus-container discussion is
[A15](../../architecture/next-analysis.md#a15-runtime-packaging-and-distribution-direction).

## Source-backed runner constraints

- The product client is the `rtjam_sound` Cargo example. Its CLI has an ALSA
  flag and input/output device arguments; use the exact argument names/defaults
  from [the example](../../../../examples/rtjam_sound.rs) and pass explicit virtual
  PCM names in end-to-end cases.
- [client::run](../../../../src/sound/client.rs) loads `settings.json` relative to
  the process working directory, attempts registration, and retries forever
  at two-second intervals while no token is obtained. It starts WebSocket and
  optional hardware threads, sleeps one second before creating the engine,
  then starts ALSA/JACK and ping threads before entering
  [run_main_loop](../../../../src/sound/client.rs). A process-alive check or a fixed
  sleep is therefore not startup readiness.
- [JamEngine::new](../../../../src/sound/jam_engine.rs) constructs a UDP socket on
  fixed port `9991`. [sock_with_tos::new](../../../../src/common/sock_with_tos.rs)
  binds `0.0.0.0:9991` and unwraps socket setup errors. Only one client may own
  this port in a network namespace at a time.
- The main loop is intentionally long-running and has no ordinary stop path.
  The audio thread handle is discarded after backend selection; the other
  handles are not joined before the main loop. `StopAudio` is not equivalent
  to stopping the process. Supervise the whole process tree and treat harness
  teardown as distinct from a product graceful-shutdown assertion.
- [ALSA setup](../../../../src/sound/alsa_thread.rs) requests two-channel S16
  interleaved capture and mmap-interleaved playback with fixed rate/period
  settings. The ALSA adapter and exact loopback/fault feasibility belong to
  [T07](client-regression-planning.md#t07-alsa-devices-conversion-and-fault-injection);
  this runner allocates and records the device capability without replacing
  those behavior tests.
- [get_my_mac_address](../../../../src/utils.rs) uses the system's MAC address when
  available. Give each isolated test environment a deterministic virtual MAC
  and record it; do not let an external network or host interface determine
  client identity.
- The client uses OS subprocesses for some administrative effects and requests
  maximum thread priority for its ALSA thread. Keep it unprivileged, constrain
  it to a disposable VM, provide only explicit safe fixture tools, and record
  realtime scheduling limits and observed failures. Do not rely on a shared
  host's privileges or toolchain.

## Environment topology

Use the dedicated Linux VM proposed by the
[suite architecture](../../testing/client-regression.md#recommended-dedicated-environment).
The VM, not a generic container on a shared host, owns the kernel audio loopback,
network namespace, filesystem snapshot, and process supervisor.

```text
Test controller / CI host
  - starts, resets, and destroys disposable VM snapshots
  - transfers only hash-verified artifact + case bundle; no host path mounts
  |
  +-- Dedicated test VM (fixed test-only MAC; no NAT/default route/uplink)
        - VM kernel + snd-aloop; no physical host audio/GPIO/I2C devices
        - egress denied for IPv4 and IPv6; no external DNS forwarder
        - per-case supervisor and cgroup/process scope
            - local HTTP/WebSocket/UDP fixtures and observers
            - rtjam_sound reference OR candidate, never both at once
            - ALSA feeder/recorder using reserved virtual PCMs
            - case-owned HOME, TMPDIR, working directory, and journal
```

Keep all peers in the guest. The guest may use loopback and an isolated
test-only interface; neither may have a route to the public network. Local
test configuration should point directly to peer addresses. For cases that
exercise compiled-in service defaults, use a local-only resolver/hosts mapping
and controlled local redirection or a blocked route. Log which path was used.
The resolver must not forward queries outside the VM, and firewall rules must
deny and record all non-local egress, including IPv6.

Do not mount the host home directory, user configuration, credentials, audio
devices, GPIO, or I2C devices into the VM. Transfer the executable and
case-owned input bundle through a narrow controller channel, verify their
digests inside the guest, and make the executable read-only. Run each case in
a disposable VM disk overlay or resettable snapshot with its own writable
working directory. The working directory must contain only synthetic
configuration and case-owned outputs.

Initially serialize reference/candidate executions and all cases sharing the
fixed UDP port or virtual PCM pair. Parallelism is allowed only after each
worker has independent network and ALSA resources and the isolation checks
prove no shared ownership. Network namespaces alone do not isolate kernel
ALSA devices. A future container artifact may be invoked through an adapter
inside this VM, but its ALSA/device permissions must be specified after A15;
this plan does not require or authorize that adapter now.

## Resource and case ownership

| Resource | Owner and rule |
| --- | --- |
| Guest filesystem | Runner-owned disposable overlay; per-case CWD/HOME/TMPDIR and output directory. No host paths or persistent user files. |
| Client settings | Case fixture, generated under the case CWD. Expected output files are captured before overlay discard. |
| Client executable | T01 artifact identified by manifest and digest; read-only in guest. Reference and candidate never overlap in one run. |
| Process tree | One case supervisor scope/cgroup owns client, local peers, feeders, and any allowed fixture subprocesses. No shell wrapper that obscures the actual client PID. |
| UDP `9991` | Exclusive lease for one client; verify free before launch and after teardown. Do not randomize the product port. |
| HTTP/WebSocket ports | Peer-owned loopback ports recorded in the case manifest; choose dynamically for explicit-URL cases. Compiled-default cases must document their local mapping. |
| ALSA | Guest `snd-aloop` only; allocate distinct capture/playback cable ends and reserve them for one case unless T07 proves safe subdevice parallelism. |
| Network | Test-only VM interface and local peers; no NAT, default gateway, host bridge to external networks, or DNS forwarding. |
| Identity/time | Deterministic virtual MAC per reference/candidate pair; record VM clock/timezone/locale. Do not freeze monotonic time or ALSA pacing. |
| Host tools | No inherited host `PATH` or environment. Provide a guest allowlist of tools and exact versions needed by the case. |

Per-case `settings.json`, fixture executables, and output paths must be
generated from versioned synthetic inputs. Set a dedicated unprivileged guest
user with only the required audio-device group/permissions. Grant realtime
priority capability only inside the VM if the declared ALSA tier requires it;
record the actual scheduling result. Synthetic tokens and MACs only: never
copy production credentials into a guest, fixture, trace, or report.

## Case descriptor and environment manifest

Each case supplies a machine-readable descriptor. Choose the serialization
format during implementation, but preserve these fields:

- Stable case ID, coverage area, tier, priority, and reference/candidate role.
- Artifact-manifest digest, target/profile, expected CLI arguments, and source
  identity from [T01](client-build-baseline.md).
- VM image/kernel digest and required capabilities (network policy, local
  peer set, UDP port lease, ALSA PCM identifiers, realtime scheduling if
  required).
- Case CWD/HOME/TMPDIR, fixture configuration, environment allowlist, synthetic
  identity, and permitted filesystem/process effects.
- Fixture startup order and readiness predicates; client readiness predicates;
  stimulus sequence; capture sources; expected observations/oracle references.
- Independent startup, stimulus, capture, and teardown deadlines. These are
  harness budgets, not new product latency guarantees.
- Cleanup ownership and any intentional expected process exit, peer failure,
  or blocked capability.

Record one environment manifest per VM run, referenced by every case:

- VM image and kernel digests/versions; guest architecture/CPU and memory
  allocation; clock source, timezone, locale, and scheduler limits.
- Reference/candidate artifact manifest IDs and binary digests.
- Network interfaces, fixed MAC, routes, firewall policy/counters, local DNS
  mapping, peer addresses, and any port redirection.
- `snd-aloop` availability/version, PCM names/subdevices/ownership, ALSA
  userspace/native-library versions, and negotiated parameters when observed.
- Guest user and group, realtime capabilities, allowed tool inventory, and
  supervisor version.
- Initial process/socket/device state and the snapshot/reset identifier.

An unavailable required capability makes its tier **blocked**, not skipped or
passed. A missing R3 loopback PCM need not erase a valid R1/R2 result, but the
required R3 gate must remain visibly blocked until its preflight succeeds.

## Runner lifecycle

Every case moves through explicit states. Any failure after allocation goes
through bounded teardown and produces a report; no error path may skip cleanup.

| State | Required actions and transition evidence |
| --- | --- |
| `preflight` | Verify image/artifact identities, no outside route or DNS forwarder, egress-deny policy, no shared host paths/devices, supervisor permissions, and required ports/PCMs. Missing required capability -> `blocked`; isolation uncertainty -> fail closed. |
| `reset` | Restore the declared clean VM snapshot/overlay and deterministic network/audio identity. Confirm no prior case process, UDP listener, PCM owner, or writable case output remains. |
| `allocate` | Lease port `9991`, peer ports, ALSA cable endpoints, case directory, synthetic MAC, and process scope. No concurrent owner of shared resources. |
| `launch_fixtures` | Start only the case's local peers/observers and ALSA feeder/recorder. Wait for their health checks before launching the client. Record readiness events, not sleeps. |
| `launch_client` | Execute the verified artifact directly with the case CWD, controlled environment, and explicit ALSA arguments. Capture stdout/stderr separately. Start it in its own process scope/cgroup. |
| `await_ready` | Wait for that case's externally observable readiness predicates before its deadline. Process liveness and logs alone are insufficient. Registration, WebSocket, UDP, and audio predicates are enabled only when the case requires them. |
| `stimulate` | Apply the declared deterministic external stimuli and fault schedule. Record their inputs, sequence, and monotonic timestamps. Never retry a stimulus until it passes. |
| `capture` | Collect raw peer events/bytes, UDP observations, PCM recordings/negotiation, files, process status, and timing for the declared capture window. Preserve raw evidence before normalization. |
| `compare` | Apply the case's independent oracle and reviewed normalization rules. Keep expected behavior mismatch distinct from reference instability and infrastructure failure. |
| `teardown` | Stop the client scope and fixtures, release PCM/port leases, verify no descendants or open resources remain, seal evidence, then discard/reset the writable VM overlay. |
| `report` | Emit one machine-readable terminal result and a human-readable summary with environment/artifact links, evidence locations, and any blocked capability. |

### Readiness rules

The case descriptor defines which events establish readiness. For example:

- Registration cases wait for the local API fixture to observe the expected
  request and return the synthetic token.
- WebSocket cases additionally wait for the local WebSocket peer to observe the
  expected handshake/room actions.
- Audio cases require the actual PCM endpoints to be open and, where needed,
  a marked signal to traverse the client path. T07/T08 define the exact ALSA
  observation and signal thresholds.
- UDP cases require an observed client datagram or a separately verified bind
  plus the first required protocol exchange. A free port before launch proves
  availability, not client readiness.

`client::run` can wait forever on registration failure, and `run_main_loop` is
long-running. The harness therefore imposes a finite case-specific deadline,
classifies timeout by the active state, captures evidence, and tears down the
entire scope. Do not add a generic sleep as a readiness substitute. The
client's existing one-second hardware delay remains part of its behavior; the
supervisor waits on events while that code runs.

### Teardown policy

Normal client cases are not expected to exit on their own. At case completion,
signal the case-owned process scope with `SIGTERM`, wait a finite configured
harness grace period, then kill the remaining scope (for example via cgroup
cleanup). The grace period is teardown policy, not a graceful-shutdown parity
assertion. Capture exit code/signal, then verify all descendants are gone,
UDP `9991` can be rebound, ALSA handles are released, fixtures have stopped,
and only case-owned paths contain outputs. A failed cleanup is a hard
infrastructure failure and prevents reuse of the VM until reset/replacement.

Cases expressly testing a client-initiated exit use their own expected-exit
oracle and must not be confused with supervisor teardown. The
[T03 case plan](client-config-admin-cases.md) and T10 define those cases.

## Observation journal and result model

Write an append-only per-run journal with a monotonic event sequence and both
monotonic and UTC timestamps. Journal records reference immutable raw blobs
rather than embedding unbounded audio/network captures. Minimum event fields:

| Field | Meaning |
| --- | --- |
| `run_id`, `case_id`, `attempt_id` | Unique run/case and intentional replay identity; an attempt is not an implicit retry |
| `artifact_role`, `artifact_manifest_digest`, `binary_digest` | Which immutable reference/candidate was executed |
| `environment_manifest_digest`, `snapshot_id` | Exact execution environment and reset source |
| `event_seq`, `monotonic_ns`, `utc_time` | Stable event ordering plus human correlation |
| `state`, `event_type`, `actor` | Runner state, observation/stimulus/fault/exit/cleanup event, and owning component |
| `process_scope`, `pid`, `exit_status` | Client/fixture ownership and observed process result; PIDs alone are not durable IDs |
| `resource_ids` | Port, PCM/subdevice, CWD, fixture endpoint, and network namespace/VM identity |
| `observation_ref`, `sha256`, `byte_count` | Raw trace/audio/log/file blob identity and integrity |
| `normalization_id`, `oracle_id` | Reviewed comparison rule and expected-output provenance when applicable |
| `result_code`, `reason`, `related_event_ids` | Terminal classification and concise causal chain |

Capture stdout/stderr, fixture request/response events, UDP packet metadata and
payloads, ALSA negotiation/recordings, filesystem deltas, process exit/signal,
and pre/post resource inventories as applicable. Preserve raw and normalized
views separately. Use only synthetic credentials; redact tokens from human
summaries and do not export unredacted debug logs outside the private test
artifact store.

Use these terminal classifications:

| Result | Meaning |
| --- | --- |
| `passed` | Required preflight and case-specific external assertions passed |
| `behavior_mismatch` | A required assertion differs from the frozen oracle/reference |
| `reference_unstable` | Repeated unchanged-reference executions disagree beyond the declared oracle tolerance |
| `blocked` | A declared required environment capability is unavailable before the case starts |
| `harness_error` | Runner, fixture, instrumentation, or journal failed independently of client behavior |
| `case_timeout` | A case deadline expired; include active state and evidence, then classify client-versus-harness cause only when evidence supports it |
| `cleanup_failure` | Process/resource/overlay cleanup could not be proven; quarantine/reset the VM |

Do not convert `blocked`, `case_timeout`, or `cleanup_failure` to success with
skip, retry-until-green, or stale data. A case may be rerun only as a separately
identified diagnostic replay; preserve the first result and its raw evidence.

## Preflight and reproducibility checks

The implementation must prove, inside the dedicated environment:

1. **Network containment:** inspect routes and firewall policy/counters for
   IPv4 and IPv6; prove there is no NAT/default gateway or DNS forwarder; send
   only controlled probes to reserved documentation/test destinations and
   verify they are denied locally before reaching any uplink. Run each service
   fallback test through the intentional local mapping and journal it.
2. **Filesystem/device containment:** use a host sentinel outside the VM and
   prove it is absent/inaccessible in the guest. Prove only the intended
   virtual PCMs are exposed and no physical host audio/GPIO/I2C devices or
   host user directory is visible.
3. **Exclusive resource ownership:** preflight UDP `9991`, fixture ports, PCM
   state, and process scopes; after teardown prove they are released. A
   collision is a harness failure, not a reason to select a different client
   UDP port.
4. **Process-tree cleanup:** use a harmless fixture that creates a child
   process, force teardown, and prove the supervisor removes the complete
   scope. Verify client runs cannot escape into a new session/cgroup unnoticed.
5. **Reset determinism:** run the same synthetic case from a fresh snapshot
   twice; compare environment identity, fixed MAC, peer trace, PCM mapping,
   startup predicates, and case-owned file inventory. This is repeatability
   evidence, not yet proof that every client behavior is stable.
6. **Artifact and journal integrity:** reject wrong artifact hashes and
   incomplete journals; verify raw observation digests and that each terminal
   result has a teardown record or an explicit VM-destruction failure.

Failure of the no-egress or host-resource-isolation checks blocks the entire
suite; do not fall back to running the case directly on the developer/CI host.

## First vertical slice and implementation breakdown

Build the smallest runner slice around one R2/R3-capable case after the
dedicated VM exists: stage the T01 reference artifact, start local fixtures,
run one client in ALSA mode with a marked input signal, observe registration
and a client UDP exchange, capture the returned/output signal and logs, then
teardown and reset. The first implementation milestone may report a blocked
R3 result until T07 proves the virtual PCM configuration; it must not claim a
pass from a null PCM or from process liveness.

| Work item | Proposed bounded deliverable | Acceptance |
| --- | --- | --- |
| R02-1: VM contract | Versioned image/capability manifest and snapshot reset procedure | Image identity, guest kernel/audio/network requirements, users, tools, and no-host-mount policy are explicit |
| R02-2: Isolation preflight | Small preflight command/report for routes, DNS, IPv6 egress, host paths/devices, `9991`, and required PCMs | Deliberate egress and host-resource probes fail closed; missing tier capability reports `blocked` |
| R02-3: Resource allocator | Per-case CWD/config/identity/port/PCM/process-scope leases | Exclusive ownership is checked before launch and audited after teardown; parallel execution remains off by default |
| R02-4: Process supervisor | Direct artifact launch, fixture process ownership, deadlines, TERM/KILL teardown | Captures output/status, kills descendants, reports timeout state, and leaves no process/port/device leak |
| R02-5: Journal/result writer | Append-only events, environment/artifact manifests, raw-blob checksums, terminal classifications | A synthetic run can be replayed and audited without changing raw data; failures are not success-shaped |
| R02-6: Vertical slice | After T04/T06/T07 define peer and PCM contracts, run one local fixture + marked ALSA path + UDP observation using the reference artifact | A fresh-reference replay passes the declared external assertions, or emits a specific `blocked`/failure result with diagnostics |

The integrated plan uses `tools/client-regression/` as the proposed harness
root. Keep VM lifecycle control and guest case execution as small components
rather than introducing a generic distributed test framework. Do not
implement a container runner before A15 decides whether the shipped image must
itself be a regression artifact.

## Related docs

- [Suite architecture](../../testing/client-regression.md): boundary rules and broad topology.
- [Coverage map](../../testing/client-regression-coverage.md): C02 readiness and C15
  environment/oracle-integrity coverage.
- [CLI/config/admin cases](client-config-admin-cases.md): process inputs,
  safe fixture tools, and expected file/exit observations.
- [Cloud/WebSocket cases](client-cloud-websocket-cases.md): local peer
  lifecycle, protocol capture, and scenario-control requirements.
- [Planning tasks](client-regression-planning.md): T02 handoff and T10
  dependencies.
- [Implementation plan](../../testing/client-suite-implementation.md): integrated work
  sequence and C15 acceptance gate.
- [Build baseline](client-build-baseline.md): immutable artifact identity and
  build provenance.
- [Runtime/development](../../../architecture/runtime-and-development.md): current
  CLI, runtime, native dependency, and validation facts.
