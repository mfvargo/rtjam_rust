# Audio transport

## Purpose and scope

Cover the shared UDP packet representation, socket adapters, and
timestamp/sequence/statistics ownership. Room policy, DSP, WebSocket commands,
and packet-file lifecycle are outside this scope. This is a verified wire-owner
map, not a complete compatibility or malformed-input specification.

## Architecture and ownership

`JamMessage` owns the packed byte representation and float/audio conversion.
`sock_with_tos::new` creates/binds an IPv4 UDP socket with TOS `0x10`.
`JamSocket` adds client destination/connection state and nonblocking I/O.
The broadcast audio worker uses the shared socket constructor directly;
it does not use `JamSocket`.

There is no reliable ordered transport layer here. Sequence tracking is
statistics, not an implemented retransmission or packet-reordering mechanism.

## Important flows and contracts

### Packet surface

The buffer capacity is 1024 bytes and the header is 28 bytes. The byte layout
is defined by accessors in `JamMessage`, not by the historical C comment.

| Bytes | Field | Current writer/meaning |
| --- | --- | --- |
| 0 | channel | Accessor exists; currently documented as unused |
| 1 | sample rate | Client socket writes zero; not negotiated sample-rate support |
| 2 | audio chunks | 32-byte chunk count used by packet-file reading |
| 3 | beat | Broadcast metronome |
| 4..11 | server time | Broadcast timestamp, returned in later client packets |
| 12..19 | client timestamp | Client send-time timestamp |
| 20..23 | client ID | Client identity; synthetic IDs also used by server mixers |
| 24..27 | sequence number | Client or synthetic-stream counter |

Multi-byte header fields use network byte order. Encoded audio stores all
samples of channel one, then all samples of channel two, as offset unsigned
16-bit values in network byte order. The encoder clamps/scales input and the
decoder reverses it approximately; do not specify lossless float round-tripping.

Header-only packets are meaningful server responses. `is_valid` checks minimum
header length and even byte length, not every capacity, channel-shape, or
semantic condition. Complete bounds and format compatibility remain open.

### Socket and forwarding ownership

The engine binds the client socket on port `9991`. `connect` records a
destination and ID rather than establishing an OS UDP connection or a network
handshake. `send` writes sample-rate/ID/sequence/client-time fields.
`recv` receives a datagram and sets its length; it does not check the sender
against the configured destination.

The server updates server time/beat. In separate mode it sends full packets
to other recipients and only the header to the originating address.
In mix mode a `RoomMixer` packet is sent to all recipients. See the
[server spec](broadcast-server.md) before changing forwarding behavior.

### Timing and statistics

`common::get_micro_time` uses wall-clock `SystemTime` since the Unix epoch.
`MicroTimer` uses caller-provided microsecond values, strict expiration
comparison, reset, and advance operations. It is not a monotonic-clock wrapper.

`Player` supplies shared expiry, sequence-discontinuity counts, arrival
statistics, and filtered loop-time measurements. Server membership keys by
socket address; client channel assignment keys by client ID. These identities
must not be conflated.

ALSA, room mixing, and playback encode 128-frame/48 kHz assumptions in several
places. JACK follows the active server's callback size/rate; reading a
notification is not an implemented resampling contract.

## Change guidance

- Keep wire-layout changes in `JamMessage`, with UDP and packet-file consumers
  considered together. Do not change the 32-byte chunk field in isolation.
- Preserve header-only timing replies unless intentionally revising both
  ends of the protocol.
- Treat sequence wraparound, malformed lengths, oversized frames, clock jumps,
  and synthetic-ID collisions as analysis questions, not solved guarantees.
- Shared socket construction currently unwraps setup failures; avoid assuming
  every socket error is returned through `BoxError`.

## Implementation map

| Task/behavior | Primary owner or consumer |
| --- | --- |
| Header layout, packet length, audio conversion | [jam_packet.rs](../../src/common/jam_packet.rs) `JamMessage`, `JAM_HEADER_SIZE`, `JAM_BUF_SIZE` |
| IPv4 bind/TOS/error boundary | [sock_with_tos.rs](../../src/common/sock_with_tos.rs) `new` |
| Client destination/send/receive state | [jam_socket.rs](../../src/sound/jam_socket.rs) `JamSocket` |
| Client packet ingestion and echoed server time | [jam_engine.rs](../../src/sound/jam_engine.rs) `read_network`, `send_my_audio` |
| Server validation/header mutation/forwarding | [audio_thread.rs](../../src/server/audio_thread.rs) `run` |
| Clock/timer/statistics primitives | [common.rs](../../src/common.rs) `get_micro_time`; [stream_time_stat.rs](../../src/common/stream_time_stat.rs) `MicroTimer`, `StreamTimeStat` |
| Player expiry/sequence/arrival/loop statistics | [player.rs](../../src/common/player.rs) `Player`, `EXPIRATION_IN_MICROSECONDS`, `EMPTY_SLOT`, `MAX_LOOP_TIME` |
| Membership/ID adaptation | [player_list.rs](../../src/server/player_list.rs) `update_player`; [channel_map.rs](../../src/sound/channel_map.rs) `get_loc_channel` |
| Synthetic packet streams | [room_mixer.rs](../../src/server/room_mixer.rs) `get_a_packet`; [playback_mixer.rs](../../src/server/playback_mixer.rs) `get_a_packet` |
| File-format consumer | [packet_stream.rs](../../src/common/packet_stream.rs) `PacketWriter`, `PacketReader`; contracts owned by [recording spec](recording-and-playback.md) |

## Deeper analysis

[A05](../work-items/architecture/next-analysis.md#a05-packet-and-udp-compatibility) completes wire/length/
identity compatibility.
[A06](../work-items/architecture/next-analysis.md#a06-audio-timing-and-resource-boundaries) maps timing,
queue pressure, and scheduling assumptions.

## Related docs

- [Sound client](sound-client.md) and [broadcast server](broadcast-server.md):
  packet production/consumption.
- [Recording and playback](recording-and-playback.md): shared packet bytes on disk.
- [Mixing and buffering](mixing-and-buffering.md): audio after packet decode.
