# RTJam: agent start here

RTJam carries low-latency, two-channel audio between musicians over UDP.
This repository supplies a Rust library, a sound-device client, a room
broadcast server, recording/export tools, and Raspberry Pi hardware support.
The rtjam-nation web UI and service are external; this is not their source tree.

**Status:** product-source baseline `d8c81d1` has been verified unchanged
through `f5ad3e1`. The standalone regression runner is a tracked, separate
package with fixture-only execution, synthetic audio probes and experimental
single-client hold and streaming cases. Its
exact state and offline test results are recorded in its
[current-state spec](architecture/client-regression-runner.md).
Paths and principal flows are code-verified; behavioral, platform, and
runtime-performance claims are qualified in their owning specs. `v2` is the
documentation branch, not a new feature contract.

## How to use this map

1. Match the task below and load only that spec or its named section.
2. Start at the implementation-map row for the behavior. Read the owner before
   its adapters or callers.
3. Follow a related spec only when the task crosses that boundary. These links
   are conditional dependencies, not a required reading list.
4. Do not load the analysis backlog, hardware installation guides, diagnostic
   examples, dependency sources, or generated output unless the task needs them.
5. If the map does not resolve ownership, perform a targeted search and record
   the missing route. The map is a starting point, not permission to skip
   directly dependent callers, tests, or contracts.

Active plans and completed work-item records live under
[`work-items/`](work-items/). Work-item completion includes updating the
authoritative current-state docs before archiving the task; plans describe
proposed work, not current behavior.

## System boundaries

- **Sound client:** audio callbacks own `JamEngine`, its UDP socket, pedal
  boards, channel map, and monitoring mix. The main client thread relays
  commands and telemetry; optional hardware and service-ping threads are separate.
- **Broadcast server:** an audio worker owns UDP recipients and room mode.
  The coordinating thread owns recording/catalog operations; a playback worker
  mixes saved packets and queues them for the audio worker.
- **Control plane:** registration uses rtjam-nation REST calls; a token-named
  WebSocket chat room carries UI commands and status. This is distinct from the
  UDP audio room.
- **Shared boundaries:** the packet codec, player/statistics types, and mixer
  primitives are reused across components. Pedal algorithms and several DSP
  helpers belong to the external `pedal-board` dependency.

## Task router

| Task or symptom | Read | Start in code |
| --- | --- | --- |
| Client regression environment, ALSA parity coverage, or test-plan handoffs | [Runner current state](architecture/client-regression-runner.md); [client regression work items](work-items/testing/client-regression.md) | [Standalone runner](../tools/client-regression/runner); experimental single-client hold and streaming cases, general execution remains incomplete |
| Build, CLI, configuration, service launch, updates, or test selection | [Runtime and development](architecture/runtime-and-development.md) | [entrypoints](../examples), [manifest](../Cargo.toml), [configuration](../src/common/config.rs) |
| Client startup, thread lifecycle, JACK/ALSA callbacks, or stopping audio | [Sound client](architecture/sound-client.md) | [client orchestration](../src/sound/client.rs), then the named backend |
| Local monitoring, outbound mute, tuning, pedal loading, or effect integration | [Sound client](architecture/sound-client.md) | [JamEngine](../src/sound/jam_engine.rs); algorithms are external |
| Mixer gain/pan/mute, channel assignment, jitter, or click rendering | [Mixing and buffering](architecture/mixing-and-buffering.md) | [Mixer](../src/sound/mixer.rs), [ChannelMap](../src/sound/channel_map.rs), [JitterBuffer](../src/sound/jitter_buffer.rs) |
| UDP packet layout, encoding, socket behavior, or timestamp/sequence meaning | [Audio transport](architecture/audio-transport.md) | [JamMessage](../src/common/jam_packet.rs), [JamSocket](../src/sound/jam_socket.rs) |
| Registration, REST calls, WebSocket envelopes, reconnect, or token lifecycle | [Control plane](architecture/control-plane.md) | [JamNationApi](../src/common/jam_nation_api.rs), [Room](../src/common/room.rs), [WebSocket worker](../src/common/websocket.rs) |
| Sound command IDs/payloads or telemetry fields | [Control plane: Commands and status](architecture/control-plane.md#commands-and-status); regression planning in [T05](work-items/archive/testing/client-command-status-cases.md) | [ParamMessage](../src/sound/param_message.rs), [client routing](../src/sound/client.rs), [engine dispatch](../src/sound/jam_engine.rs) |
| Room command IDs/payloads | [Control plane: Commands and status](architecture/control-plane.md#commands-and-status) | [RoomCommandMessage](../src/server/cmd_message.rs), [server routing](../src/server/broadcast_server.rs) |
| Server forwarding, membership, separate/mixed mode, latency, or tempo | [Broadcast server](architecture/broadcast-server.md) | [audio worker](../src/server/audio_thread.rs), [PlayerList](../src/server/player_list.rs), [RoomMixer](../src/server/room_mixer.rs) |
| Record/save/delete/list, dump format, seek/playback, WAV, or CSV | [Recording and playback](architecture/recording-and-playback.md) | [packet files](../src/common/packet_stream.rs), [catalog](../src/common/recording.rs), [PlaybackMixer](../src/server/playback_mixer.rs) |
| GPIO lights, codec gain, knobs/ADC, or I2S overlay selection | [Hardware control](architecture/hardware-control.md) | [hardware worker](../src/hw_control/hw_control_thread.rs), [CodecControl](../src/hw_control/codec_control.rs) |
| Timing/resource investigation across audio paths | Start with the affected sound, mixing, or server spec; then [Audio transport](architecture/audio-transport.md#timing-and-statistics) if shared timing is implicated | [MicroTimer/StreamTimeStat](../src/common/stream_time_stat.rs); callback/worker owner above |
| Completing specifications or assigning deeper investigations | [Next analysis work items](work-items/architecture/next-analysis.md) | Bounded investigation cards; current behavior remains in the architecture specs |

## Authority and maintenance

Use this map and its linked area specs as the source of truth for repository
ownership, navigation, and documented current behavior at the stated source
baseline. Implementation defines behavior; older prose may describe intent or
an earlier version. The archived [Pi setup guide](work-items/archive/deployment/Pi%2064bit%20aarch64%20setup.md)
is historical, and the [Pi launcher](pi-scripts/jackrun.bash) currently invokes
ALSA, not JACK.

Keep one primary owner for each contract in the area specs. Link to it from
other areas instead of copying it. Update this router and the affected spec
when behavior, ownership, source paths, or validation requirements change.
Label proposals separately from observed behavior, and route unresolved claims
to an analysis task rather than inventing guarantees.
