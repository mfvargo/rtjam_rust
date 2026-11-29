# Client regression suite: implementation plan

## Purpose and status

This is the integrated source of truth for implementing the planned
[client regression suite](client-regression.md). T11 planning integration is
complete: T01-T10 handoffs are reconciled below, and the task and coverage
indexes route to this plan. The
[current runner](../../architecture/client-regression-runner.md) has a narrow
HTTP fixture self-test, and a reference client artifact has been captured;
the complete supervisor, WebSocket fixture, product cases, numeric
tolerances, and parity runs remain unimplemented.

The current Rust client is authoritative for parity. Start with Linux/ALSA,
local service and network peers, and simulated Pi boundaries. Keep the
unmodified reference executable as the comparison oracle; do not infer
successful behavior from a plan, helper-level mock, process liveness, or
instrumented-only test.

## Integrated ownership and interface contract

The detailed handoffs own their case expectations and boundary-specific
fixtures. This plan owns implementation order and cross-task routing; it does
not replace their exact case tables.

| Concern | Shared owner and contract | Consumers |
| --- | --- | --- |
| Artifact identity | T01 freezes source/worktree provenance, build profile/target, exact Rust/native inputs, dependency graph including `pedal-board`, binary digest, and `VERGEN_GIT_SHA`. Each run references an immutable artifact manifest. | T02, T03-T10, candidate comparison |
| Isolation and observations | T02 is the only owner of VM snapshots, no-egress proof, resource leases, process-tree supervision, deadlines, teardown, append-only event journal, raw-blob digests, and terminal result categories. Never create peer-specific competing journals or runners. | All process/peer/audio cases |
| HTTP/WebSocket | T04's local scripted peers observe real client requests and frames, accept literal incoming command messages, and fail closed on unexpected traffic. T02 owns peer lifecycle/control and event envelope; T04 owns wire fixtures. | T03, T05, T09, T10 |
| UDP | T06 owns independently encoded packet fixtures and raw datagram observations. Reserve client port `9991` inside an exclusive isolated namespace; do not import candidate codec logic into the peer/oracle. | T08, T10 |
| ALSA | T07 owns guest-only virtual PCM feasibility, paired capture/playback cable, feeder/recorder, negotiated settings, adapter tests, and reproducible PCM fault decision. Full-client tests use explicit device names and the unmodified artifact. | T03, T06, T08-T10 |
| Commands/status | T05 owns literal `JamParam` IDs/payloads, route inventory, and emitted status schema. Run commands over T04's real client transport; route observable effects to their T03/T06/T07/T08/T09 owners. | T03-T10 |
| Signal oracle | T08 owns deterministic signal fixtures, independent comparisons, reference captures, calibration, and tolerances. No candidate parser, codec, mixer, DSP, serializer, or helper generates expected output. | T06, T07, T10 |
| Pi/OS boundaries | T09 keeps current behavior real and fakes only raw GPIO/I2C or safe process/file dependencies. Any product seam requires a written approval and production-default parity proof before use. | T03, T05, T10 |
| Cross-boundary schedule | T10 consumes the T02 journal and T04/T06/T07 fixture interfaces; T05/T08 provide telemetry/signal oracles. It owns event-anchored faults, timer/profile cases, soak, and long-duration budgets. | Release-gate report |

Use one versioned case descriptor format, one event vocabulary and monotonic
sequence, one environment/artifact manifest per run, and one result taxonomy
from T02. Case-specific raw evidence stays separate and immutable; normalized
views point to reviewed oracle and normalization IDs. A required unavailable
capability is `blocked`, not skipped or passed. Client mismatch, unstable
reference, infrastructure error, timeout, and cleanup failure remain distinct.

## Coverage routing and case identity

The [coverage map](client-regression-coverage.md) is authoritative for area
ownership. Exact stimuli and assertions remain in each linked handoff. These
routes are planned coverage, not executed results.

| Coverage | Planned case IDs / evidence route | Primary handoff |
| --- | --- | --- |
| C01 CLI/configuration | `C01-CLI-01..04`, `C01-CFG-01..08` | [T03](../archive/testing/client-config-admin-cases.md) |
| C02 startup/identity/build | T01 artifact-manifest/build checks; `C01-CLI-02`, `C03-REG-01`, `C10-LEVEL-01`; T02 readiness and journal events. There is intentionally no separate `C02-*` case namespace. | [T01](../archive/testing/client-build-baseline.md), [T02](../archive/testing/client-test-runner.md), T03/T04/T05 |
| C03 cloud registration/ping | `C03-REG-01..07`, `C03-PING-01..02`, `C03-URL-01` | [T04](../archive/testing/client-cloud-websocket-cases.md) |
| C04 WebSocket transport | `C04-ROOM-01`, `C04-TX-01..02`, `C04-RX-01..04`, `C04-PRIMUS-01`, `C04-RECON-01`, `C04-FILTER-01` | [T04](../archive/testing/client-cloud-websocket-cases.md) |
| C05 command vocabulary/routing | `C05-PARSE-01..03`, `C05-ROUTE-01..02`, `C05-INDEX-01`, `C05-SEQ-01..04` | [T05](../archive/testing/client-command-status-cases.md) |
| C06 UDP/room/remote players | `C06-PEER-01`, `C06-TX-01..02`, `C06-REPLY-01..02`, `C06-ROOM-01..03`, `C06-RX-01..04`, `C06-SEQ-01`, `C06-RX-FAULT-01..02`, `C06-NET-FAULT-01`, `C06-CODEC-EDGE-01` | [T06](../archive/testing/client-udp-cases.md) |
| C07 ALSA/PCM | `C07-ENV-01`, `C07-CABLE-01`, `C07-PARAM-01`, `C07-CAPTURE-01`, `C07-PLAYBACK-01`, `C07-PUMP-01`, `C07-SMOKE-01`, `C07-PARTIAL-01`, `C07-RECOVER-01`, `C07-AVAIL-01`, `C07-MMAP-01`, `C07-STATE-01`, `C07-START-01`, `C07-STOP-01`, `C07-PRIORITY-01`, `C07-REPEAT-01` | [T07](../archive/testing/client-alsa-cases.md) |
| C08 monitoring/mix/buffering | `C08-SIGNAL-BASE-01`, `C08-MONITOR-01`, `C08-ROOM-MUTE-01`, `C08-CHANNEL-GAIN-01`, `C08-MASTER-01`, `C08-PAN-01`, `C08-MUTE-QUEUE-01`, `C08-REMOTE-MIX-01`, `C08-BUFFER-FILL-01`, `C08-BUFFER-UNDER-01`, `C08-BUFFER-OVER-01`, `C08-BUFFER-JITTER-01`, `C08-STALE-01` | [T08](../archive/testing/client-signal-cases.md) |
| C09 pedals/tuner/click | `C09-BOARD-BASE-01`, `C09-BOARD-CATALOG-01`, `C09-PEDAL-TYPE-01`, `C09-BOARD-EDIT-01`, `C09-PEDAL-INVALID-01`, `C09-TUNER-01`, `C09-CLICK-01` | [T08](../archive/testing/client-signal-cases.md) |
| C10 telemetry | `C10-LEVEL-*`, `C10-PEDAL-*`, `C10-ADMIN-01`, `C10-PING-01`, `C10-INTERVAL-*`, `C10-STUB-01`, `C10-SIGNAL-STATUS-01` | [T05](../archive/testing/client-command-status-cases.md), T03/T08 |
| C11 simulated Pi/OS | `C11-*`; identity and safe OS route cases `C12-IDENTITY-01`, `C12-OS-SAFE-01` | [T09](../archive/testing/client-pi-os-cases.md), T03 |
| C12 administrative effects | `C12-FILE-*`, `C12-ADMIN-*`; shared safe-OS cases under C11 | [T03](../archive/testing/client-config-admin-cases.md), T09 |
| C13 cross-boundary failure/recovery | `C13-CONTROL-01`, `C13-API-01`, `C13-PCM-01`, `C13-UDP-01`, `C13-REST-BLOCK-01`, `C13-QUEUE-01`, `C13-TRANSITION-01`, `C13-STOP-01` | [T10](../archive/testing/client-lifecycle-cases.md) |
| C14 time/continuity/long runs | `C14-TIMER-UNIT-01`, `C14-UPDATE-01`, `C14-KEEPALIVE-UNIT-01`, `C14-IDLE-REAL-01`, optional `C14-KEEPALIVE-REAL-01`, `C14-WALL-CLOCK-01`, `C14-COUNTER-01`, `C14-SOAK-01` | [T10](../archive/testing/client-lifecycle-cases.md) |
| C15 environment/oracle integrity | T02 containment, reset, journal, fixture and teardown self-tests; T08 corruption checks; T11 acceptance gate below. | [T02](../archive/testing/client-test-runner.md), [T08](../archive/testing/client-signal-cases.md), this plan |

### Command and status family routing

`C05-ROUTE-01` delivers every current `JamParam` inventory row once with a
literal payload. The [T05 inventory](../archive/testing/client-command-status-cases.md#exhaustive-jamparam-inventory)
is the authority for numeric IDs and per-command route. The more specific
case routes below add external behavior oracles; they do not remove commands
from the exhaustive route case.

| Command/status family | Additional planned case IDs |
| --- | --- |
| Legacy `ChanGain1..14`, `MasterVol`, `ChannelGain`, `ChannelMute`, `SetFader`, `MuteToRoom`, mix and monitor controls | `C05-INDEX-01`, `C05-SEQ-02`, `C08-MASTER-01`, `C08-PAN-01`, `C08-ROOM-MUTE-01`, `C08-REMOTE-MIX-01`, `C10-SIGNAL-STATUS-01` |
| Default/unhandled IDs, including `InputMonitor`, `Room0..2`, reverb/HPF placeholders, `MetronomeVolume`, `SetBufferSize`, `Count`, and `RebootDevice` | `C05-ROUTE-02`; safe OS characterization `C12-ADMIN-05` |
| `RoomChange`, `Disconnect`, `ConnectionKeepAlive` | `C05-SEQ-04`, `C06-ROOM-*`, `C14-KEEPALIVE-UNIT-01`, `C14-IDLE-REAL-01`, optional `C14-KEEPALIVE-REAL-01` |
| Pedal board/config commands and `GetPedalTypes` | `C05-SEQ-03`, `C09-BOARD-*`, `C09-PEDAL-TYPE-01`, `C10-PEDAL-01..02` |
| `TuneChannel` | `C05-INDEX-01`, `C09-TUNER-01`, `C10-LEVEL-03` |
| Metronome gain/mute and click rendering | `C05-ROUTE-01`, T08 click cases, `C10-LEVEL-01` |
| `InputGain`, `HeadphoneGain` | `C11-GAIN-CMD-01`; no-hardware process branch plus simulated-hardware effect |
| `SetAudioInput`, `SetAudioOutput`, `ListAudioConfig`, `RandomCommand`, `CheckForUpdate`, `ShutdownDevice`, `StopAudio` | `C12-FILE-*`, `C12-ADMIN-*`, `C10-ADMIN-01`; ALSA stop evidence additionally `C07-STOP-01` |
| `GetConfigJson`, `pedalInfo`, `pedalTypes` | `C10-PEDAL-01..02`, with DSP/audio behavior in `C09-*` |
| `SetUpdateInterval`, `websockPing`, `levelEvent`, player status | `C10-INTERVAL-*`, `C10-PING-01`, `C10-LEVEL-*`, `C10-SIGNAL-STATUS-01`, T10 `C14-UPDATE-01` |

Command IDs 1000-1004, 1005-1006, 9998-10000 and every enum member remain
included in T05's full inventory and `C05-ROUTE-01`; use T03/T06/T07/T08/T09
for their domain-specific external effects. Do not treat status output as
proof of audio behavior.

## Implementation sequence

The stages below are ordered by prerequisites and risk. Independent R1 fixture
work may proceed in parallel once its inputs are pinned; process cases require
proven isolation. Some audio spike tooling now exists at the proposed path;
the complete runner and client suite remain unimplemented.

The standalone [VM/ALSA feasibility spike](vm-alsa-feasibility-spike.md)
combines the stage 1 containment preflight and stage 3 two-cable proof. It can
proceed without waiting for the peer implementation, but it does not replace
the complete runner or client regression slice. The owner selected shared-host
Docker for the spike; VM-specific assumptions in the historical T02/T07
handoffs and stages below need an explicit container/host redesign before
their isolation gates can pass.

The [Rust environment controller plan](rust-environment-controller.md)
defines that redesign, the ALSA probe port, case-driven scheduling, and the
runner/peer ownership boundaries. It is an implementation plan, not evidence
that these stages have passed.

| Stage | Work items and proposed paths | Prerequisites / exit criteria |
| --- | --- | --- |
| 0. Freeze reference | T01 artifact manifests, lock/source bundle, native image and offline build procedure; proposed `tools/client-regression/build/`. | Pin source/worktree, toolchain, native libraries and `pedal-board`; build and identify immutable release reference; verify embedded hash, architecture and digest. Stop if exact dependencies or offline build cannot be reproduced. |
| 1. Prove runner isolation | T02 R02-1..R02-5: VM contract, isolation preflight, resource allocator, supervisor, journal/result writer under `tools/client-regression/runner/`. | Fail closed on egress/host-device probes; prove reset, unique leases, full process-tree teardown, raw evidence integrity and all result categories. No client pass is valid before this gate. |
| 2. Establish independent peers | T04 HTTP/WS peer and scenario controller at `tools/client-regression/peers/rtjam_peer/`; T06 UDP peer/journal at `tools/client-regression/peers/udp/`. | Use local-only addresses; enforce literal scripted replies/incoming frames; record raw requests/frames/datagrams; unexpected traffic fails. Peer and packet self-tests must detect deliberate malformed/endian/offset corruption. |
| 3. Prove virtual audio | T07 guest probe and paired cable at `tools/client-regression/alsa/probe/` and `tools/client-regression/alsa/fixtures/`; adapter cases at `tools/client-regression/cases/alsa_adapter/`. | Prove two independent cables and negotiated PCM parameters in the dedicated VM; capture/recorder readiness and teardown. For unsupported PCM fault modes, document the exact gap and request approval before a product seam. |
| 4. Freeze command/status/config oracles | T03 config/admin cases; T05 literal command catalogue, route and status schemas at paths from their handoffs. | Run actual CLI/config/WS command paths against T01 in T02. Every `JamParam` has a literal ID, route classification and owning external oracle. Safe admin commands use fixture-only PATH/files and no host operations. |
| 5. Prove simulated OS boundaries | T09 no-hardware executable cases and raw GPIO/I2C simulation at `tools/client-regression/pi_os/`. | Emulator feasibility is demonstrated in guest or recorded blocked. Keep policy/routing real; fake only raw I/O. Any product seam needs explicit approval and production-default parity evidence. |
| 6. Calibrate signal oracles | T08 fixtures/oracles at `tools/client-regression/signals/` and `tools/client-regression/oracles/`; execute R1 signal checks before full process cases. | Pin external DSP source; independently test channel, marker, gain/pan, mute, gap/drop/duplication, pedal, tuner and click oracles. Acquire repeated reference captures and document numeric units, variation and tolerances before any candidate comparison. |
| 7. Run first reference slice | T02 R02-6; coordinate T01/T04/T06/T07/T08. | On an unchanged artifact: local registration and WS room, literal room command, marked two-channel ALSA input, independent UDP observation, remote audio playback, a real mute/gain signal change, status capture, and complete teardown. Pass only with measured required predicates; otherwise report precise `blocked` or failure. |
| 8. Expand feature and fault coverage | Implement T03-T09 cases in priority order, then T10 short event-anchored fault cases and timer unit cases. Use `tools/client-regression/cases/{cloud_ws,commands,status,udp,signals,pi_os,lifecycle}/` as proposed roots. | Preserve task-owned IDs/oracles and shared T02 journal. Require a clean reference run first; isolate one primary injected fault per scenario. Unsupported capabilities remain explicit blocked items. |
| 9. Establish release gate | T08 repeatability/calibration, T10 soak and real-time checks, C15 deliberate comparator/journal corruption. | At least five fresh unchanged-reference self-replays for each release-gate candidate case; prove corruption detection for command ID, channel swap, mute leak, missing status field, wrong file effect, and missing retry. Retain all raw failures. Only then run candidate-vs-reference comparisons. |

T02's R02-6 first vertical slice cannot pass until T04/T06/T07 define and
prove their interfaces. The short deterministic campaign budget and long-run
budgets remain those in [T10](../archive/testing/client-lifecycle-cases.md): approximately
12 minutes for the short campaign, 15-minute soak with 20-minute budget,
95-minute real idle-disconnect confirmation, and optional 185-minute real
keepalive-reset confirmation. Do not accelerate process-wide wall time or
real-time ALSA/network pacing.

### Shared implementation work-item requirements

Each lower-level implementation issue/task must name its case IDs and exact
proposed files; list actual prerequisite IDs; state whether it runs an
unmodified artifact or instrumented component; specify the independent oracle,
raw evidence, result categories, cleanup, and a bounded validation command.
Keep acceptance measurable. Do not let an integration wrapper silently skip a
blocked test or convert setup failure to success. Preserve source-inferred
expectations separately from captured reference facts.

### T02 and T04: reusable chat interoperability support

**Status:** Planned; these extend existing owners, not a second runner. The
fixture-only HTTP self-test is not a WebSocket test or a product execution.
Nation2's
[W03](https://github.com/mfvargo/nation2/blob/v2/docs/work-items/architecture/runtime-follow-ups.md#w03-exercising-browser-to-device-chat-interoperability)
owns cross-repository interoperability cases and their results; T02/T04
provide the reusable lifecycle and peer capabilities. Rust-only parity
remains independently runnable without the Nation2 repository.

| Work | Prerequisites | Acceptance |
| --- | --- | --- |
| T02 case and actor contract | E01/E03 in the [controller plan](rust-environment-controller.md#implementation-handoffs) | Extend the existing descriptor, supervisor, scheduler, and single journal to supervise named local server and peer processes. Specify artifact/revision identity, actor roles, isolated endpoints, readiness predicates, finite startup/scenario/teardown deadlines, evidence and cleanup. Unsupported capabilities or missing prerequisites are `blocked`; malformed cases fail before starting actors. |
| T02 isolated service lifecycle | T02 case and actor contract; W03's approved W01 environment for actual Nation2 | Prove local-only connectivity and no external egress; start only case-owned processes and disposable MySQL/Redis when required. Verify effective destinations before boot and remove only owned resources. Capture failed startup, process loss, timeout, interruption, and cleanup errors in the same terminal result, retaining the primary failure. |
| T04 WebSocket peer and adapter | T02 case and actor contract; existing `rtjam_peer` HTTP primitive | Add a scripted, independent local WebSocket/Primus peer at the existing peer owner and integrate it with T02. Self-tests cover upgrade, literal frames, multiple actors, ordered event correlation, unexpected or malformed traffic, forced disconnect/reconnect, finite waits, raw evidence, and verified shutdown. Scripted peer expectations do not use product serializers. |
| W03 interoperability driver | T02 isolated service lifecycle and T04 peer/adapter; Nation2 W01 and pinned inputs | Run the same case machinery against actual isolated Nation2 ActionHero handlers and selected simulated or real Rust/browser actors. Record which implementations are real for each observation; an emulated actor or local scripted server alone cannot prove its real counterpart's behavior. W03 owns cases, protocol expectations, service setup and results. |

T02 records the Rust source and artifact digest, Nation2 source revision and
dirty-worktree identity, relevant browser/server/client asset and dependency
versions or digests, environment/image identities, and case/oracle version.
If there is no declared protocol version, record `unversioned` and both source
revisions instead of inventing one. Retain raw frames, message direction,
actor/connection/room identifiers, sequence, monotonic source/receipt times
and clock domains, independent assertion results, and cleanup evidence.
Normalize only explicitly reviewed nondeterministic values; preserve payload
types, room identity, IDs and ordering. Use synthetic identities and redact
secrets from stored evidence.

W03's reusable case set should include the following. Exact payloads and
expected outcomes are independently specified from the pinned contract before
execution; source-derived expectations are not recorded as observations.

| Proposed case | Required evidence and assertion boundary |
| --- | --- |
| `W03-ROOM-01` | Actual ActionHero create/join/leave, two distinct peers, delivery to joined peers, and last-subscriber cleanup; observe membership and both receiving and non-receiving peers over bounded windows. |
| `W03-MSG-01` | Browser-to-Rust unit command and Rust-to-browser telemetry with `param`, `iValue1`, `iValue2`, `fValue`, and `sValue` where applicable; retain outer `say` envelope and nested JSON, and assert actual consumer effect, not only receipt. |
| `W03-ECHO-01` | With and without `echo`, observe sender and other peer separately; check actual middleware's `receivedAt` behavior without assuming a timestamp value. |
| `W03-BAD-01` | Malformed outer/nested JSON, missing/wrong-type fields, invalid numeric values and unsupported/deprecated unit IDs including 34 and 38; distinguish rejected, ignored, unhandled and connection-failure behavior from harness failure. |
| `W03-RECONNECT-01` | Force a disconnect; observe sends while disconnected, reconnection, membership/rejoin, delivery or loss and cleanup for each actual actor, with finite observation windows. Do not assume retry or replay. |
| `W03-SEEK-01` | Capture the browser's exact seek payload and compare actual Rust broadcast/playback dispatch with explicit expected seek semantics; separately characterize Play (5), Seek (11), and room IDs 0, 3 and 9. Use only disposable files and a simulated playback boundary where necessary; label any instrumented/component result rather than claiming full broadcast execution. |

Keep the seek mismatch and unsupported/invalid behavior visible: a
characterization test records observed current behavior, while a separately
declared compatibility expectation reports a mismatch until the product
contract is deliberately changed. Do not silently bless the defect, turn an
expected failure into a pass, or make a passing Rust-only fixture a W03 pass.
Use safe synthetic commands only; never issue device shutdown, reboot, update
or arbitrary shell commands to real devices.

## Decisions, blockers, and deferred evidence

- **Native executable versus container image:** A15 remains an open product
  direction. Initial T01/T02 implementation targets the Linux executable
  artifact, as specified by their current handoffs. Do not add a container
  runner or claim OCI portability until the owner decides whether the shipped
  image, executable, or both are parity artifacts. This does not block the
  hermetic executable test plan.
- **Reference inputs:** no exact dependency lock, `pedal-board` revision,
  native build image, reference executable, or offline build is present yet.
  T01 capture is a hard prerequisite for frozen behavioral oracles.
- **Isolation/audio capability:** the [spike](vm-alsa-feasibility-spike.md)
  records successful short virtual-clock marker and silence windows, alongside
  prior jiffies-timer failures. Container containment, host-state reset,
  ownership, longer-term audio stability and fault injection remain unproven;
  unsupported cases stay blocked or require an approved alternative.
- **External WebSocket contract:** Nation2 source is available for inspection,
  but deployed behavior and cross-process interoperability remain unverified.
  T04's scripted fixtures characterize Rust independently; the optional W03
  tier uses pinned Nation2 components and an isolated environment, without
  making Nation2 a dependency of the Rust-only suite.
- **Hardware simulation:** no Pi image or GPIO/I2C emulator is implemented.
  T09 must prove the fake boundary and avoid physical hardware/host state.
- **Signal calibration:** no reference signal, numeric tolerance, latency SLA,
  or dependency-backed pedal/tuner oracle is established. T08 must acquire
  source provenance and repeated captures before comparisons.
- **Real-duration checks:** long timer and soak cases have not run. Keep their
  explicit time and infrastructure costs visible; do not use short synthetic
  timer tests to claim real-time behavior.

No product changes, test code, VM provisioning, tool installation, external
service access, physical-hardware access, reference capture, or regression
execution is part of this completed planning integration.

## Implementation-ready acceptance gate

The regression suite may guard refactoring only when all of the following
hold:

1. T01 artifact and environment manifests identify immutable source, dependency,
   toolchain, native-library, binary, and VM inputs; the reference rebuilds and
   runs offline as declared.
2. T02 proves no-egress/host-resource isolation, deterministic reset, bounded
   process-tree teardown, raw journal integrity, and non-success classifications
   for blocked, timeout, unstable-reference, harness, and cleanup failures.
3. Every C01-C15 row in the [coverage map](client-regression-coverage.md) routes
   to cases or a reviewed, explicit blocked gap; every current command/status
   family appears in T05's literal inventory and has a domain owner.
4. Local HTTP/WS/UDP peers, virtual ALSA, and simulated Pi boundaries have
   independent self-tests and fail closed on unexpected stimuli or corrupted
   observations.
5. The first unmodified-reference vertical slice passes all declared external
   assertions; reference self-replays establish stability before tolerances
   are frozen. Candidate outputs never generate their own expected values.
6. Comparator corruption tests detect the representative regressions specified
   above. Numeric tolerances and normalization rules are independently justified
   and versioned before candidate comparison.
7. Required feature/fault cases pass on the untouched reference and candidate
   comparisons catch representative changes. Unavailable capabilities and
   unverified platform/runtime claims remain visible; no unresolved required
   tier is silently downgraded.
8. Every run retains manifests, raw traces/captures, normalized diffs, outcome,
   and cleanup evidence. The report distinguishes actual executable, simulated,
   instrumented, and untested behavior.

Passing these gates establishes parity only for the declared Linux/ALSA build
matrix and tested cases. It does not certify external service interoperability,
physical Pi audio behavior, all operating systems, every compiler, or every
possible input.

## Related docs

- [Suite architecture](client-regression.md): environment and parity rules.
- [Coverage map](client-regression-coverage.md): C01-C15 ownership routes.
- [Planning tasks](../archive/testing/client-regression-planning.md): completed T01-T11 handoffs.
- [Architecture router](../../agent-start-here.md): repository-level task map.
- [Runtime distribution analysis](../architecture/next-analysis.md#a15-runtime-packaging-and-distribution-direction): open native/container decision.
