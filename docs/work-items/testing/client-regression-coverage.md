# Client regression suite: coverage map

## Purpose and use

This is the source of truth for suite coverage ownership and routing, paired
with the detailed [case handoffs](../archive/testing/client-regression-planning.md) and integrated
[implementation plan](client-suite-implementation.md). It is a design map, not
evidence that tests have run. Existing code defines expected behavior,
including failures and no-ops; never replace a coverage gap with an assertion
of desired behavior.

R1/R2/R3/R4 refer to the architecture's
[execution tiers](client-regression.md#execution-tiers-and-rollout).

## Coverage and ownership index

| Area | Observable coverage | Primary tiers | Detailed planning |
| --- | --- | --- | --- |
| C01 | CLI/settings/defaults | R1, R2 | [T03](../archive/testing/client-regression-planning.md#t03-cli-configuration-and-administrative-effects) / [case plan](../archive/testing/client-config-admin-cases.md) |
| C02 | Startup/identity/build metadata | R2, R3 | [T01](../archive/testing/client-regression-planning.md#t01-reference-artifacts-and-build-reproducibility), [T02](../archive/testing/client-regression-planning.md#t02-isolated-runner-and-observation-journal) / [runner design](../archive/testing/client-test-runner.md), [T03](../archive/testing/client-regression-planning.md#t03-cli-configuration-and-administrative-effects) |
| C03 | Cloud registration and keepalive | R2, R4 | [T04](../archive/testing/client-regression-planning.md#t04-local-cloud-and-websocket-peers) / [case plan](../archive/testing/client-cloud-websocket-cases.md) |
| C04 | WebSocket transport/envelopes | R2, R4 | [T04](../archive/testing/client-regression-planning.md#t04-local-cloud-and-websocket-peers) / [case plan](../archive/testing/client-cloud-websocket-cases.md) |
| C05 | Command vocabulary and routing | R1, R2, R3 | [T05](../archive/testing/client-regression-planning.md#t05-command-and-status-characterization) / [case plan](../archive/testing/client-command-status-cases.md) |
| C06 | UDP audio/protocol/remote players | R1, R2, R3 | [T06](../archive/testing/client-regression-planning.md#t06-udp-peer-and-client-room-behavior) / [case plan](../archive/testing/client-udp-cases.md) |
| C07 | ALSA negotiation/conversion/faults | R1, R3, R4 | [T07](../archive/testing/client-regression-planning.md#t07-alsa-devices-conversion-and-fault-injection) / [case plan](../archive/testing/client-alsa-cases.md) |
| C08 | Monitoring/mix/buffering controls | R1, R3 | [T08](../archive/testing/client-regression-planning.md#t08-signal-mixing-effects-and-audio-oracles) / [case plan](../archive/testing/client-signal-cases.md) |
| C09 | Pedals/tuning/metronome | R1, R2, R3 | [T08](../archive/testing/client-regression-planning.md#t08-signal-mixing-effects-and-audio-oracles) / [case plan](../archive/testing/client-signal-cases.md) |
| C10 | Telemetry shape and meaning | R1, R2, R3 | [T05](../archive/testing/client-regression-planning.md#t05-command-and-status-characterization) / [case plan](../archive/testing/client-command-status-cases.md), [T08](../archive/testing/client-regression-planning.md#t08-signal-mixing-effects-and-audio-oracles) |
| C11 | Simulated Pi/OS dependencies | R1, R2 | [T09](../archive/testing/client-regression-planning.md#t09-pi-and-os-dependency-boundaries) / [case plan](../archive/testing/client-pi-os-cases.md) |
| C12 | Administrative files/exits/commands | R1, R2 | [T03](../archive/testing/client-regression-planning.md#t03-cli-configuration-and-administrative-effects) / [case plan](../archive/testing/client-config-admin-cases.md) |
| C13 | Cross-boundary failure/recovery | R2, R3, R4 | [T10](../archive/testing/client-regression-planning.md#t10-lifecycle-faults-and-long-duration-cases) / [case plan](../archive/testing/client-lifecycle-cases.md) |
| C14 | Timing/continuity/long-run parity | R3, R4 | [T10](../archive/testing/client-regression-planning.md#t10-lifecycle-faults-and-long-duration-cases) / [case plan](../archive/testing/client-lifecycle-cases.md) |
| C15 | Environment/oracle failure detection | All | [T02](../archive/testing/client-regression-planning.md#t02-isolated-runner-and-observation-journal), [T11](../archive/testing/client-regression-planning.md#t11-integrating-the-implementation-ready-plan) / [implementation plan](client-suite-implementation.md) |

## C01: CLI, configuration, and defaults

- Version/help/invalid arguments; explicit ALSA/device selection and current
  defaults. No JACK execution required.
- Present, missing, unreadable, malformed, partial, empty, wrong-type, and
  extra settings; precedence and actual URL/loopback effects.
- Working-directory behavior and observable warnings/failures, not exact
  private helper call counts. Protect network isolation when defaults activate.
- Generic `Config` persistence only where relevant to client use; do not turn
  all library getters into unrelated client feature requirements.

**Sources:** [CLI](../../../examples/rtjam_sound.rs),
[client configuration](../../../src/sound/client.rs) `init_config`,
[Config](../../../src/common/config.rs).

## C02: Startup, identity, and build metadata

- Registration-before-audio behavior, delayed dependencies, engine bind
  conflicts, explicit device choices, and evidence that audio is active.
- Virtual MAC consistency in requests; build hash in CLI, registration, and
  telemetry matches each artifact. Separate legitimate hash changes from drift.
- Distinguish spawned thread, connected cloud/chat, opened PCM, and actual
  sample flow. Record continued process activity after worker failure.

**Sources:** [client startup](../../../src/sound/client.rs) `run`,
[identity/version](../../../src/utils.rs), [build metadata](../../../build.rs),
[engine construction](../../../src/sound/jam_engine.rs) `new`.

## C03: Cloud registration and keepalive

- Local registration/ping method/path/payload/response behavior and retries;
  success, absent/empty token, unexpected JSON shape, HTTP failures, invalid
  body, refused connection, and a peer that never replies.
- Token loss/re-registration and observable interaction with the independently
  running WebSocket/engine. Preserve actual copied-token behavior, not an
  assumed refreshed-token propagation.
- Capture request sequences and bounded time relationships. A successful
  helper return or HTTP status alone is not functional readiness.

**Sources:** [JamNationApi](../../../src/common/jam_nation_api.rs),
[client registration/ping](../../../src/sound/client.rs) `init_api_connection`,
`jam_unit_ping_thread`.

## C04: WebSocket transport and envelopes

- Local handshake, createChatRoom/roomAdd, message IDs, outgoing `say`/`action`
  envelopes, string-encoded nested JSON, and Primus ping/pong.
- Valid user commands, non-user traffic, missing/non-string message body,
  malformed outer/inner JSON, close/read/write failure, timeout, and reconnect.
- Status delivery under idle and active traffic, peer backpressure, and command
  bursts. Preserve observed filtering/order; do not assume ACKs not sent by code.
- The [T02/T04 extension](client-suite-implementation.md#t02-and-t04-reusable-chat-interoperability-support)
  supplies reusable lifecycle and peer capabilities for Nation2 W03's
  separate actual-service interoperability checks. Rust-only fixture
  characterization does not require the other repository or prove W03.

**Sources:** [Room](../../../src/common/room.rs),
[WebSocket worker](../../../src/common/websocket.rs),
[internal enum](../../../src/common/websock_message.rs).

## C05: Commands and routing

- Enumerate every `JamParam` ID, including deprecated, unsupported, and Count
  entries. Track aliases that still work; do not infer behavior from names.
- Numeric/string fields, omitted values, wrong types, invalid IDs, signed
  indices, boundary values, and nested effect JSON.
- Apply commands through real incoming WebSocket messages where possible.
  Validate the resulting audio, status, files, exits, or mock-boundary effects,
  not only parser acceptance.
- Order-sensitive sequences: board load/edit, gain/mute/pan, room switch/
  disconnect/keepalive, update interval, and stop.

**Sources:** [ParamMessage/JamParam](../../../src/sound/param_message.rs),
[client dispatch](../../../src/sound/client.rs) `handle_websocket_messages`,
[engine dispatch](../../../src/sound/jam_engine.rs) `process_param_command`.

## C06: UDP, room behavior, and remote players

- Room-change destination/client ID; outgoing independent two-channel payload,
  sequence and timestamps; headers-only response and echoed server time/beat.
- Disconnected send behavior, destination switch, disconnect/reconnect state,
  invalid/unreachable destination, and incoming packet-source behavior.
- Synthetic remote players: paired channels, expiry, slot capacity/reuse,
  duplicate IDs, packet loss/burst/reordering, malformed/short datagrams,
  and sequence boundaries. Record actual handling, not reliable-delivery promises.

**Sources:** [JamSocket](../../../src/sound/jam_socket.rs),
[JamMessage](../../../src/common/jam_packet.rs),
[engine network path](../../../src/sound/jam_engine.rs) `read_network`,
[ChannelMap](../../../src/sound/channel_map.rs), [Player](../../../src/common/player.rs).

## C07: ALSA boundary

- Actual negotiated rate/channels/format/access/buffer/period/start thresholds
  and real two-cable flow; wrong/unavailable/busy device and rejected parameters.
- Signed-16-bit capture conversion, channel interleaving, output conversion/
  clipping boundaries, partial reads/writes, output availability/pumping,
  and silence/asymmetric/marked input signals.
- PCM prepared/running/XRUN/suspended/error paths and recovery success/failure,
  stop while blocked, and client behavior when the audio worker ends.
- Distinguish real virtual-device tests from injected PCM faults; no claims
  about physical hotplug or Pi driver quirks without evidence.

**Sources:** [ALSA adapter](../../../src/sound/alsa_thread.rs),
[SoundCallback](../../../src/sound.rs),
[client backend startup](../../../src/sound/client.rs) `start_alsa_thread`.

## C08: Monitoring, mixing, and buffering

- Local monitoring with/without `no_loopback`, gain/master/pan/channel mute,
  outbound mute independent of monitoring, and local/remote channel separation.
- Actual gain/meter units and clamps; queued audio consumption while muted,
  filling/silence/partial underrun/overrun, arrival jitter, and stale samples
  across slot/connection changes.
- Signal assertions include amplitude/energy/frequency, routing, missing/
  duplicated segments, and bounded startup/transition behavior. No idealized
  zero-latency or gap-free guarantee.

**Sources:** [engine input/output](../../../src/sound/jam_engine.rs),
[Mixer](../../../src/sound/mixer.rs), [ChannelStrip](../../../src/sound/channel_strip.rs),
[Fader](../../../src/sound/fader.rs), [JitterBuffer](../../../src/sound/jitter_buffer.rs).

## C09: Effects, tuning, and metronome

- Empty and sample boards; load/insert/delete/move/change-setting, both input
  channels, persisted JSON shapes, invalid configuration, and ordered edits.
- Keep real pinned pedal DSP for signal parity. Use frozen sample inputs/
  outputs and the runtime pedal catalogue to plan coverage of supported types.
  Mock-only tests do not certify effect output parity.
- Tuners enabled/disabled, known tones/silence and reported values;
  beat changes, click mute/gain, and channel rendering using local UDP headers.
- No MIDI runtime feature is added; catalogue current stub behavior separately.

**Sources:** [engine effects/tuners](../../../src/sound/jam_engine.rs),
[ClickTrack](../../../src/sound/click_track.rs), [pedal dependency](../../../Cargo.toml),
[sample board docs](../../pedals.md), [sample JSON](../../pedal_sample.json).

## C10: Status and observable state

- Every emitted unit status family and field: schema/type/units, identity,
  connection, players, meters, gain/mute/pan, tuners, beat, pedal info/types,
  audio device information, and administrative responses.
- Correlate status with independent signal and request/file observations;
  matching mute telemetry alone does not prove muted audio.
- Default/update-request cadence, clamps, fallback, burst ordering, and slow
  reader behavior. Classify constants/stubs separately from measured values.

**Sources:** [engine status](../../../src/sound/jam_engine.rs) `build_level_event`,
`send_pedal_info`, [client status routing](../../../src/sound/client.rs)
`handle_status_messages`, `handle_room_ping`, `make_audio_config`.

## C11: Simulated Pi and OS dependencies

- No-hardware branch and hardware-present branch with fake GPIO/I2C outcomes:
  light/gain messages, scan-mode choice, physical-control input versus remote
  requests, initialization delay/failure, and device access failure.
- Record register/pin/gain effects when hardware logic is in scope; mock the
  I/O below that logic rather than mocking the whole behavior under assertion.
- Virtual MAC, locale/timezone, and external tool outputs. No physical GPIO,
  codec, RTC, overlays, or host state changes.

**Sources:** [hardware gate](../../../src/sound/client.rs) `init_hardware_control`,
[hardware worker](../../../src/hw_control/hw_control_thread.rs),
[lights/messages](../../../src/hw_control/status_light.rs),
[codec/scan](../../../src/hw_control/codec_control.rs),
[ADC](../../../src/hw_control/adc_value.rs), [pot thresholds](../../../src/hw_control/pot_value.rs).

## C12: Administrative effects

- Set input/output writes/create/truncate/failure and ListAudioConfig outputs;
  prove device-file writes do not silently become live PCM reconfiguration.
- CheckForUpdate/ShutdownDevice process exits versus StopAudio worker state;
  harmless command stdout/failure and observable invocation multiplicity.
- Run only inside disposable child environments with fixture tools and safe
  arguments. No host updates, reboot, shutdown, or arbitrary user commands.

**Sources:** [client administrative routes](../../../src/sound/client.rs)
`handle_websocket_messages`, `write_string_to_file`, `run_a_command`,
`make_audio_config`; [engine stop](../../../src/sound/jam_engine.rs).

## C13: Cross-boundary failures and recovery

- Cloud/chat outage while audio continues, audio failure while chat/ping
  continues, local UDP peer disappears/reappears, and controlled dependency
  disconnects.
- Commands/status queued during failures, reconnect state, room switch,
  stop/start and supervisor cleanup. Classify log-only/ignored failures and
  hangs as current behavior; do not invent graceful recovery.
- Baseline and candidate get identical fault schedules anchored to observations,
  not unrepeatable wall-clock coincidences.

**Sources:** [client orchestration](../../../src/sound/client.rs),
[engine](../../../src/sound/jam_engine.rs), [WebSocket worker](../../../src/common/websocket.rs),
[ALSA adapter](../../../src/sound/alsa_thread.rs).

## C14: Time, continuity, and long runs

- Service/chat/telemetry intervals, player expiry, engine's 90-minute idle
  disconnect and keepalive reset, update fallback, late ticks, and clock edges.
- Audio continuity under controlled traffic, repeated board/room/control
  transitions, bounded slow-peer/queue pressure, and profile-sensitive counters.
- Prefer deterministic boundary cases plus scheduled long-run confirmation.
  Accelerating a clock requires an explicit seam/scope; it must not unknowingly
  accelerate ALSA pacing or every thread in the process.
- Performance/resource reports supplement functional parity; thresholds need
  a measured reference and cannot silently redefine feature behavior.

**Sources:** [engine timers](../../../src/sound/jam_engine.rs),
[clock](../../../src/common.rs), [timers/statistics](../../../src/common/stream_time_stat.rs),
[Player](../../../src/common/player.rs), [client loops](../../../src/sound/client.rs).

## C15: Environment and oracle integrity

- Preflight proves local peers/PCMs are usable, all output traverses the client,
  and outside network/device/filesystem access is unavailable.
- Fixed-port/device collision handling, fresh sessions, fail-fast unexpected
  requests, bounded teardown, stale-data detection, and seed reproducibility.
- Comparator checks detect corrupted observations; repeated reference replay
  exposes flakiness. Missing capabilities/cases remain explicit blocked gaps,
  not silent skips or broadened tolerances.

**Design owners:** [Environment architecture](client-regression.md#recommended-dedicated-environment),
[runner lifecycle and isolation](../archive/testing/client-test-runner.md),
[comparison rules](client-regression.md#comparison-rules), and
[integration task](../archive/testing/client-regression-planning.md#t11-integrating-the-implementation-ready-plan).
