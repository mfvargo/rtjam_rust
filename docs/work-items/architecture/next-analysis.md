# Next analysis: completing the agent map

## Purpose

These are documentation investigations, not authorization to implement
features, fix bugs, change protocols, or redesign `v2`. The first pass verified
major owners and paths; these cards turn the remaining questions into bounded
work suitable for an agent with a smaller context window.

Start one card with its listed spec sections and sources, not every project
document. Expand reads only to answer a named question or verify a direct
caller/contract. Escalate ambiguous intended behavior rather than guessing.

## Handoff and completion rules

For each card:

1. Confirm the branch and preserve unrelated work. Only edit the assigned
   documentation sections; no source/config/dependency edits or commits unless
   separately requested.
2. Trace current implementation, with exact source paths and named symbols.
   Distinguish owner, adapter, caller, dependency, and example.
3. Describe current behavior, error/unsupported paths, invariants, units, and
   assumptions. Separate intended behavior and proposals from verified facts.
4. Capture each material uncertainty with the exact missing evidence and next
   action. Unavailable external behavior or hardware evidence remains explicitly
   unverified; if it prevents a required outcome, report the card blocked.
5. Keep the existing scope/implementation-map/related-doc pattern. Add a
   sub-doc only if a bounded contract would otherwise overwhelm its parent.
   Link it from that parent; do not create empty future docs.
6. Check all edited local links/anchors and referenced source paths/symbols.
   Inspect relevant tests as evidence, but do not add tests for prose or run a
   full application suite just to validate documentation.
7. Report edited sections, evidence, validation performed, unresolved items,
   and any proposed task-router rows. Do not edit the top-level router during
   independent cards; A14 integrates routing changes.

Commands contacting services, executing remote/admin routes, downloading
dependencies/binaries, installing services, modifying hardware, or touching
existing recordings are out of bounds without separate approval. Use only
isolated synthetic data for any permitted executable checks. A command listed
from source is not a verified command until it has actually run successfully.

### Scheduling and ownership

A01-A13 have no required prerequisites:
each can read the existing code and scaffold independently. A14 requires their
reports/results to reconcile the complete map. A15 requires A01 and A02. Its
distribution decision is not a prerequisite for independent behavior/test-case
planning, but should precede release packaging/update implementation and the
final implementation recommendation in T11. Missing environment support is
not a dependency on another card. The current status of each card is shown
below; an existing first-pass spec does not mean its card's done criteria were
met.

| ID | Narrow investigation | Assigned output | Prerequisites | Status |
| --- | --- | --- | --- | --- |
| A01 | Build/configuration/launch | Runtime spec, excluding test inventory | None | Pending: full card contract not reconciled |
| A02 | Client lifecycle/audio backends | Sound spec: startup/callbacks | None | Pending: lifecycle/recovery criteria remain |
| A03 | Engine effects/input/monitoring | Sound spec: engine/effects/connection | None | Pending: flow/mutation criteria remain |
| A04 | Shared mix/channel/buffer contracts | Mixing spec | None | Pending: numeric and edge-case analysis remains |
| A05 | Packet/UDP compatibility | Transport spec: packet/socket contracts | None | Pending: compatibility matrix remains |
| A06 | Audio timing/resources | Transport spec: timing/statistics | None | Pending: timing/resource matrix remains |
| A07 | Registration/chat/token lifecycle | Control spec: registration/chat | None | Pending: token/error-state analysis remains |
| A08 | Commands/status payloads | Control spec: commands/status | None | Pending: exhaustive command/status matrices remain |
| A09 | Server membership/modes/tempo | Broadcast spec | None | Pending: membership/mode tables remain |
| A10 | Recording framing/catalog | Recording spec: record/catalog/file framing | None | Pending: framing/catalog analysis remains |
| A11 | Playback/seek/exports | Recording spec: playback/exports | None | Pending: playback/export analysis remains |
| A12 | Hardware/overlay contracts | Hardware spec | None | Pending: hardware/overlay contract tables remain |
| A13 | Safe test/build validation routing | Runtime spec: validation surfaces | None | Pending: complete test-module inventory remains |
| A14 | Integration/navigation evaluation | Top-level router and cross-spec reconciliation | A01-A13 | Partial: five navigation probes and path coverage recorded; dependent reconciliation remains |
| A15 | Runtime packaging/distribution direction | New decision brief: native vs OCI/container options | A01, A02 | Pending: prerequisites and owner discussion remain |

Shared-file cards own different sections. Serialize writes or merge isolated
branches when the execution environment cannot safely edit disjoint sections
concurrently. Do not have every worker rewrite whole shared files or this
backlog. Record completed/blocked states here in the integration pass.

## A01: Build, configuration, and launch

- **Scope/output:** Complete [runtime and development](../../architecture/runtime-and-development.md)
  Architecture and ownership, Build and launch, Configuration, Deployment
  boundary, and corresponding implementation rows. Leave Validation surfaces
  to A13.
- **Start:** [Cargo.toml](../../../Cargo.toml),
  [rust-toolchain.toml](../../../rust-toolchain.toml), [build.rs](../../../build.rs),
  [Makefile](../../../Makefile), [sound CLI](../../../examples/rtjam_sound.rs),
  [broadcast CLI](../../../examples/rtjam_broadcast.rs),
  [Config](../../../src/common/config.rs), [client](../../../src/sound/client.rs)
  `init_config`, [server](../../../src/server/broadcast_server.rs) startup, and
  the [Pi scripts/services](../../pi-scripts).
- **Answer:** Which CLI/config/env/working-directory values are consumed where?
  What is default/override/type-error precedence? Which files are created/read,
  and which changes require restart? What exactly do build/install/update
  targets do? Which platform/native-dependency claims are source-inferred
  versus executed? How do CLI device defaults differ from service launch?
- **Done:** Produce a key/default/type/consumer table, executable/argument
  table, and working-file/service flow. Explain invalid/missing config behavior,
  the JACK-name/ALSA-launch difference, and the debug-target typo. Mark
  unverified package/platform/version guidance explicitly.
- **Validation:** Compare every table row to a declaration and its caller;
  validate links and target/example names. Do not execute install/deploy/update.
- **Non-goals:** Audio recovery, command schemas, test inventory, portability
  refactoring, dependency changes, and correcting old deployment scripts.

## A02: Client lifecycle and audio backends

- **Scope/output:** Complete [sound client](../../architecture/sound-client.md) Architecture and
  ownership and Startup and callbacks; add a compact channel/lifecycle table.
- **Start:** [client.rs](../../../src/sound/client.rs) `run`, initialization and
  backend-start helpers; [sound.rs](../../../src/sound.rs) `SoundCallback`;
  [jack_thread.rs](../../../src/sound/jack_thread.rs) `run`, `Notifications`;
  [alsa_thread.rs](../../../src/sound/alsa_thread.rs) device-open/run/write helpers;
  [alsa_io.rs](../../../examples/alsa_io.rs).
- **Answer:** Who owns each channel/state object after startup? What happens on
  registration failure, hardware delay, thread exit, channel disconnection,
  PCM recovery, active JACK shutdown, and StopAudio? Which frame/rate/format
  constraints are checked, assumed, or negotiated? How many output pulls can
  follow an input block? Is the requested thread priority observed?
- **Done:** Table every client-created channel with message type, producer,
  consumer, polling behavior, and disconnect handling. Describe ordered startup
  and backend stop/recovery paths without claiming supervision or hotplug where
  absent. Give backend-specific format/callback assumptions and boundaries.
- **Validation:** Trace both backend callbacks to the trait/engine methods and
  inspect client mock tests. Classify source-only versus hardware-run evidence;
  no device startup is required.
- **Non-goals:** Effect internals, mixer algorithms, external service contracts,
  lifecycle fixes, and performance measurements.

## A03: Engine input, effects, and monitoring

- **Scope/output:** Complete [sound client](../../architecture/sound-client.md) Engine frame path,
  Effects boundary, Connection and status, and their implementation rows.
- **Start:** [jam_engine.rs](../../../src/sound/jam_engine.rs) construction,
  `process_inputs`, `send_my_audio`, `check_pedal_board`,
  `process_param_command`, `read_network`, and status methods;
  [client.rs](../../../src/sound/client.rs) LoadBoard routing;
  [Cargo.toml](../../../Cargo.toml) dependency declaration;
  [pedals.md](../../pedals.md), [pedal_sample.json](../../pedal_sample.json),
  [jazz_bass_direct.json](../../jazz_bass_direct.json),
  [tonestack_only.json](../../tonestack_only.json).
- **Answer:** What is the order and ownership of raw metering, tuning, effects,
  local monitoring, room mute, encoding, and telemetry? How do board replacement
  and in-place commands differ? Which operations are in this tree versus the
  external dependency? What gets reset on room change/disconnect? Which channel
  bounds are actually checked? Which advertised fields are stubs?
- **Done:** Provide a small input/control flow and mutation/reset table.
  Explicitly distinguish monitor mute, outbound mute, hardware gain, and
  `no_loopback`. Map every local effect-integration call to its owner. State
  what cannot be proven about external board schema/factory/DSP without its
  source revision; do not invent an in-tree pedal algorithm index.
- **Validation:** Check flows against call order, board example shapes, and
  `test_jam_engine`. Keep status schemas authoritative in A08's control spec.
- **Non-goals:** Fetching external repositories, changing board algorithms,
  numeric mixer analysis, protocol renumbering, and feature implementation.

## A04: Mixing, channel assignment, and buffering

- **Scope/output:** Flesh out [mixing and buffering](../../architecture/mixing-and-buffering.md),
  keeping it the canonical shared numeric/assignment/buffer contract.
- **Start:** [mixer.rs](../../../src/sound/mixer.rs),
  [channel_strip.rs](../../../src/sound/channel_strip.rs),
  [fader.rs](../../../src/sound/fader.rs),
  [channel_map.rs](../../../src/sound/channel_map.rs),
  [jitter_buffer.rs](../../../src/sound/jitter_buffer.rs),
  [click_track.rs](../../../src/sound/click_track.rs),
  [stream_time_stat.rs](../../../src/common/stream_time_stat.rs),
  [utils.rs](../../../src/utils.rs), and the `RoomMixer`/`PlaybackMixer` consumers.
- **Answer:** What are gain/meter/pan units and clamps at each layer? How do
  full versus per-channel mix differ? What are assignment/capacity/expiry/reset
  semantics? What exactly do buffer filling, overrun, partial read, and underrun
  do? Are high-water/maximum-depth names hard bounds? Which conversions come
  from the dependency instead of local utilities? How do click assets/cursors
  constrain rendering?
- **Done:** Provide compact units/limits and buffer-state tables with exact
  formulas, and a map/slot-reuse flow. State unchecked input/output/index
  assumptions and shared consumer impact. Distinguish requested output length
  from continuity guarantees, and map clearing from actual buffer flushing.
- **Validation:** Inspect focused mixer/map/fader/buffer tests; list missing
  behavioral cases rather than adding coverage for documentation. Recalculate
  key formula examples directly from source.
- **Non-goals:** DSP redesign, fixes, latency benchmarking, file playback state,
  and duplicate client/server implementations.

## A05: Packet and UDP compatibility

- **Scope/output:** Complete [audio transport](../../architecture/audio-transport.md) Packet
  surface, Socket and forwarding ownership, and associated implementation rows.
  Leave Timing and statistics to A06.
- **Start:** [jam_packet.rs](../../../src/common/jam_packet.rs),
  [sock_with_tos.rs](../../../src/common/sock_with_tos.rs),
  [jam_socket.rs](../../../src/sound/jam_socket.rs), engine network methods, server
  packet handling, and [packet_stream.rs](../../../src/common/packet_stream.rs)
  framing consumers.
- **Answer:** What are field offsets, types, endianness, payload ordering,
  float conversion, and maximum safe frame sizes? Which lengths are accepted
  versus safely decoded/recorded? What does the audio-chunk field count across
  producers and the file reader? Which connection/source validation occurs?
  How are IDs, header-only replies, and sequence wraparound treated?
- **Done:** Complete a wire-field/producer/consumer table and a compatibility
  matrix for header-only, normal 128-frame, other frame sizes, short, oversized,
  and uneven payloads. Identify source-enforced versus assumed constraints;
  include synthetic IDs and clock/sequence field ownership. Link file framing
  instead of duplicating its lifecycle specification.
- **Validation:** Confirm offsets/math against accessors and encode/decode.
  Inspect packet/socket tests without sending network traffic. If a format
  claim requires external legacy peers, name the missing evidence explicitly.
- **Non-goals:** Protocol migration, packet fuzzing infrastructure,
  authentication redesign, sequence fixes, and full file-seek analysis.

## A06: Audio timing and resource boundaries

- **Scope/output:** Complete [audio transport](../../architecture/audio-transport.md) Timing and
  statistics with a bounded timing/resource matrix. Link to other area owners
  rather than rewriting their behavior.
- **Start:** [common clock](../../../src/common.rs),
  [MicroTimer/StreamTimeStat](../../../src/common/stream_time_stat.rs),
  [Player](../../../src/common/player.rs), engine callback paths, JACK/ALSA worker
  loops, [audio_thread.rs](../../../src/server/audio_thread.rs), and
  [playback_thread.rs](../../../src/server/playback_thread.rs).
- **Answer:** Which clocks/units/cadences drive each loop? Which paths allocate,
  may block, drain an unbounded queue, or invoke dependency work? Where are
  frame/rate assumptions repeated? What happens after late ticks, backward
  clock movement, idle input, arithmetic boundary cases, or sequence rollover?
  Which telemetry is measured, filtered, or merely inferred?
- **Done:** A table for client callback, ALSA output, server receive/mix,
  playback, status, and hardware handoff lists clock, target cadence, gating,
  queue type, source-visible work, and failure assumptions. Locate arithmetic
  and backpressure risks with exact symbols. Separate observed metrics from
  source-only hypotheses; make no latency/resource SLA without measurements.
- **Validation:** Inspect timer/stat tests and numeric formulas. Describe a
  safe future measurement procedure with required environment and outputs;
  benchmarks are not required for completing the source-analysis portion.
- **Non-goals:** Real-time optimization, new schedulers/queues, duplicated DSP
  contracts, hardware benchmarking, and claiming unmeasured performance.

## A07: Registration, WebSocket, and token lifecycle

- **Scope/output:** Complete [control plane](../../architecture/control-plane.md) Architecture
  and ownership and Registration and chat.
- **Start:** [jam_nation_api.rs](../../../src/common/jam_nation_api.rs),
  [room.rs](../../../src/common/room.rs),
  [websocket.rs](../../../src/common/websocket.rs),
  [websock_message.rs](../../../src/common/websock_message.rs), client registration/
  ping helpers, server activation, and
  [ping_thread.rs](../../../src/server/ping_thread.rs).
- **Answer:** Which REST methods/payloads/responses alter tokens and room state?
  How do component tokens differ from audio-room/chat tokens? What happens on
  failed/empty/malformed responses and refreshed tokens? Which transport/TLS
  behavior is actually supplied by the local adapter? What proves joining,
  delivery, reconnect, or failure? How are Primus and nested chat bodies handled?
- **Done:** Produce local HTTP endpoint and envelope tables, plus token/
  connection state flows identifying copied versus shared state. Trace startup
  token use and later refresh paths. Distinguish local state transitions from
  remote acknowledgments, enum Serde shape from production envelope, and local
  adapter evidence from unavailable service guarantees.
- **Validation:** Compare each endpoint/envelope to construction/parsing sites;
  classify live-service tests separately from mocks. Do not contact rtjam-nation
  or assume `wss` support merely because URLs are parsed.
- **Non-goals:** External web/backend review, service redesign, command IDs,
  production connectivity testing, and implementing reconnect fixes.

## A08: Command and telemetry contracts

- **Scope/output:** Fully specify [control plane](../../architecture/control-plane.md) Commands
  and status. Split command/status detail into linked sub-docs only if needed
  to keep the parent routeable.
- **Start:** [param_message.rs](../../../src/sound/param_message.rs),
  [cmd_message.rs](../../../src/server/cmd_message.rs), client and engine dispatch,
  server coordinator/audio/playback dispatch, and their JSON status producers.
- **Answer:** For every enum member, what is the numeric ID, accepted fields/
  coercions/defaults, actual destination, mutation, validation, support status,
  and emitted response? Which deprecated values still execute? What happens
  for unknown IDs, omitted/wrong-type values, invalid indices, or unsupported
  commands? Which status fields are measured, derived, constant, or stubs?
- **Done:** Account for every `JamParam` and `RoomParam` member exactly once in
  separate matrices, including no-op/unsupported/deprecated entries. Map every
  emitted top-level status family to its producer, envelope, field types/units,
  and cadence where established. Include source-backed example payloads for
  room change, channel control, board load, record/play/seek, and status; label
  examples, not externally validated guarantees.
- **Validation:** Derive numeric values from declaration order/explicit
  assignments, inspect parser tests, and trace all dispatch/status sites.
  Verify examples against parser behavior without running administrative routes.
- **Non-goals:** Renumbering/normalization, implementing missing commands,
  external UI analysis, executing processes/device shutdown, and duplicating
  detailed DSP/register/file-lifecycle behavior.

## A09: Room membership, modes, and tempo

- **Scope/output:** Flesh out [broadcast server](../../architecture/broadcast-server.md), including
  channel topology and delivery/membership/mode-transition tables.
- **Start:** [broadcast_server.rs](../../../src/server/broadcast_server.rs),
  [audio_thread.rs](../../../src/server/audio_thread.rs),
  [player_list.rs](../../../src/server/player_list.rs),
  [player.rs](../../../src/common/player.rs),
  [room_mixer.rs](../../../src/server/room_mixer.rs),
  [metronome.rs](../../../src/server/metronome.rs).
- **Answer:** How are recipients created/refreshed/expired, and which identity
  is authoritative? What admission/capacity behavior exists? How do separate
  and mixed mode differ for sender audio, timestamp/beat, silence, queued
  playback, and mode changes? What state is reset or retained? What do latency/
  update counts/statistics represent? How does the local-time restart occur?
- **Done:** Document receipt/prune/status/forward/record/play ordering,
  address-membership versus mixer-ID capacity, mode toggle/reset semantics,
  idle-room gating, and unsupported-command behavior. Provide tempo/beat and
  sender-delivery examples; no unconditional self-echo exclusion claim.
- **Validation:** Inspect player-list/metronome tests and trace each branch
  against the audio worker. Treat scalability/continuous playback as unmeasured
  unless a separately authorized isolated check establishes it.
- **Non-goals:** Admission implementation, new session control, recording
  catalog details, shared buffer math, and service/network deployment changes.

## A10: Recording file format and catalog

- **Scope/output:** Complete [recording and playback](../../architecture/recording-and-playback.md)
  Record and catalog and File framing, plus writer/catalog implementation rows.
  Leave Playback and Exports to A11.
- **Start:** [packet_stream.rs](../../../src/common/packet_stream.rs) writer and
  reader framing/position methods; [recording.rs](../../../src/common/recording.rs);
  coordinator record/stop/save/delete/list branches; audio recording send site;
  packet encoding/chunk-count setters.
- **Answer:** What exactly is recorded in each room mode? What is truncated/
  copied/refreshed for each command? How does the size gate affect write/status?
  How do reader header/chunk lengths and fixed seek size relate to actual
  writer bytes? What are catalog extension/naming/path/dirty-state/error rules?
  What happens on partial files, failed copy/delete, duplicates, and stale lists?
- **Done:** Provide disk framing and record/catalog command-state tables,
  including working-directory requirements, non-atomic operations, refresh/
  error differences, size-limit semantics, and producer/reader compatibility.
  Show one normal-packet byte-size calculation and identify unsupported or
  unverified file shapes. Do not promise path validation not enforced by code.
- **Validation:** Inspect `stream_test`/`recording_test` and the framing math.
  Any permitted reproduction uses a uniquely isolated synthetic directory;
  never run shared-name cleanup tests against existing user files.
- **Non-goals:** File-format changes, path fixes, transactional persistence,
  playback scheduling, export ordering, and exercising existing recordings.

## A11: Playback, seek, and exports

- **Scope/output:** Complete [recording and playback](../../architecture/recording-and-playback.md)
  Playback and Exports, plus their implementation rows.
- **Start:** [playback_thread.rs](../../../src/server/playback_thread.rs),
  [playback_mixer.rs](../../../src/server/playback_mixer.rs),
  [PacketReader](../../../src/common/packet_stream.rs) timing/read/seek paths,
  [rt_2_wave.rs](../../../examples/rt_2_wave.rs),
  [rt_2_csv.rs](../../../examples/rt_2_csv.rs), and the server playback handoff.
- **Answer:** What occurs on open, failed open, play, seek, stop, reopen,
  first/last packet, normal EOF, malformed input, and buffered tail audio?
  Which state is cleared versus retained? How are percentages/timestamps
  applied? How do ID discovery and per-channel pulls establish WAV count/order/
  gain? Which packets/columns reach CSV? When can queued playback reach UDP?
- **Done:** State playback/seek/EOF transitions with exact owners and include
  export output shapes, packet inclusion, channel mapping/order assumptions,
  and error classification. Explicitly distinguish full mix versus individual
  channel export and source-visible behavior versus desired behavior.
- **Validation:** Trace constructor prefetch and read-advance ordering.
  If permitted, check one/two-packet and two-ID synthetic cases in an isolated
  directory; otherwise provide a concrete future reproduction and label it
  unexecuted. Reconcile format assumptions with A10 at integration.
- **Non-goals:** Export fixes, new formats, mixing algorithms, recording catalog
  rules, real recording conversion, and enabling pause/loop.

## A12: Hardware controls and overlay contracts

- **Scope/output:** Complete [hardware control](../../architecture/hardware-control.md); keep
  application launch and audio-backend behavior in their own specs.
- **Start:** [hardware worker](../../../src/hw_control/hw_control_thread.rs),
  [status_light.rs](../../../src/hw_control/status_light.rs),
  [codec_control.rs](../../../src/hw_control/codec_control.rs),
  [adc_value.rs](../../../src/hw_control/adc_value.rs),
  [pot_value.rs](../../../src/hw_control/pot_value.rs), client hardware gate,
  engine hardware messages, and [overlay sources/guides](../../RPi_Sigma_I2S_Codec_Files).
- **Answer:** Which GPIO/I2C/register mappings, reset/page/clock/filter steps,
  normalized gain transforms, and ADC channel rules exist? How do scan mode
  and generated driver names interact? How do physical scans and remote
  controls compete? What happens with no GPIO, failed codec, NoScan, malformed
  reads, or control-write failure? Which overlay/boot-path variants are current
  code paths versus historical alternatives?
- **Done:** Supply pin/message/control-unit and overlay-name/scan-mode tables,
  plus a source-backed initialization/register map. Identify hardware/datasheet
  facts not confirmed by local code. Distinguish probe success, hardware-thread
  startup, codec success, and readiness; map example side effects explicitly.
- **Validation:** Inspect pure ADC/pot tests and DTS substitutions/names.
  No GPIO/I2C writes, RTC updates, overlay installation, or service changes;
  classify any future board validation separately.
- **Non-goals:** Driver/board redesign, register fixes, new hardware support,
  copying unverified datasheet claims, and updating OS installation instructions
  without evidence.

## A13: Validation and test routing

- **Scope/output:** Complete [runtime and development](../../architecture/runtime-and-development.md)
  Validation surfaces and corresponding test-routing rows.
- **Start:** Source-embedded `#[cfg(test)]` modules and Rustdoc examples under
  [src](../../../src); [Cargo.toml](../../../Cargo.toml),
  [Makefile](../../../Makefile), and the diagnostic [examples](../../../examples).
- **Answer:** Which tests are pure, filesystem-sensitive, socket-binding,
  network-sending, service-dependent, hardware-writing, shared-state, or
  potentially indefinite? What directories/ports/env/services/native packages
  do they require? Which smallest selectors cover each task area? Which build/
  test results have actually been executed versus only inspected?
- **Done:** Account for each source test module and document exact focused
  selectors and prerequisites. Provide a safe validation ladder by change
  type, explicitly flagging external traffic, fixed filenames, destructive
  fixture setup, hardware access, and non-hermetic mocks. Separate prerequisite
  failures from application failures and unexecuted commands.
- **Validation:** Verify selectors against module names. Run only the smallest
  safe check if dependencies already exist and side effects are bounded; a
  documentation-only inventory does not require installations or a full suite.
- **Non-goals:** Adding tooling/CI, rewriting tests, chasing coverage, cleanup of
  unrelated files, and testing live services or hardware.

## A14: Integration and agent-navigation evaluation

- **Prerequisites:** Results/reports from A01-A13. Inspect their evidence, not
  every source file again. Resolve reported cross-boundary questions with
  narrowly targeted source reads.
- **Scope/output:** Reconcile [agent-start-here.md](../../agent-start-here.md),
  scope boundaries/related links, implementation-map coverage, and this backlog.
  Update review/completeness status honestly; retain explicit blocked items.
- **Answer:** Does each contract have one primary spec and code owner? Do task
  routes match real ownership, including shared and external modules? Are
  documentation claims duplicated, conflicting, stale, or too broad to load
  efficiently? Are new contract sub-docs indexed by their parent?
- **Done:** Check every tracked Rust source file is either routed to an owner
  map or explicitly classified as declaration/diagnostic/out of scope. Verify
  all doc/source links and named symbols. Keep the root overview/router under
  1,000 words unless a measured navigation need justifies a larger index.
- **Navigation checks:** Use these five read-only probes: change pan behavior,
  change unit telemetry fields, investigate silent-room playback delivery,
  investigate seek/final-packet handling, and change device-name scan selection.
  For each, record selected doc/section, first owning source symbol, docs words
  read, source files opened, and ancillary reads with reasons.
- **Success criteria:** Each probe starts in the correct owner from the router,
  uses no more than two area specs before focused source inspection, and has
  no unexplained unrelated file reads. A cross-boundary probe may expand after
  ownership is established; do not restrict necessary callers/tests for the
  sake of a token target. Unroutable probes create a precise missing row/task.
- **Validation:** Recheck local links/anchors, all-source mapping coverage, and
  docs-only diff scope. Keep a compact results section here, not a new planning
  file. Record actual token usage only if the runtime exposes it; word/file
  counts are proxies, not invented token measurements.
- **Non-goals:** Implementing probe changes or claiming lower-tier coding
  success based on navigation alone. Actual targeted-change success should be
  evaluated on a later authorized coding task using this map.

## A15: Runtime packaging and distribution direction

- **Prerequisites:** A01's current build/launch/deployment evidence and A02's
  client/audio-backend lifecycle map.
- **Scope/output:** Create
  `docs/architecture/runtime-distribution-decision.md` as a decision brief
  for future owner discussion. Compare the current native Raspberry Pi
  OS/service/script model with OCI container delivery and any narrowly
  justified hybrid option. This task investigates tradeoffs; it does not
  authorize choosing or implementing a direction.
- **Bench plan:** [Pi 4 native vs. Docker feasibility test](../testing/client-docker-feasibility.md)
  defines controlled and deployment comparisons. It is not hardware evidence.
- **Start:** [runtime and development](../../architecture/runtime-and-development.md) build,
  launch, and deployment sections; [Cargo.toml](../../../Cargo.toml),
  [Makefile](../../../Makefile), [Pi scripts/services](../../pi-scripts),
  [client startup](../../../src/sound/client.rs),
  [ALSA backend](../../../src/sound/alsa_thread.rs), hardware access under
  [src/hw_control](../../../src/hw_control), and the build-baseline plan
  [T01](../archive/testing/client-build-baseline.md).
- **Answer:** Which host OS and CPU architectures must be supported? What
  actually needs compiling per target, and which Rust/native dependencies can
  live in a builder/runtime image? How do Linux containers obtain ALSA
  devices/kernel drivers, realtime scheduling/priority, UDP networking, and
  Pi GPIO/I2C access? What host privileges and hardware setup remain necessary?
  Compare image size, audio performance/jitter, build reproducibility,
  configuration/persistent data, secrets, startup supervision, health/failure
  handling, registry/network requirements, update atomicity/rollback, image
  provenance/signing, and operational maintenance.
- **Done:** Produce a source-backed option matrix with constraints, risks,
  evidence gaps, and decision criteria; distinguish CPU architecture and host
  kernel requirements from container userland portability. Include a small
  isolated ALSA feasibility experiment proposal with measurable success/fail
  criteria, but do not run it without an approved environment. End with the
  decisions only the product owner can make and a recommendation clearly
  labeled as advice, not an accepted decision. Explain whether release parity
  should compare the executable, the shipped image, or both, and what this
  means for T01/T02/T11 without silently rewriting their scope.
- **Validation:** Verify every current-state claim against source or existing
  operational documentation; mark untested ALSA/container behavior as
  unverified. Check links/anchors and ensure no source, deployment, service,
  image, or update changes were made.
- **Non-goals:** Selecting Docker/native unilaterally, building/publishing
  images, changing cloud update APIs, changing service startup, solving
  cross-compilation, or treating Docker as support for every OS/architecture.

## First-pass verification and remaining evidence

The scaffold identifies the owners and principal flows, not every behavioral
contract. Successful first-pass static checks covered:

- 10 Markdown documents with consistent area templates and task-card structure.
- 314 local links/anchors and 181 implementation-map symbol references.
- Routes to all 56 tracked Rust files, including the build script and runner tests.
- An 805-word top-level router, below the 1,000-word integration target.
- ASCII text, final newlines, whitespace, and documentation-only changes on `v2`.

### A14 navigation results

The five read-only probes below were run against the router and owning specs.
“Spec words” is the word count of each complete spec read; source counts are
distinct files opened for that probe. No actual token measurement is available.

| Probe | Router route, selected section(s), and spec words read | First owning source symbol | Source files opened | Ancillary reads and reason |
| --- | --- | --- | --- | --- |
| Change pan behavior | Router: mixer task; Mixing and buffering — “Gain, pan, and mute” (731 words) | `Fader::set` in `src/sound/fader.rs` | 1 | None |
| Change unit telemetry fields | Router: sound command/telemetry task; Control plane — “Commands and status” (844 words) | `JamEngine::build_level_event` in `src/sound/jam_engine.rs` | 1 | None |
| Investigate silent-room playback delivery | Router: server delivery task; Broadcast server — “Membership and packet handling” / “Separate and mixed mode” (703 words), then Recording and playback — “Playback” (737 words) | `audio_thread::run` in `src/server/audio_thread.rs` | 3: `audio_thread.rs`, `playback_thread.rs`, `playback_mixer.rs` | Recording/playback spec and its worker/mixer sources establish the downstream queue producer; output draining is gated by incoming packet handling in the audio worker. |
| Investigate seek/final-packet handling | Router: recording/playback task; Recording and playback — “Playback” (737 words) | `PacketReader::seek_to` / `read_up_to` in `src/common/packet_stream.rs` | 3: `packet_stream.rs`, `playback_mixer.rs`, `playback_thread.rs` | None |
| Change device-name scan selection | Router: sound command task; Control plane — “Commands and status” (844 words), then Sound client — “Startup and callbacks” (820 words) | `client::handle_websocket_messages` in `src/sound/client.rs` | 4: `client.rs`, `examples/rtjam_sound.rs`, `src/sound/param_message.rs`, `src/sound/alsa_thread.rs` | The second spec and three additional source files trace command IDs, CLI defaults, device-list output, config writes, and where selected names are opened. |

All five probes reached an owning source within two area specs, with no
unexplained source reads. The device-name probe requires both the command
contract and the client/backend boundary; selection is written to config files,
while `make_audio_config` reports the current input config and raw `aplay -l`
output rather than implementing a separate device-selection policy.

The documentation contains paths to all 56 tracked Rust files; an automated
path check found no unreferenced `.rs` file. Product source under `src/`,
`examples/`, `Cargo.toml`, `Makefile`, and `build.rs` is unchanged between
`d8c81d1` and `f5ad3e1`. Commit `f5ad3e1` adds the separate, tracked regression
runner package and its current-state spec. The runner is a descriptor validator
only; `cargo test --offline` in its manifest directory passed 7 tests (5
library, 2 CLI), with no product audio, ALSA, network-peer, or case-execution
coverage.

These results establish navigation and source-path coverage, not semantic
completeness or measured agent efficiency. A01-A13 remain pending because
their card-specific analysis criteria are not fulfilled by the first-pass
specs. A14 is partial until those reports are reconciled; A15 remains pending
on A01/A02 and owner input. No application build, service connection, hardware
exercise, or lower-tier code-change trial is implied.
