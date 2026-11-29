# Client regression suite: detailed planning tasks

## Purpose and handoff

Expand the [architecture](../../testing/client-regression.md) and
[coverage map](../../testing/client-regression-coverage.md) into implementation-ready,
independently executable work items. These tasks produce plans and case
specifications, not test code, environment provisioning, or product refactors.
All T01-T11 planning handoffs are complete. This status means their documents
and routing are integrated; it does not mean the suite described there has
been implemented or executed.

Current code is authoritative. Plan ALSA-only, wholly contained tests with
local peers and simulated Pi dependencies. No external WebSocket repository,
physical hardware, production service, or Internet access is required.

For a handoff, provide the shared rules below, one task card, and the linked
source/spec sections. A lower agent should not read the entire architecture
backlog or discover the repository from scratch.

## Shared output and done criteria

Each independent task created its named sub-doc under this directory. The
handoffs use this pattern:
purpose/scope, external boundary design, source-backed behavior, case/fixture
index, dependencies and required seams, implementation work items, validation,
and unresolved questions. All listed handoff documents now exist. The handoffs
remain owners of their case details; T11 integrates their routing and
implementation order in the
[implementation plan](../../testing/client-suite-implementation.md).

For each proposed case include:

- A stable case ID under its coverage area (`C03-...`, for example), covered
  feature/command, tier, and priority/order of implementation.
- Artifact/environment preconditions, boundary stimuli/fault schedule, readiness
  evidence, observed output, expected behavior, and negative assertions.
- Oracle provenance: source path/symbol, reference capture to acquire, or
  independent fixture/math. Label source-inferred outcomes as not yet executed.
- Comparison rules/units/alignment, relevant timeouts, and why each allowed
  normalization/tolerance cannot hide the regression under test.
- Cleanup/isolation requirements, fixtures, necessary mocks/seams, and
  infrastructure failure versus client mismatch classification.

For each implementation work item include owning test/harness file paths
(proposed paths clearly labeled), prerequisite IDs, bounded deliverable,
objective acceptance criteria, smallest validation command/procedure, and
non-goals. Do not select a whole-subsystem refactor as the first test task.

Common acceptance rules:

1. Every assigned coverage area has concrete planned observations and a case
   index, or an explicit blocked item with missing evidence and next action.
2. No assertions depend on private struct layout/helper call counts except at
   an explicitly declared external dependency seam. Source names are for
   navigation, not assertions that refactoring must preserve those names.
3. Mocks do not replace the logic being protected. Do not generate expected
   packets/status/DSP with the candidate implementation.
4. Identify the smallest feasible seams and preserve production defaults.
   State which tests run an unmodified artifact versus an instrumented
   component. A seam's parity proof is an implementation prerequisite, not
   something already established by a plan.
5. Check local Markdown/source links and named symbols. Compare existing tests
   for reusable helpers and gaps, not as complete feature coverage evidence.
6. Do not run services, install tools, contact the cloud, change product files,
   capture user audio, or modify hardware. Report execution/feasibility checks
   still needed in the dedicated environment.

## Task router and prerequisites

| ID | Planning scope | New output filename | Prerequisites | Plan status |
| --- | --- | --- | --- | --- |
| T01 | Reference artifacts/offline builds | [client-build-baseline.md](client-build-baseline.md) | None | Complete |
| T02 | Isolated supervisor/environment | [client-test-runner.md](client-test-runner.md) | None | Complete |
| T03 | CLI/settings/admin cases | [client-config-admin-cases.md](client-config-admin-cases.md) | None | Complete |
| T04 | Local HTTP/WebSocket peers | [client-cloud-websocket-cases.md](client-cloud-websocket-cases.md) | None | Complete |
| T05 | Command/status inventory | [client-command-status-cases.md](client-command-status-cases.md) | None | Complete |
| T06 | Local UDP/room/client cases | [client-udp-cases.md](client-udp-cases.md) | None | Complete |
| T07 | Virtual ALSA/PCM faults | [client-alsa-cases.md](client-alsa-cases.md) | None | Complete |
| T08 | Signals/mix/pedals/tuners/click | [client-signal-cases.md](client-signal-cases.md) | None | Complete |
| T09 | Pi/OS fake boundaries | [client-pi-os-cases.md](client-pi-os-cases.md) | None | Complete |
| T10 | Cross-boundary failures/time | [client-lifecycle-cases.md](client-lifecycle-cases.md) | T02, T04, T06, T07 | Complete |
| T11 | Integration and implementation plan | [client-suite-implementation.md](../../testing/client-suite-implementation.md) | T01-T10 handoffs | Complete |

T01-T09 were designed independently against the parent boundary contract, with
assumed cross-task interfaces reconciled by T11. T10 consumes the supervisor,
peer, and PCM contracts rather than defining a competing runner. T11 records all
handoffs, including blocked and unverified items. The
[runtime distribution discussion](../../architecture/next-analysis.md#a15-runtime-packaging-and-distribution-direction)
remains open; it does not block the executable-first plan, and no container
delivery choice is implied. External WebSocket reconciliation remains a
deferred TODO, not a prerequisite for the hermetic suite. These are planning
dependencies, not an ordering requirement for every future test.

## T01: Reference artifacts and build reproducibility

- **Scope:** C02 build/identity provenance and reproducibility, not client
  behavior cases. Create `client-build-baseline.md`.
- **Read:** Architecture [parity](../../testing/client-regression.md#parity-and-evidence) and
  [build inputs](../../testing/client-regression.md#required-provisioning-and-build-inputs);
  [runtime spec](../../../architecture/runtime-and-development.md) Build and launch;
  [Cargo.toml](../../../../Cargo.toml), [.gitignore](../../../../.gitignore),
  [toolchain](../../../../rust-toolchain.toml), [build.rs](../../../../build.rs),
  [version utility](../../../../src/utils.rs), [product CLI](../../../../examples/rtjam_sound.rs).
- **Design:** Reference selection with source/worktree provenance, immutable
  baseline binaries, exact dependency/native-library/toolchain snapshots, and
  offline candidate builds. Distinguish the same-dependency refactor matrix
  from intentional dependency/target changes. Specify release versus debug
  checks and limits of ARM64 coverage.
- **Done:** Provide artifact/environment manifest schemas, source/hash/digest
  checks, lock/cache/vendor strategy accounting for ignored `Cargo.lock` and
  Git branch resolution, and proposed exact build commands. A clean image
  recreation/offline-build proof must be an implementation acceptance item.
  Version normalization must verify each build's metadata, not ignore it.
- **Validation:** Match commands/targets to the manifest/example and enumerate
  native prerequisites; label builds unexecuted. Identify whether retaining
  Git metadata is required by the chosen `vergen` build.
- **Non-goals:** Changing manifests/toolchain/lock policy now, fetching
  dependencies, building artifacts on the current machine, or claiming
  universal reproducibility.

## T02: Isolated runner and observation journal

- **Scope:** C02 startup readiness and C15 isolation/lifecycle infrastructure.
  Create `client-test-runner.md`.
- **Read:** Architecture [environment](../../testing/client-regression.md#recommended-dedicated-environment)
  and [harness gates](../../testing/client-regression.md#harness-gates-and-completion);
  [client.rs](../../../../src/sound/client.rs) `run`, `run_main_loop`;
  [engine constructor](../../../../src/sound/jam_engine.rs) `new`;
  [socket construction](../../../../src/common/sock_with_tos.rs);
  [existing test constraints](../../../architecture/runtime-and-development.md#validation-surfaces).
- **Design:** VM image and per-case filesystem/network/process/device ownership;
  local DNS fallback containment, fixed UDP `9991`, sequential reference/
  candidate runs, optional namespace/PCM parallelism, child supervision,
  observation-driven readiness, deadlines, and cleanup.
- **Done:** Provide environment topology/resource allocation and runner states
  (preflight, launch, ready, stimulate, capture, compare, teardown). Specify
  journal fields, result categories, capability reporting, watchdog/process
  cleanup, and a vertical-slice runner work breakdown. Fail required tiers
  explicitly when isolation/PCM capability is unavailable.
- **Validation:** Design preflight checks proving no outside route or shared
  device/user-file access, no leaked PIDs/ports, and reproducible resets.
  Separate intentional default-host interception from accidental network
  escape; do not call container network isolation sufficient for PCM isolation.
- **Non-goals:** Installing/provisioning now, a general orchestration framework,
  privileged containers on shared hosts, or another protocol/audio implementation.

## T03: CLI, configuration, and administrative effects

- **Scope:** C01, C12, and configuration-driven C02. Create
  `client-config-admin-cases.md`.
- **Read:** [coverage sections](../../testing/client-regression-coverage.md#c01-cli-configuration-and-defaults),
  [runtime config/launch](../../../architecture/runtime-and-development.md);
  [CLI](../../../../examples/rtjam_sound.rs), [Config](../../../../src/common/config.rs),
  [client.rs](../../../../src/sound/client.rs) `init_config`,
  `handle_websocket_messages`, `write_string_to_file`, `make_audio_config`,
  `run_a_command`; [engine stop](../../../../src/sound/jam_engine.rs).
- **Design:** File/argument matrices, actual default and override behavior,
  device-file changes, harmless command execution, stdout/error/exit outcomes,
  and readiness observations that distinguish worker stop from process exit.
  Missing/invalid settings must remain isolated even when production URLs win.
- **Done:** Plan present/missing/malformed/unreadable/partial/wrong-type settings,
  CLI metadata/invalid arguments, device-file create/truncate/failure, and every
  administrative command. Use fixture programs with observable invocation
  counts; record current behavior even when a command executes more than once.
  Define safe subprocess/PATH/filesystem controls without running host actions.
- **Validation:** Trace each case through argument/settings consumption and
  its external request/audio/file/exit effect. Identify parser/library-only
  cases that supplement but cannot replace product-process coverage.
- **Non-goals:** Live updating/shutdown, Pi installation scripts, generic
  configuration API coverage unrelated to client behavior, or changing
  failure semantics.

## T04: Local cloud and WebSocket peers

- **Scope:** C03/C04 local peer protocol/fault cases. Create
  `client-cloud-websocket-cases.md`.
- **Read:** Architecture [local peers](../../testing/client-regression.md#local-cloud-and-websocket-peers);
  [control spec](../../../architecture/control-plane.md) Registration and chat;
  [JamNationApi](../../../../src/common/jam_nation_api.rs),
  [Room](../../../../src/common/room.rs),
  [WebSocket worker](../../../../src/common/websocket.rs),
  [internal message type](../../../../src/common/websock_message.rs),
  [client registration/ping](../../../../src/sound/client.rs).
- **Design:** Minimal independent fake service with strict method/path/body
  matching, scripted responses, raw-message capture, local room/chat envelopes,
  Primus housekeeping, retry/read/write/delay/disconnect controls, and stable
  event anchors for scenarios. Do not depend on the real service's implementation.
- **Done:** Specify endpoint/message fixtures, peer-control interface,
  registration/keepalive/token-loss sequences, nested JSON/filtering/error
  cases, room join/reconnect observations, and delayed/never-responding behavior.
  Distinguish tokens copied at startup from service-refresh state. Include
  tests proving unexpected requests are reported, not auto-accepted.
- **Deferred TODO:** When the other WebSocket codebase becomes available,
  inventory its envelope/ACK/filter/room/token behavior against frozen local
  fixtures. Record differences and provenance without replacing the current
  client-authoritative baseline or introducing external runtime dependencies.
  Also capture missing external schema evidence now as explicit TODOs.
- **Validation:** Independently reconstruct fixtures from construction/parsing
  sites. Define a peer self-test and raw production-envelope assertions, not
  mock enum Serde round-trips. Any TLS/secure-URL scenario characterizes actual
  adapter support/failure rather than assuming support.
- **Non-goals:** External service/website implementation, production contact,
  command-by-command DSP assertions, or desired reconnect guarantees.

## T05: Command and status characterization

- **Scope:** C05 and C10 schemas/state expectations. Create
  `client-command-status-cases.md`. Signal verification belongs to T08.
- **Read:** [command coverage](../../testing/client-regression-coverage.md#c05-commands-and-routing)
  and [status coverage](../../testing/client-regression-coverage.md#c10-status-and-observable-state);
  [ParamMessage/JamParam](../../../../src/sound/param_message.rs),
  [client dispatch/status](../../../../src/sound/client.rs),
  [engine dispatch/status](../../../../src/sound/jam_engine.rs).
- **Design:** Frozen external command catalogue and status schema with case IDs,
  source-backed numeric ordering, coercions/defaults, routing destination,
  unsupported/no-op behavior, emitted fields/units, and ordered command sequences.
- **Done:** Account for every `JamParam` member exactly once and every emitted
  unit status family. Plan valid/invalid/missing/wrong-type/boundary variants,
  metadata/field-presence and unit checks, update interval/clamp/fallback
  observations, and audio-versus-status correlation hooks. Numeric fixtures
  must not derive from the candidate enum at runtime.
- **Validation:** Trace incoming wire message -> parse -> route -> external
  effect/status. Record constants/stubs separately and delegate signal-specific
  tolerance/state details to T08. Link admin effects to T03 and Pi effects to T09.
- **Non-goals:** Room-command catalogue, adding commands, renumbering,
  broad implementation-coupled mock expectations, or treating telemetry alone
  as proof of an audio change.

## T06: UDP peer and client room behavior

- **Scope:** C06 packet/network/client-slot observations. Create `client-udp-cases.md`.
- **Read:** [transport spec](../../../architecture/audio-transport.md),
  [coverage](../../testing/client-regression-coverage.md#c06-udp-room-behavior-and-remote-players);
  [JamMessage](../../../../src/common/jam_packet.rs),
  [JamSocket](../../../../src/sound/jam_socket.rs),
  [engine network path](../../../../src/sound/jam_engine.rs),
  [ChannelMap](../../../../src/sound/channel_map.rs), [Player](../../../../src/common/player.rs).
- **Design:** Independent byte encoder/decoder fixtures, packet journal and
  synthetic remote musicians, input schedules, header-only replies, and
  deterministic local network error/loss/burst controls.
- **Done:** Specify wire-byte and payload assertions, connected/disconnected/
  switch/reset observations, sequence/server-time/beat rules, source-address
  behavior, paired slots/capacity/expiry/reuse, and malformed packet cases.
  Use externally injected IDs/sequences and observed outputs; do not assert
  private map vectors or import the candidate codec into the oracle.
- **Validation:** Independently calculate known header/payload examples and
  define peer-fixture self-tests. Identify debug/release edge differences and
  timeout/crash characterization without changing the expected behavior.
- **Non-goals:** Broadcast server regression, retransmission/reordering design,
  packet-format fixes, external network traffic, or duplicating T08 signal math.

## T07: ALSA devices, conversion, and fault injection

- **Scope:** C07 virtual PCM/adapter cases. Create `client-alsa-cases.md`.
- **Read:** Architecture [ALSA feasibility](../../testing/client-regression.md#alsa-feasibility-and-fault-injection),
  [sound callbacks](../../../architecture/sound-client.md#startup-and-callbacks);
  [alsa_thread.rs](../../../../src/sound/alsa_thread.rs) all active PCM operations,
  [SoundCallback](../../../../src/sound.rs), [client backend launch](../../../../src/sound/client.rs),
  and [ALSA diagnostic](../../../../examples/alsa_io.rs) for prior art only.
- **Design:** Two-cable feeder/client/recorder mapping using `snd-aloop`,
  start ordering, exact PCM negotiation preflight, independent signal generation/
  capture, and an injection approach for errors loopback cannot reproduce.
- **Done:** Provide concrete device/config/format/rate/buffer/period mapping
  proposals and a dedicated-VM feasibility experiment. Specify adapter
  conversion/interleaving, partial input/output, mmap/availability, prepared/
  running/XRUN/suspend, failure/recovery, busy/rejected device, and blocked-stop
  cases. State which use real PCMs, an ALSA plugin, or a proposed seam.
- **Validation:** Design checks proving each cable supports the actual access
  mode/settings, observed rate versus requested rate, no feedback/bypass,
  exact channel marker capture, and reset/teardown. Account for required
  kernel privileges only within VM provisioning.
- **Non-goals:** Assuming null PCM verifies output, mocking away ALSA in all
  tests, loading host modules, physical Pi hotplug, JACK tests, or implementing
  a replacement ALSA engine.

## T08: Signal, mixing, effects, and audio oracles

- **Scope:** C08/C09 plus signal-correlated C10. Create `client-signal-cases.md`.
- **Read:** [mixing spec](../../../architecture/mixing-and-buffering.md),
  [engine flow](../../../architecture/sound-client.md#engine-frame-path);
  [JamEngine](../../../../src/sound/jam_engine.rs), [Mixer](../../../../src/sound/mixer.rs),
  [ChannelStrip](../../../../src/sound/channel_strip.rs), [Fader](../../../../src/sound/fader.rs),
  [JitterBuffer](../../../../src/sound/jitter_buffer.rs),
  [ClickTrack](../../../../src/sound/click_track.rs),
  [pedal dependency](../../../../Cargo.toml), [pedal samples](../../../pedals.md).
- **Design:** Reusable signal fixture/oracle catalogue: silence, marked
  asymmetric channels, impulses, tones, steps, bounded amplitudes, and
  reproducible jitter/gap sequences. Mix references and real pinned DSP;
  compare output at UDP/PCM boundaries and correlate telemetry.
- **Done:** Plan monitoring/room mute/gain/master/pan, remote mixes, buffer
  transitions and stale samples, both boards and ordered edits, all supported
  pedal types via the reference catalogue, tuners, and click gain/mute/beat.
  Provide alignment/error metrics, per-case tolerance derivation and required
  repeated-reference calibration. Frozen outputs must include dependency/seed/
  input provenance and not be regenerated by the candidate.
- **Validation:** Define minimum captures at both PCM and UDP boundaries and
  independent basic-signal math; distinguish codec/PCM quantization from effect
  math. List any dependency-source/catalogue access still needed from the
  offline build snapshot. Unknown DSP behavior becomes a capture task, not a guess.
- **Non-goals:** DSP redesign, choosing ideal audio behavior over current
  outputs, mocked-pedal parity claims, exhaustive parameter Cartesian products,
  or an absolute latency SLA.

## T09: Pi and OS dependency boundaries

- **Scope:** C11 and required OS controls for C12. Create `client-pi-os-cases.md`.
- **Read:** Architecture [mock boundaries](../../testing/client-regression.md#pi-and-other-mock-boundaries),
  [hardware spec](../../../architecture/hardware-control.md);
  [client hardware/admin seams](../../../../src/sound/client.rs),
  [HardwareMessage/StatusLight](../../../../src/hw_control/status_light.rs),
  [hardware worker](../../../../src/hw_control/hw_control_thread.rs),
  [CodecControl/ScanMode](../../../../src/hw_control/codec_control.rs),
  [AdcValue](../../../../src/hw_control/adc_value.rs), [PotValue](../../../../src/hw_control/pot_value.rs),
  [MAC utility](../../../../src/utils.rs).
- **Design:** No-hardware product path plus fake hardware-present component
  path, selecting the lowest practical GPIO/I2C boundary. Identify existing
  seams and the minimum missing ones. Separate raw I/O simulation from
  application gain/message/pin/register decision logic.
- **Done:** Specify fake availability, initial/reset delays/failures, ADC/knob
  values, normalized gain and lights, scan-mode names, remote/physical update
  interaction, and filesystem/tool/identity controls. Include a seam proposal
  with production-default behavior unchanged and an acceptance plan comparing
  unchanged artifacts before/after any test-enabling extraction.
- **Validation:** List externally visible or simulated-I/O observations per
  case. No-hardware runs cannot count as hardware-present parity. Explain why
  ALSA loopback does not exercise direct `rppal` calls.
- **Non-goals:** Implementing seams now, mocking the entire hardware algorithm,
  real board/register writes, electrical/filter validation, or extending
  supported hardware.

## T10: Lifecycle, faults, and long-duration cases

- **Prerequisites:** T02, T04, T06, T07 peer/runner/PCM designs.
- **Scope:** C13/C14. Create `client-lifecycle-cases.md`.
- **Read:** Architecture [tiers](../../testing/client-regression.md#execution-tiers-and-rollout);
  [client loops](../../../../src/sound/client.rs), [engine timers](../../../../src/sound/jam_engine.rs),
  [clock](../../../../src/common.rs), [MicroTimer](../../../../src/common/stream_time_stat.rs),
  [Player](../../../../src/common/player.rs), plus prerequisite fault interfaces.
- **Design:** A small risk-based cross-boundary campaign, not a Cartesian
  combination of every failure. Cloud/chat outage during audio, PCM failure
  during commands/ping, UDP disappearance, queue pressure, repeated room/board
  transitions, and observed stop versus process exit.
- **Done:** Specify event-anchored schedules, output/state continuity assertions,
  independent watchdogs, teardown, fault precedence, and reference outcomes
  to capture. Include the 90-minute idle/keepalive timer, update fallback,
  clock/counter edges, a short deterministic tier, and longer confirmation
  runs with explicit planned duration/budgets.
- **Validation:** Explain which cases require a clock/counter seam, a fault
  peer, or real elapsed VM time. Accelerated clocks must preserve unrelated
  ALSA/network pacing; identify uncovered real-time effects. Define baseline
  repeatability gates, no retry-until-pass, and hangs versus harness failures.
- **Non-goals:** Proving desired recovery not implemented, a performance
  optimization project, universal fault testing, or widening tolerances to
  conceal flakiness.

## T11: Integrating the implementation-ready plan

- **Status:** Complete. The integrated output is
  [client-suite-implementation.md](../../testing/client-suite-implementation.md); task
  routing and coverage links are updated.
- **Prerequisites:** T01-T10 handoffs. A15's owner decision remains open and is
  recorded as a release-artifact decision; no package format is assumed.
- **Scope:** Reconcile the shared test contracts; publish the implementation
  sequence; update the parent index, coverage-to-case/task links, and task
  status. No test implementation.
- **Read:** Parent architecture/coverage and task outputs. Use focused source
  reads only to resolve conflicting claims, not another whole-repository audit.
- **Design:** Reconcile runner/peer/signal/mock interfaces and shared case IDs,
  baseline provenance, required versus supplemental tiers, and a dependency DAG
  of small implementation tasks suitable for lower agents.
- **Done:** Map all C01-C15 areas and every client command/status family to
  planned case IDs. Sequence environment/oracle preflight, one unchanged
  reference vertical slice, candidate comparison, and broader feature/fault
  tiers. Include exact proposed test/fixture/harness paths, work-item acceptance
  checks, missing-seam approvals, fixture update rules, and release-gate report
  shape. Required blocked areas must remain visible.
- **Oracle checks:** Plan at least five fresh reference self-replays for initial
  stability calibration and deliberate observation corruption for command-ID,
  channel swap, mute leak, missing status field, file-effect, and retry errors.
  Set numeric tolerances before candidate comparison and retain raw failures.
  These are planned validations, not results already obtained.
- **Validation:** Links, coverage routes, command inventory, real-versus-mocked
  labels, prerequisite ordering, and the untouched-reference exit gate are
  documented in the integrated plan. Repository link/status validation is
  performed for this integration; no build, test, or reference run is claimed.
- **Non-goals:** Declaring the suite complete based on plans, implementing
  proposed product changes, silently accepting gaps, or requiring the other
  WebSocket codebase for local execution.

## Current evidence and deferred work

The environment, tiers, coverage boundaries, and task/source navigation are
source-informed design proposals. No test VM, mock service, virtual PCM
preflight, baseline build, capture, numeric calibration, or candidate comparison
has been executed by this planning pass.

The unavailable WebSocket codebase is a deferred evidence TODO owned by T04.
Any environment/mock seam requiring product changes is a proposed implementation
prerequisite owned by the relevant task, not an authorized change in this pass.

### TODO: Pi end-to-end performance benchmark harness

Build a separate hardware performance harness for comparing client builds on a
dedicated networked Raspberry Pi. This supplements the functional regression
suite; virtual PCM results do not establish physical-device latency or replace
the suite's parity gates.

- **Deployment and isolation:** Select a specific Pi and build artifact; verify
  architecture, artifact digest, and target identity. Stage and run the build in
  an isolated test location with a bounded supervisor, readiness checks,
  timeouts, log collection, and cleanup. Do not overwrite an installed binary,
  modify a service, or affect production devices without explicit approval.
- **Local peers:** Provide a controlled broadcast server and the minimum local
  HTTP/WebSocket services needed for registration, room joining, and operation.
  Reuse the designs from [T04](client-cloud-websocket-cases.md) and
  [T06](client-udp-cases.md) where applicable. Record peer versions, placement,
  network topology, and readiness; prevent accidental production connections.
- **Audio stimulus and observation:** Generate reproducible, identifiable
  signals on both input channels and capture corresponding output. Support a
  physical-path tier with an external audio generator/capture or loopback
  fixture connected to the Pi's actual audio interface, including channel and
  fixture calibration. A virtual ALSA tier may aid automation but must be
  labeled separately because it bypasses the interface, converters, and
  physical audio path. Validate stimulus and capture independently.
- **Measurements:** Record distributions and worst cases for measured
  round-trip audio latency, jitter, xruns/dropouts, and CPU/memory usage, along
  with sample rate, period/buffer settings, run duration, warmup, sample count,
  and relevant errors. Define the measurement endpoints and clock strategy:
  use a common clock or calibrated synchronization for cross-device timings;
  otherwise report only valid round-trip measurements. Record raw observations
  and machine-readable summaries, not just averages or pass/fail.
- **Comparison and provenance:** Capture build commit and dirty state, binary
  and dependency-lock digests, toolchain, Pi model/image/kernel, interface and
  driver, ALSA configuration, scheduling privileges, peers, network, workload,
  and fixture details. Repeated baseline and candidate runs must use equivalent
  setups, preserve all results, and show variability; do not invent performance
  thresholds or discard failed runs. Identify incompatible configurations
  instead of treating them as directly comparable. Reuse the provenance model
  in [T01](client-build-baseline.md).
- **Acceptance:** On an explicitly designated test Pi, demonstrate repeatable
  deployment and teardown, local-peer operation, validated stereo stimulus and
  capture, and a saved report comparing two identified builds. Demonstrate
  the physical-path tier before making hardware-latency claims; report
  unavailable hardware, calibration, or measurement capability as blocked.
  Define numeric gates only after measuring baseline variability and agreeing
  on product requirements.

This is pending work, not a claim that hardware, peers, or measurements exist.
