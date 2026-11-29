# Broadcast server

## Purpose and scope

Cover server orchestration, UDP recipient membership, separate/mixed room
delivery, latency statistics, and tempo. Packet representation, command schemas,
and recording/playback lifecycle have separate specs. This is not a complete
room admission, scalability, or uninterrupted-delivery guarantee.

## Architecture and ownership

`broadcast_server::run` loads defaults, registers/activates a room, creates
channels, and starts WebSocket, playback, UDP audio, and service-ping workers.
Its main thread dispatches commands, drains recording packets, operates the
catalog/writer, emits transport/catalog status, and checks a local-time restart.

The audio worker owns its UDP socket, `PlayerList`, `RoomMixer`, `Metronome`,
and mode/cadence state. `PlayerList` tracks recipients by socket address;
it does not use client IDs as its membership key. `RoomMixer` adapts packets
to reusable sound mixing primitives; it is not a second DSP implementation.

## Important flows and contracts

### Membership and packet handling

The audio worker reads UDP with a timeout, prunes recipients, emits due status,
and processes an accepted packet. Validation uses `JamMessage::is_valid` and
`PlayerList::is_allowed`; the latter currently returns true for every ID.
This is not implemented authorization based on the external service.

Recipient updates refresh a matching address or append a new player.
`Player::is_old` defines roughly one-second silence expiry. The recipient
vector has no explicit admission cap here, while the reusable mixer has a
finite ID-to-channel map. Those capacities are separate.

The server measures a loop-time sample from an echoed server timestamp,
updates player statistics, and stamps the packet with current server time
and metronome beat.

### Separate and mixed mode

Default `room_mode` is separate; the startup string `mix` selects mixing.
`SwitchRoomMode` toggles the current Boolean mode rather than setting a named
mode directly.

- **Separate:** forward the incoming full packet to every other address; send
  only the header to the originating address. Local monitoring is client-owned.
- **Mixed:** append the packet to `RoomMixer`, pull due 128-frame mixed packets,
  and send that synthetic stream to all recipients, including the sender.
  Self-audio handling is therefore not identical to separate mode.

Room mixing and playback queue draining occur inside successful incoming-packet
handling. Do not describe them as independently serviced output on a silent
UDP room. Socket timeout handling resets the room-mix timer.

### Tempo, telemetry, and restart

`Metronome` computes a four-beat cycle from wall-clock microseconds and its
tempo interval. Beat travels on audio headers; clients render their own clicks.
The audio worker emits mode, tempo, latency, and an update counter, and queues
expired-player statistics as API messages. Recording/playback status is emitted
by other owners.

The coordinator checks for a local-time restart at 02:07:08 and exits when the
comparison matches. Restart relies on the service/process environment; it is
not a worker-level recovery mechanism.

## Change guidance

- Put recipient/mode/forwarding changes in the audio worker or `PlayerList`;
  put record/catalog/play routing in the coordinator/playback owners.
- Preserve the distinction between UDP recipient identity and mixer client IDs.
- Mixed output uses synthetic ID `40002`; recording playback uses `40001`.
  Their relationship to external client-ID allocation has not been verified.
- For delivery timing changes, review packet-arrival gating and timeouts, not
  just frame constants. For mixer changes, use the shared primitive owner.
- A parsed `RoomParam` is not necessarily implemented: the audio worker handles
  mode/tempo, while unsupported commands may log an error or be ignored elsewhere.

## Implementation map

| Task/behavior | Primary owner or adapter |
| --- | --- |
| Registration/startup/thread/channel topology | [broadcast_server.rs](../../src/server/broadcast_server.rs) `run` |
| Main command dispatch/recording status/restart | [broadcast_server.rs](../../src/server/broadcast_server.rs) `run`, `restart_time` |
| UDP handling/mode/forwarding/record-play handoffs | [audio_thread.rs](../../src/server/audio_thread.rs) `run` |
| Address-based membership/admission/stats queue | [player_list.rs](../../src/server/player_list.rs) `PlayerList`, `is_allowed`, `update_player`, `prune` |
| Shared expiry and packet/latency tracking | [player.rs](../../src/common/player.rs) `Player::update`, `is_old` |
| Live packet-to-mix adapter/synthetic stream | [room_mixer.rs](../../src/server/room_mixer.rs) `RoomMixer::add_a_packet`, `get_a_packet` |
| Tempo/beat computation | [metronome.rs](../../src/server/metronome.rs) `Metronome` |
| Server numeric command type | [cmd_message.rs](../../src/server/cmd_message.rs) `RoomCommandMessage`; decoding contract in [control plane](control-plane.md#commands-and-status) |
| Service keepalive | [ping_thread.rs](../../src/server/ping_thread.rs) `broadcast_ping_thread` |
| Playback scheduling adapter | [playback_thread.rs](../../src/server/playback_thread.rs) `run`; lifecycle in [recording spec](recording-and-playback.md) |

## Deeper analysis

[A09](../work-items/architecture/next-analysis.md#a09-room-membership-modes-and-tempo) completes membership,
mode transitions, delivery gating, and beat behavior.
[A06](../work-items/architecture/next-analysis.md#a06-audio-timing-and-resource-boundaries) evaluates shared
timing/queue boundaries. Recording lifecycle is assigned separately.

## Related docs

- [Audio transport](audio-transport.md): packet validation/header/timestamp owners.
- [Mixing and buffering](mixing-and-buffering.md): reused room-mix primitives.
- [Recording and playback](recording-and-playback.md): coordinator/worker handoffs.
- [Control plane](control-plane.md) and [runtime and development](runtime-and-development.md):
  service registration, commands, and deployment.
