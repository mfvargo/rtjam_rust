# Sound client

## Purpose and scope

Cover client orchestration, audio-backend callbacks, and `JamEngine` integration
of local input, network audio, effects, tuning, and monitoring. Mixer algorithms,
packet layout, UI message schemas, and codec registers have separate owners.
This first pass verifies principal call paths, not real-time safety or complete
backend recovery.

## Architecture and ownership

`client::run` is the coordinator. It loads settings, registers the unit, starts
WebSocket and optional hardware workers, constructs the engine/channels, starts
the selected audio backend, and starts a service-ping worker.

`JamEngine` is moved into the JACK worker or borrowed by the ALSA worker.
Its audio-side state includes the UDP socket/messages, mixer, channel map,
two pedal boards, tuners, meters, connection timers, and outbound mute flags.
The client coordinator sends `ParamMessage` commands and replacement boards,
and relays engine status to WebSocket chat.

`SoundCallback` defines processing boundaries. ALSA accepts this trait;
the current JACK worker accepts `JamEngine` directly and additionally forwards
MIDI events. The MIDI forwarding method is presently a stub.

## Important flows and contracts

### Startup and callbacks

Registration retries until a token exists before audio startup. Hardware
initialization is followed by a fixed one-second sleep, not a readiness
handshake. ALSA is launched with a requested maximum thread priority; successful
thread creation is not proof that the scheduling request succeeded.

JACK registers/connects audio ports and calls input processing followed by mix
retrieval in its callback. ALSA configures two-channel signed-16-bit PCM at a
requested 48 kHz, reads 128-frame input blocks, and can pull multiple output
blocks according to playback availability. Do not assume one output pull per
input call on both backends.

The JACK worker retries initial client acquisition, but its activated path
enters an indefinite sleep loop. Shutdown notifications log events; recovery
after an active JACK server stops is not implemented as a demonstrated restart
flow. ALSA has PCM recovery calls, not a documented device hotplug guarantee.

### Engine frame path

`process_inputs` sets time, sends due status, checks idle disconnect, polls a
command and replacement board, drains network input, then processes/sends local
audio. `get_playback_data` pulls the stereo mix.

Local input is metered and tuned, passed through its pedal board, then metered
again. Processed audio goes to local mixer strips 0/1 unless `no_loopback` is
set. Outbound room mute is applied after local monitoring is queued: it sends
silence without muting that local monitoring path. The packet is then encoded
and offered to the UDP socket.

Received packets provide beat/server time; packets with audio are mapped by
client ID and appended to paired mixer strips. Header-only responses update
timing/beat without allocating a remote channel.

### Effects boundary

Board loading parses JSON into a replacement `PedalBoard` on the coordinating
thread and sends it to the engine. Insert/delete/move/change-setting commands
operate on engine-owned boards. Pedal algorithms, factories, JSON semantics,
meters, and tuner internals are supplied by the external dependency; their
implementation cannot be mapped from this tree alone.

### Connection and status

Room-change/disconnect commands control `JamSocket` and the channel map.
UI keepalive resets the engine's idle-disconnect timer. Engine telemetry is
separate from service pings and WebSocket housekeeping.

## Change guidance

- Put non-audio device/admin routing in the client coordinator, and audio-state
  mutations in the engine or the smallest existing DSP/mixer owner.
- Use [mixing and buffering](mixing-and-buffering.md) for gain/pan/buffer changes;
  both server mixers reuse these primitives.
- Preserve local-monitor versus outbound-room-mute semantics.
- Do not claim callbacks are allocation-free: the observed path creates
  vectors/JSON and calls dependency methods. Queue pressure, timing arithmetic,
  bounded work, and error propagation need deeper investigation.
- `StopAudio` changes engine state, but backend termination differs. Thread
  handles and local error logging are not a process-wide supervision strategy.
- Coordinate command/telemetry changes with the [control plane](control-plane.md);
  do not renumber the external command contract casually.

## Implementation map

| Task/behavior | Primary owner or adapter |
| --- | --- |
| Client startup/channel/thread construction | [client.rs](../../src/sound/client.rs) `run`, `init_api_connection`, `init_websocket_thread`, `init_hardware_control` |
| Main-thread command/status routing | [client.rs](../../src/sound/client.rs) `run_main_loop`, `handle_websocket_messages`, `handle_status_messages` |
| Start selected backend | [client.rs](../../src/sound/client.rs) `start_alsa_thread`, `start_jack_thread` |
| Callback contract | [sound.rs](../../src/sound.rs) `SoundCallback` |
| JACK ports/callback/notifications | [jack_thread.rs](../../src/sound/jack_thread.rs) `run`, `Notifications` |
| ALSA PCM/conversion/read-write pumping | [alsa_thread.rs](../../src/sound/alsa_thread.rs) `run`, `OutputBuffer`, `open_record_dev`, `open_playback_dev`, `write_samples_io` |
| Frame ordering/local effects/monitoring/mute | [jam_engine.rs](../../src/sound/jam_engine.rs) `process_inputs`, `get_playback_data`, `send_my_audio` |
| Room connection/network ingestion | [jam_engine.rs](../../src/sound/jam_engine.rs) `connect`, `disconnect`, `read_network`; [JamSocket adapter](../../src/sound/jam_socket.rs) |
| Board replacement and effect commands | [client.rs](../../src/sound/client.rs) `handle_websocket_messages`; [jam_engine.rs](../../src/sound/jam_engine.rs) `check_pedal_board`, `process_param_command` |
| Status/pedal/tuner/MIDI surfaces | [jam_engine.rs](../../src/sound/jam_engine.rs) `build_level_event`, `send_pedal_info`, `send_midi_event` |
| ALSA diagnostic executable | [alsa_io.rs](../../examples/alsa_io.rs); bypasses full registration/orchestration |
| Dependency ownership/sample board guidance | [Cargo.toml](../../Cargo.toml) `pedal-board`; [pedals.md](../pedals.md), [sample board JSON](../pedal_sample.json); not an in-tree algorithm spec |

## Deeper analysis

- [A02](../work-items/architecture/next-analysis.md#a02-client-lifecycle-and-audio-backends): exact startup,
  recovery, termination, and device/callback contracts.
- [A03](../work-items/architecture/next-analysis.md#a03-engine-input-effects-and-monitoring): engine
  integration and effect dependency boundary.
- [A06](../work-items/architecture/next-analysis.md#a06-audio-timing-and-resource-boundaries): measured versus
  source-inferred timing/resource constraints.

## Related docs

- [Runtime and development](runtime-and-development.md): CLI/config/service setup.
- [Mixing and buffering](mixing-and-buffering.md): monitoring output owners.
- [Audio transport](audio-transport.md): packet/socket contracts.
- [Control plane](control-plane.md) and [hardware control](hardware-control.md):
  command ingress, status egress, and hardware messages.
