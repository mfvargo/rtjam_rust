# Control plane

## Purpose and scope

Cover rtjam-nation registration/keepalive adapters, token-named WebSocket chat,
external command decoding, and telemetry routing. The external web UI/API
implementation is not in this repository. Audio/recording/hardware specs own
command effects; this spec owns the local transport and contract map.

## Architecture and ownership

`JamNationApi` maintains a component token and wraps blocking HTTP calls.
`JamNationApiTrait` exposes a small registration seam used by client tests;
it is not the full service interface.

`Room` owns the WebSocket connection, chat-room state, message IDs, and wire
envelopes. `websocket_thread` owns reconnection and relays nested JSON messages
through channels. `WebsockMessage` is an internal Chat/API enum; its direct
Serde representation is not the production envelope sent by `Room`.

Client and broadcast coordinators decode distinct numeric command families.
Do not merge them merely because their field names resemble each other.

## Important flows and contracts

### Registration and chat

The client registers a jam unit and waits for its token. The server registers
a broadcast unit and activates an audio room, then uses the returned room
token as its chat-room name. Separate workers ping the service and may
forget/reacquire component tokens.

REST adapter calls include `jamUnit`, `jamUnit/ping`, `broadcastUnit`,
`broadcastUnit/ping`, and `room`. Arguments include token/device/build metadata.
Current HTTP helpers turn server-error responses into empty JSON objects; a
successful function result is not proof of successful remote registration.

`Room::join_room` requests creation, sleeps, sends `roomAdd`, and sets local
state to Inside. This is not an acknowledged-join state machine.
Chat becomes a `say` envelope with the body serialized into a message string;
API messages become `action` envelopes. Primus ping housekeeping is handled
separately. Incoming `context == "user"` messages are parsed again from their
string body before reaching a coordinator.

The WebSocket worker reconnects after read failures/connection failures.
It captures the token passed at startup; this pass did not establish
propagation of tokens refreshed later by a ping worker. Write failures and
channel failures are not uniformly propagated to process supervision.

### Commands and status

Both parsers accept numeric or numeric-string `param`, parse supported scalar
fields, and supply initial zero/empty values for omitted fields. An enum member
existing does not imply a dispatcher implements its behavior.

| Surface | Decode owner | Behavior/status owner |
| --- | --- | --- |
| Sound command: `param`, `iValue1`, `iValue2`, `fValue`, `sValue` | `ParamMessage` / `JamParam` | Client intercepts device/admin/board-load commands; other commands reach `JamEngine::process_param_command` |
| Room command: `param`, `iValue1`, `fValue`, `sValue` | `RoomCommandMessage` / `RoomParam` | Server coordinator owns record/catalog routing; audio worker owns mode/tempo; playback worker owns play/stop/seek |
| Unit status | Engine/client producers | `levelEvent`, `pedalInfo`, `pedalTypes`, hardware/admin responses, and client room ping; speaker `UnitChatRobot` |
| Room status | Server/audio/playback producers | Recording/playback/catalog status, mode/tempo/latency, and packet statistics; speaker `RoomChatRobot` for chat status |

Numeric enum ordering, including deprecated entries, is an external contract.
The [T05 command/status plan](../work-items/archive/testing/client-command-status-cases.md)
provides a source-derived inventory of every sound `JamParam` and its current
route; it is not evidence of the external UI's intended contract or a runtime
parity result. The broadcast command family remains a separate A08
investigation. The client also has administrative process/file/command-
execution routes; their safe external cases are in
[T03](../work-items/archive/testing/client-config-admin-cases.md).

## Change guidance

- Change envelopes in `Room`, reconnect/channel policy in the WebSocket worker,
  decoding in the relevant message type, and execution in the dispatch owner.
- For a new command or field, trace parse -> coordinator -> worker/engine ->
  status producer. Preserve external spelling/IDs unless coordinating a change.
- Do not use mocked enum round-tripping as evidence of production wire shape.
- Distinguish service pings, UI connection keepalive, chat housekeeping, and
  audio-room membership expiry; they drive different state.
- External authentication, authorization, and service persistence cannot be
  specified conclusively from these client adapters alone.

## Implementation map

| Task/behavior | Primary owner or caller |
| --- | --- |
| HTTP arguments/endpoints/component token | [jam_nation_api.rs](../../src/common/jam_nation_api.rs) `JamNationApi`, `JamNationApiTrait`, `build_def_args`, `get`, `put`, `post` |
| Client registration/service ping | [client.rs](../../src/sound/client.rs) `init_api_connection`, `jam_unit_ping_thread` |
| Broadcast registration/room activation | [broadcast_server.rs](../../src/server/broadcast_server.rs) `run` |
| Broadcast service ping/re-registration | [ping_thread.rs](../../src/server/ping_thread.rs) `broadcast_ping_thread` |
| WebSocket connection/room/envelopes/Primus | [room.rs](../../src/common/room.rs) `Room`, `join_room`, `send_message`, `get_message` |
| Reconnect/nested JSON/channel transport | [websocket.rs](../../src/common/websocket.rs) `websocket_thread`, `WebSocketThreadFn` |
| Internal outgoing enum | [websock_message.rs](../../src/common/websock_message.rs) `WebsockMessage` |
| Sound numeric command decoding | [param_message.rs](../../src/sound/param_message.rs) `JamParam`, `ParamMessage::from_json`, `as_json` |
| Sound admin/device/board-load execution | [client.rs](../../src/sound/client.rs) `handle_websocket_messages`, `make_audio_config`, `run_a_command`, `write_string_to_file` |
| Sound audio command execution/status | [jam_engine.rs](../../src/sound/jam_engine.rs) `process_param_command`, `build_level_event`, `send_pedal_info` |
| Room numeric command decoding | [cmd_message.rs](../../src/server/cmd_message.rs) `RoomParam`, `RoomCommandMessage::from_json`, `as_json` |
| Room routing/status producers | [broadcast_server.rs](../../src/server/broadcast_server.rs) `run`; [audio_thread.rs](../../src/server/audio_thread.rs) `run`; [playback_thread.rs](../../src/server/playback_thread.rs) `run` |
| Standalone WebSocket diagnostic | [darius.rs](../../examples/darius.rs); external connection example, not product orchestration |

## Deeper analysis

[A07](../work-items/architecture/next-analysis.md#a07-registration-websocket-and-token-lifecycle) completes
transport/token/error-state analysis.
[A08](../work-items/architecture/next-analysis.md#a08-command-and-telemetry-contracts) enumerates both
command families and the emitted status shapes.

## Related docs

- [Sound client](sound-client.md), [broadcast server](broadcast-server.md),
  [recording and playback](recording-and-playback.md): execution ownership.
- [Runtime and development](runtime-and-development.md): URL defaults and
  process/service behavior.
- [Hardware control](hardware-control.md): hardware-message effects.
- [Client cloud/WebSocket cases](../work-items/archive/testing/client-cloud-websocket-cases.md):
  hermetic local-peer cases based on the Rust client's observed wire behavior.
- [Client command/status cases](../work-items/archive/testing/client-command-status-cases.md):
  source-derived sound ID inventory and telemetry observations; not an external
  service contract.
