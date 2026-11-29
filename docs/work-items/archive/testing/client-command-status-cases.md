# Client regression suite: command and status characterization

## Purpose and status

Define test cases and a source-backed inventory for the sound client's
`JamParam` command IDs (C05) and emitted unit status families/fields (C10).
The scope is the actual Rust client and `JamEngine`, including unsupported,
deprecated, and surprising behavior. It does not define the external UI's
intended contract and does not replace T08 signal tests.

**Planning status:** complete for T05. The cases, ID fixtures, units, and
reference captures have not been executed. Numeric test inputs below must be
literal, independently maintained fixtures; do not generate expected IDs or
payloads by importing the candidate enum/serializer.

## Boundaries and implementation prerequisites

- **R2 end-to-end path:** T02 supervises the unmodified client; T04 injects a
  real WebSocket user message and captures outgoing status; the case observes
  status and other external effects. T04's peer envelope is the transport
  contract, not the command expected-value oracle.
- **R1 parser supplements:** `ParamMessage` tests can characterize decoding
  with hand-authored JSON, but cannot prove client routing, engine application,
  status emission, or audio behavior.
- **R3/audio commands:** commands whose only observable result is an audio
  change require T07's real virtual ALSA path and T08's independent signal
  oracle. Status alone is not proof of audio parity. Remote mixer slots also
  need T06's synthetic UDP peers.
- **External dependencies:** T03 owns file/process admin outcomes; T06 owns
  UDP/room behavior; T07/T08 own PCM and signal behavior; T09 owns simulated
  Pi effects; T10 owns long timers. T05 inventories these commands and routes
  test ownership without duplicating those oracles.

The relevant production chain is
`Room` user frame -> `websocket_thread` inner JSON parse ->
`client::handle_websocket_messages` -> `ParamMessage::from_json` -> client
special route or `command_tx` -> `JamEngine::process_param_command` ->
status channel -> `client::handle_status_messages` -> outgoing `say` frame.
Keep this path intact in R2 cases.

## Decoder contract and source-derived cases

[ParamMessage::from_json](../../../../src/sound/param_message.rs) initializes
`iValue1`, `iValue2`, and `fValue` to zero and `sValue` to empty. It requires
`param` to be an integer or numeric string convertible to a known `JamParam`.
Supported integer fields accept JSON integers or parseable strings; a
wrong-typed field is ignored and keeps its default. `fValue` accepts a JSON
number or parseable string; `sValue` accepts only a string. Extra fields are
ignored. A missing, unsupported, or invalid `param` returns an error.

These are source-derived expectations to check against both a small R1 parser
fixture and R2 external behavior:

- Numeric `param` and its decimal string equivalent select the same ID.
- Missing scalar fields default to zero/empty; supported scalar strings parse
  to the corresponding numeric value.
- Wrong scalar JSON types do not reject an otherwise valid command; they leave
  that field at its initialized default.
- Missing, null, boolean, floating-point, malformed-string, and out-of-range
  `param` values fail parsing and have no command effect.
- Unknown extra keys have no effect. JSON object key order is irrelevant;
  numeric ID, field spelling/type, and decoded value are not normalized.
- Exercise numeric and textual IDs, integer/decimal `fValue`, negative and
  boundary indices, and values that hit documented clamps. Extreme values
  whose arithmetic differs by build profile are separately characterized
  below; do not assume saturation unless source implements it.

The client logs a parse warning and does not enqueue a command when
`ParamMessage::from_json` fails. These failures must not stop the client,
produce an unrelated status, or trigger any boundary effect.

## Exhaustive `JamParam` inventory

Every current enum member appears once below. IDs are explicit fixture values,
not values to calculate from the candidate enum at test runtime. For contiguous
legacy variants, the numeric mapping is written on each row.

| ID | Member | Current client/engine route and behavior |
| ---: | --- | --- |
| 0 | `ChanGain1` | Engine: set channel 0 gain from `fValue` (legacy variant, still handled). |
| 1 | `ChanGain2` | Engine: set channel 1 gain from `fValue` (legacy variant, still handled). |
| 2 | `ChanGain3` | Engine: set channel 2 gain from `fValue` (legacy variant, still handled). |
| 3 | `ChanGain4` | Engine: set channel 3 gain from `fValue` (legacy variant, still handled). |
| 4 | `ChanGain5` | Engine: set channel 4 gain from `fValue` (legacy variant, still handled). |
| 5 | `ChanGain6` | Engine: set channel 5 gain from `fValue` (legacy variant, still handled). |
| 6 | `ChanGain7` | Engine: set channel 6 gain from `fValue` (legacy variant, still handled). |
| 7 | `ChanGain8` | Engine: set channel 7 gain from `fValue` (legacy variant, still handled). |
| 8 | `ChanGain9` | Engine: set channel 8 gain from `fValue` (legacy variant, still handled). |
| 9 | `ChanGain10` | Engine: set channel 9 gain from `fValue` (legacy variant, still handled). |
| 10 | `ChanGain11` | Engine: set channel 10 gain from `fValue` (legacy variant, still handled). |
| 11 | `ChanGain12` | Engine: set channel 11 gain from `fValue` (legacy variant, still handled). |
| 12 | `ChanGain13` | Engine: set channel 12 gain from `fValue` (legacy variant, still handled). |
| 13 | `ChanGain14` | Engine: set channel 13 gain from `fValue` (legacy variant, still handled). |
| 14 | `MasterVol` | Engine: set master level from `fValue`; audible effect belongs to T08. |
| 15 | `InputMonitor` | Engine default arm: log unknown command; no explicit behavior. |
| 16 | `Room0` | Engine default arm: log unknown command; no explicit behavior. |
| 17 | `Room1` | Engine default arm: log unknown command; no explicit behavior. |
| 18 | `Room2` | Engine default arm: log unknown command; no explicit behavior. |
| 19 | `ReverbChanOne` | Engine default arm: log unknown command; no explicit behavior. |
| 20 | `ReverbMix` | Engine default arm: log unknown command; no explicit behavior. |
| 21 | `RoomChange` | Engine: connect to `sValue` host, `iValue1` port, `iValue2` client ID; UDP oracle belongs to T06. |
| 22 | `Disconnect` | Engine: disconnect room socket and clear channel map; UDP oracle belongs to T06. |
| 23 | `HPFOn` | Engine default arm: log unknown command; no explicit behavior. |
| 24 | `HPFOff` | Engine default arm: log unknown command; no explicit behavior. |
| 25 | `ReverbOne` | Engine default arm: log unknown command; no explicit behavior. |
| 26 | `ReverbTwo` | Engine default arm: log unknown command; no explicit behavior. |
| 27 | `GetConfigJson` | Engine: emit `pedalInfo`. |
| 28 | `SetEffectConfig` | Engine: parse `sValue` JSON and change a setting on board `iValue1`, setting `iValue2`; effect/audio oracle belongs to T08. |
| 29 | `InsertPedal` | Engine: insert `sValue` pedal at `iValue2` on board `iValue1`; emit `pedalInfo`. |
| 30 | `DeletePedal` | Engine: delete position `iValue2` from board `iValue1`; emit `pedalInfo`. |
| 31 | `MovePedal` | Engine: move on board `iValue1`, from `iValue2` to rounded `fValue`; emit `pedalInfo`. |
| 32 | `LoadBoard` | Client intercept: build/load a board for `iValue1` when cast index is `< 2`, then send it to the engine; applied board emits `pedalInfo`. |
| 33 | `TuneChannel` | Engine: enable tuner index `iValue1` only when `< 2`; enabled iff `iValue2 == 1`. Status is in `levelEvent`; signal/value oracle belongs to T08. |
| 34 | `MetronomeVolume` | Engine default arm: log unknown command; no explicit behavior. |
| 35 | `SetFader` | Engine: set channel `iValue1` fade from `fValue` when index `< 24`; pan/audio oracle belongs to T08. |
| 36 | `MuteToRoom` | Engine: set outbound room mute for `iValue1` when `< 24`, based on `iValue2 == 1`; see boundary defect note below. |
| 37 | `ConnectionKeepAlive` | Engine: reset the idle-disconnect timer; long-duration oracle belongs to T10. |
| 38 | `SetBufferSize` | Engine default arm: log unknown command; no explicit behavior. |
| 39 | `ChannelMute` | Engine: set channel mute for index `< 24`, enabled iff `iValue2 == 1`; signal oracle belongs to T08. |
| 40 | `ChannelGain` | Engine: set channel gain for index `< 24` from `fValue`; signal oracle belongs to T08. |
| 41 | `MetronomeGain` | Engine: set metronome gain from `fValue`; emits later in `levelEvent`; signal oracle belongs to T08. |
| 42 | `MetronomeMute` | Engine: mute iff `iValue1 == 1`; emits later in `levelEvent`; signal oracle belongs to T08. |
| 43 | `InputGain` | Engine: if Pi lights/hardware channel exists, send hardware gain message selected by `iValue1`; otherwise no-op. T09 owns fake boundary. |
| 44 | `HeadphoneGain` | Engine: if Pi lights/hardware channel exists, send headphone gain message; otherwise no-op. T09 owns fake boundary. |
| 45 | `Count` | Engine default arm: log unknown command; enum sentinel, not a supported command. |
| 1000 | `SetAudioInput` | Client intercept: write `sValue` to `soundin.cfg`; T03 owns file oracle. |
| 1001 | `SetAudioOutput` | Client intercept: write `sValue` to `soundout.cfg`; T03 owns file oracle. |
| 1002 | `ListAudioConfig` | Client intercept: emit `audioHardware`; T03 owns safe fixture commands/output. |
| 1003 | `CheckForUpdate` | Client intercept: immediate `process::exit(-1)`; T03 owns process oracle. |
| 1004 | `RandomCommand` | Client intercept: run safe fixture command from `sValue` and emit `cmdOutput`; T03 owns fixture/process oracle. |
| 1005 | `GetPedalTypes` | Engine: emit `pedalTypes`, sourced from external `PedalBoard`. |
| 1006 | `SetUpdateInterval` | Engine: use `iValue1 * 1000` microseconds, clamp to 150,000..2,000,000, reset fallback timer; see cadence cases. |
| 9998 | `RebootDevice` | Client forwards to engine; default arm logs unknown command. No OS reboot call is present; T03 owns safe VM characterization. |
| 9999 | `ShutdownDevice` | Client intercept: immediate `process::exit(-1)`; no OS shutdown call; T03 owns process oracle. |
| 10000 | `StopAudio` | Engine: set running false; ALSA worker stops while the client process can remain alive. T03/T07 own lifecycle/PCM oracle. |

This table is the test ownership inventory, not a claim that the external UI
currently sends every ID. Comments such as “deprecated” do not override the
observed dispatch: the 0–13 legacy gain IDs still have explicit engine arms.
Likewise, unhandled IDs are captured as current log/no-op behavior, not silently
deleted from parity.

### Boundary risks to characterize, not fix in this plan

- `MuteToRoom` checks its index against 24 mixer channels but indexes a
  two-element `[bool; 2]`. An index of 2 or greater but below 24 can panic in
  the engine/audio thread. Exercise this only in the disposable VM; record
  process/thread consequences and keep it an explicit known-behavior case.
- `SetUpdateInterval` multiplies signed `iValue1` by 1000 before casting to
  `u128`. Extreme signed values can overflow in debug builds and wrap in
  optimized builds. Preserve profile-specific reference behavior; do not use
  an extreme case in a shared process if it prevents cleanup.
- Index conversion uses `i64 as usize`; negative values become very large and
  usually fail the relevant bounds check. Do not treat them as equivalent to
  index zero.
- For InputGain/HeadphoneGain, a no-hardware process proves only the no-op
  branch. Hardware-present behavior needs the T09 fake below the hardware I/O
  boundary and a production-default parity proof.

## Unit status catalogue

The engine/client statuses below are nested under a WebSocket `say` envelope
as defined by T04. The emitted status bodies are real client output; do not
reconstruct them from a candidate serializer. Top-level application status
objects use `speaker: "UnitChatRobot"` except where command-specific behavior
is explicitly captured by T03.

| Status family | Producer / trigger | External schema and ownership |
| --- | --- | --- |
| `levelEvent` | `JamEngine::build_level_event`, emitted on `update_timer` | `speaker` plus `levelEvent` object; field inventory below. |
| `pedalInfo` | `JamEngine::send_pedal_info`, on GetConfigJson, pedal edits, and accepted LoadBoard | `speaker`, `pedalInfo` array for two boards, each shaped by external `PedalBoard::as_json`; T08 pins catalog/shape. |
| `pedalTypes` | `GetPedalTypes` command | `speaker`, `pedalTypes` from external `PedalBoard::get_pedal_types`; pin dependency revision and capture. |
| `audioHardware` | Client `ListAudioConfig` | `speaker`, `audioHardware.driver`, `audioHardware.cards`; T03 fixture owns exact outputs. |
| `cmdOutput` | Client `RandomCommand` | `speaker`, string `cmdOutput`; T03 fixture owns output/exit behavior. |
| `websockPing` | Client main loop, nominal timer 2 seconds | `speaker`, object `websockPing` with boolean `isRust: true`. |

`levelEvent` field inventory:

| Path | Source shape | Unit/meaning known from source and follow-up |
| --- | --- | --- |
| `levelEvent.jamUnitToken` | string | Startup token copied into the engine; compare with T04's original registration token. |
| `levelEvent.connected` | boolean | `JamSocket::is_connected`; room connection state, not cloud/WebSocket health. |
| `levelEvent.git_hash` | string | Build hash; must match this artifact's T01 manifest. |
| `levelEvent.masterLevel`, `peakMaster` | numeric | Master output meter average/peak from external `PowerMeter`; exact unit/aggregation needs the frozen dependency source and reference characterization. |
| `levelEvent.inputLeft`, `inputRight`, `peakLeft`, `peakRight` | numeric | Input meters before pedal processing/gain; exact unit/aggregation requires `PowerMeter` provenance. |
| `levelEvent.roomInputLeft`, `roomInputRight`, `roomPeakLeft`, `roomPeakRight` | numeric | Post-pedal/pre-room-mute meter values; exact unit/aggregation requires `PowerMeter` provenance. |
| `levelEvent.leftRoomMute`, `rightRoomMute` | boolean | Outbound mute state for the two local input channels. |
| `levelEvent.inputLeftFreq`, `inputRightFreq` | numeric/value from tuner | Source labels these fields as stubs; exact semantics/units require dependency evidence. |
| `levelEvent.leftTunerOn`, `rightTunerOn` | boolean | Tuner enable flags. |
| `levelEvent.beat` | integer (`u8`) | Beat copied from most recently read UDP packet; T06 controls packet stimulus. |
| `levelEvent.metronomeMute` | boolean | Current click-track mute setting. |
| `levelEvent.metronomeGain` | numeric | Decibel conversion from click-track linear gain (`to_db`); compare source value and observed output. |
| `levelEvent.jsonTimeStamp` | integer | Constant `0`, not a wall-clock timestamp. |
| `levelEvent.midiDevice` | string | Constant `"not supported"`; MIDI event status is not emitted by current code. |
| `levelEvent.players` | array of objects | Local client entry always first; remote entries follow occupied `ChannelMap` slots. Each entry fields listed below. |

Each `players[]` entry contains `clientId`, `depth`, `level0`, `mute0`,
`fade0`, `gain0`, `peak0`, `level1`, `mute1`, `fade1`, `gain1`, `peak1`, and
`drops`. `depth` is mixer buffer depth divided by 48 samples/ms. `mute` values
are booleans; `fade` is the channel pan value (the `Fader` clamps to -1..1);
`gain` is a linear channel-strip value (the mixer converts command dB to
linear and the strip clamps 0..8). `drops` is a packet-drop count (local entry
is fixed at zero). The `level`/`peak` fields are sourced from external
`PowerMeter`; their units and averaging window must be confirmed from the
pinned dependency and reference captures before selecting tolerances.

Do not treat fields named `Freq`, `Level`, or `Gain` as proof of units.
Preserve exact JSON types, field names, constants, and array ordering; only
numeric floating-point tolerance may be applied after its oracle and unit are
documented. Any field absent from a code path must be recorded as absent, not
filled from an idealized schema.

## Case index

R2 means unmodified client process with T02/T04; R1 parser tests are
supplemental. Audio evidence requiring T07/T08 and remote-player setup requiring
T06 are labeled, not silently skipped. Expected values are source-inferred
until captured from the T01 reference.

| Case ID | Tier / priority | Stimulus and required observation |
| --- | --- | --- |
| C05-PARSE-01 | R1; R2/R3 for routing, P0 | Hand-authored numeric and numeric-string `param`; integer/string `iValue1/iValue2`; integer/decimal/string `fValue`; string `sValue`; verify decoded route. Engine effect/status requires R3/T07; client-intercepted behavior may use R2/T03. |
| C05-PARSE-02 | R1 + R2, P0 | Missing/null/boolean/float/malformed-string/unknown `param`; expect parse rejection, warning evidence, no command/status/file/audio effect, and process remains alive. |
| C05-PARSE-03 | R1 + R2, P1 | Omitted and wrong-typed scalar fields plus extra keys; compare defaulted values via independently observable benign cases, not private helper calls. |
| C05-ROUTE-01 | R2/R3, P0 | Exercise every inventory row once with literal ID/payload. Capture route class: client-special, engine-supported, hardware-boundary, or unknown/default. Engine dispatch requires a live T07 path; link effects to T03/T06/T07/T08/T09 instead of asserting private dispatcher calls. |
| C05-ROUTE-02 | R3 + T07, P1 | Send deprecated/unhandled engine commands (15–20, 23–26, 34, 38, 45, 9998) one per fresh case; characterize no state/output change and visible logs without treating names as implementation. |
| C05-INDEX-01 | R3 + T07, P1 | For `SetFader`, `ChannelGain`, `ChannelMute`, `TuneChannel`, `LoadBoard`, and `MuteToRoom`, test minimum valid, maximum valid, just-outside, negative and wrong-type index cases. Use T06 to populate remote slots where indices above 1 need external observation; T08 owns audio assertions. Record the `MuteToRoom` panic boundary. |
| C05-SEQ-01 | R3 + T07, P1 | Send pairs of update commands with an intervening status capture; verify applied order and distinguish command-level status from later level telemetry. Avoid requiring byte-identical scheduling. |
| C05-SEQ-02 | R3, P1 | Change local gain/mute/pan and outbound room mute in a controlled sequence; compare status fields and independently captured audio. T08 owns signal tolerances. |
| C05-SEQ-03 | R3 + T07, P2 | Pedal load/edit sequence, invalid board/setting input, and emitted `pedalInfo`; T08 owns exact external catalog and DSP output. |
| C05-SEQ-04 | R3 + T06/T07, P2 | Room change/disconnect and client keepalive commands; observe UDP effects and idle timer only under T06/T10 schedules. |
| C10-LEVEL-01 | R3 + T07, P0 | Capture initial/stable `levelEvent`; assert outer/nested types, complete source-owned field presence, fixed constants, token/build hash, connected state, and local player entry. |
| C10-LEVEL-02 | R3 + T06/T07, P1 | Add/remove remote peers and inspect `players[]` ordering, client IDs, two-channel fields, depth, and drops against packets; T06 owns packet oracle. |
| C10-LEVEL-03 | R3 + T08, P1 | Apply setting commands and correlate corresponding `levelEvent` fields with a separate signal capture; fail if telemetry changes without audio parity or audio changes without the expected status. |
| C10-PEDAL-01 | R3 + T07, P1 | Trigger GetConfigJson and valid/invalid pedal edits; capture both board entries and exact field/type shape from pinned `PedalBoard` revision. |
| C10-PEDAL-02 | R3 + T07, P1 | Trigger GetPedalTypes; compare captured catalogue and element shape to the pinned dependency/reference only; do not derive expected catalogue from candidate. |
| C10-ADMIN-01 | R2, P1 | Verify `audioHardware` and `cmdOutput` status families through T03 fixture scenarios; T03 owns expected command/file outputs. |
| C10-PING-01 | R2, P1 | Capture client `websockPing` through T04 raw `say` frame; verify boolean field/type and cadence under reference-calibrated tolerance. |
| C10-INTERVAL-01 | R3 + T07, P1 | Set interval with values below, at, inside, at/above maximum; timestamp observed `levelEvent`s and characterize 150 ms–2 s clamp. |
| C10-INTERVAL-02 | R3 + T07, P1 | After `SetUpdateInterval`, wait through the 10-second fallback and observe return to default 2-second refresh; record scheduler tolerance, do not accelerate unrelated audio. |
| C10-INTERVAL-03 | R1/R3 + T07, P2 | Negative and extreme `iValue1` including overflow edges; isolate debug/release behavior and ensure case supervisor can recover from panic/hang. |
| C10-STUB-01 | R3 + T07, P2 | Capture tuner-frequency fields, `jsonTimeStamp`, `midiDevice`, and local `drops`; classify TODO/constants/stubs separately from functional guarantees. |

### Comparison and readiness rules

All R2 cases start from T02's fresh snapshot with T01 artifact identity and T04
local peer readiness. A command stimulus is a literal independently authored
JSON object delivered as the outer user message's string-encoded `message`.
Use one command at a time when establishing causal status. Record its receive
event, any immediate response, next status sequence, and all external effects.

Compare raw WebSocket envelopes and bodies first; structurally compare JSON
objects without dropping fields, values, types, order-sensitive arrays, IDs, or
status families. Preserve raw frames and all numeric outputs. For numeric
telemetry, use an explicit unit/measurement oracle and repeated reference
captures; don't pick tolerances based solely on a field name. Build hash must
match its artifact manifest. Audio signal comparison is independent and owned
by T08.

Readiness requires T04 registration/room setup and T02 runner predicates. For
level status, wait for an observed `levelEvent` from the process, not a fixed
sleep. For audio/remote-player cases, require T07 PCM and/or T06 peer readiness
before stimulation. Bound each case with T02 deadlines. A crash or
`MuteToRoom` panic is a behavior outcome plus cleanup obligation, not a harness
success. Unsupported capability is `blocked`; missing journal/fixture is
`harness_error`; client/reference divergence is `behavior_mismatch`.

## Implementation work breakdown

The [T11 implementation plan](../../testing/client-suite-implementation.md) consolidates
these proposed paths; they are not implemented test files.

| Work item | Proposed path | Dependencies | Acceptance |
| --- | --- | --- | --- |
| T05-I1: frozen command fixture catalogue | `tools/client-regression/oracles/sound-commands.json` | T01 reference; source audit | Contains every `JamParam` exactly once with literal numeric ID, canonical hand-authored payload, source route, and owner case; a checker flags missing/duplicate IDs without importing product enum. |
| T05-I2: parser matrix | `tools/client-regression/cases/commands/parser/` | T02/T04 for R2; R1 may be independent | Valid/coercion/default/error cases run through actual incoming payload path; malformed IDs produce no external effect. |
| T05-I3: routing and state cases | `tools/client-regression/cases/commands/routing/` | T02/T04; T03/T06/T07/T08/T09 for their boundary oracles | Every ID's route is exercised; supported state changes are observed at an external surface; all unhandled/default arms remain characterized. |
| T05-I4: level status oracle | `tools/client-regression/oracles/level-event.schema.json`, `tools/client-regression/cases/status/level_event/` | T01/T02/T04; T06/T07 for remote entries; pinned `pedal-board` source | Captures all source-owned fields/types and field provenance; resolves units from source/reference; does not accept a missing/renamed field or compute expected output with candidate code. |
| T05-I5: pedal status oracle | `tools/client-regression/cases/status/pedals/` | T01/T02/T04; locked external dependency; T08 | `pedalInfo`/`pedalTypes` structures are frozen from reference and independently checked against the selected dependency source; DSP behavior remains separate. |
| T05-I6: interval/fallback cases | `tools/client-regression/cases/status/cadence/` | T02/T04; stable clock; T10 for longer-run integration | Records source refresh bounds and 10-second fallback with event timestamps; preserves real ALSA pacing and profile-specific overflow behavior. |

## Open evidence and unresolved ownership

- `PowerMeter` and `Tuner` are provided by `pedal-board`; pin its exact commit
  per T01 and read the matching source before stating field units/aggregation.
- `PedalBoard::as_json` and `get_pedal_types` also come from that dependency.
  Their exact schema/catalogue is not in this repository; reference capture
  and dependency source are required.
- `RoomChange`, `Disconnect`, `ConnectionKeepAlive`, and remote-player status
  need T06/T10 schedules. T05's owner table does not claim their network/timer
  behavior is complete.
- `InputGain`/`HeadphoneGain` need T09's simulated hardware boundary; no-Pi
  no-op behavior cannot establish the hardware branch.
- `MasterVol`, gain/mute/pan, pedals, tuner values, and metronome need T08
  signals where functional audio effect is claimed. Status alone is not a
  parity oracle.
- WebSocket contract capture uses T04. The external server/UI's command schema
  remains unavailable and is not certified by this Rust-client test plan.
- Numeric IDs are source-derived from `JamParam`; acquire reference traces
  before freezing expected results and never make changes to production code
  as part of this planning work.

## Related docs

- [Suite architecture](../../testing/client-regression.md): parity and no-implementation-
  derived-oracle rules.
- [Coverage map](../../testing/client-regression-coverage.md): C05/C10 area owners.
- [Control-plane spec](../../../architecture/control-plane.md): parse/route/status
  ownership and external protocol boundary.
- [Cloud/WebSocket cases](client-cloud-websocket-cases.md): real client
  message-envelope injection and raw outgoing status capture.
- [CLI/config/admin cases](client-config-admin-cases.md): T03 special routes.
- [Planning tasks](client-regression-planning.md): T05 handoff.
- [Implementation plan](../../testing/client-suite-implementation.md): shared command/status
  case routes and integration order.
