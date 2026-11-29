# Recording and playback

## Purpose and scope

Cover server recording/catalog commands, packet dumps, playback/seek, and
offline WAV/CSV tools. UDP forwarding, wire layout, and shared mixer math have
other owners. These paths exist in Rust despite the older README claim that
recording commands have not been ported; existence is not a tested completeness
claim.

## Architecture and ownership

The broadcast coordinator owns `PacketWriter` and `RecordingCatalog`.
The audio worker queues accepted incoming packets for recording and consumes
playback packets. A playback worker owns `PlaybackMixer`, whose optional
`PacketReader` feeds the shared channel map/mixer.

The dump is a sequence of packet bytes, not a WAV container. `PacketWriter`
and `PacketReader` own disk framing and seek/time interpretation; `JamMessage`
owns individual packet representation.

## Important flows and contracts

### Record and catalog

Startup requires a `recs` directory and creates/truncates `audio.dmp` relative
to the working directory. `Record` replaces the writer and enables writing;
`Stop` disables recording, refreshes the catalog, and also stops playback.
`SaveRecording` copies the dump into the catalog and replaces the dump writer.
An empty delete target replaces the dump; a nonempty target goes to catalog
deletion. These are distinct operations, not one transactional file API.

The audio worker queues the received, server-stamped packet rather than the
room's outgoing mix. The coordinator drains that queue even when the writer
is disabled. Catalog refresh/list/status and copy/delete behavior have different
error/refresh paths; complete consistency guarantees are not established.

`PacketWriter` writes only while enabled and below its pre-write size threshold.
Its 1 GiB limit is a check before the next write, not proof of an exact
maximum file size or an automatic stopped-status transition.

### File framing

The reader reads a header, then uses the audio-chunk field times 32 for audio
length. Position/seek accounting also assumes fixed 540-byte chunks
(28-byte header plus 512-byte audio). The writer writes the message's actual
send length. Typical 128-frame stereo packets match that size, but arbitrary
frame sizes and malformed/truncated dumps require compatibility analysis.

### Playback

Playback remaps recorded client IDs into paired mixer channels and emits
128-frame synthetic packets with ID `40001`. The worker schedules around
2,667-microsecond frame intervals, processes Play/Stop/Seek, and emits status.
Play clamps its initial percentage; seek follows a different conversion path.

File timestamps are aligned to current wall time via a reader offset.
Any `load_up_till_now` error closes playback in the worker; it is not classified
there into normal EOF versus malformed data or I/O failure.
Stream open clears the channel map but does not demonstrate a mixer-buffer
flush. Final packet handling, draining, and seek/reopen behavior remain open.

### Exports

`rt_2_wave` counts recorded IDs, requests individual channel frames, and writes
interleaved 48 kHz, 32-bit float WAV channels. It is not simply the live stereo
room mix. `rt_2_csv` writes client ID, server timestamp, and sequence columns.
Their first/final packet treatment and channel ordering need deeper verification.

## Change guidance

- Disk framing changes require joint review of packet encoding, reader/writer,
  seek/status, playback, and both exporters.
- Put catalog rules in `RecordingCatalog`, transport command coordination in
  the broadcast coordinator, and file-to-mix behavior in `PlaybackMixer`.
- Do not infer pause/loop support from enum names; only observed dispatch paths
  establish behavior.
- Do not claim catalog path containment, atomic save/delete, stable export
  ordering, or EOF correctness without tracing those details.
- Never run conversion/recording examples against user data for this
  documentation investigation.

## Implementation map

| Task/behavior | Primary owner or adapter |
| --- | --- |
| Record/stop/save/delete/list coordination | [broadcast_server.rs](../../src/server/broadcast_server.rs) `run` |
| Capture queue/playback packet delivery | [audio_thread.rs](../../src/server/audio_thread.rs) `run` |
| Write gate/file status/dump bytes | [packet_stream.rs](../../src/common/packet_stream.rs) `PacketWriter` |
| Framing/time alignment/seek/EOF | [packet_stream.rs](../../src/common/packet_stream.rs) `PacketReader`, `read_packet`, `read_up_to`, `seek_to` |
| Catalog enumeration/copy/delete/dirty status | [recording.rs](../../src/common/recording.rs) `Recording`, `RecordingCatalog` |
| Playback cadence/commands/status | [playback_thread.rs](../../src/server/playback_thread.rs) `run` |
| File-to-mix/ID enumeration/output frames | [playback_mixer.rs](../../src/server/playback_mixer.rs) `PlaybackMixer`, `open_stream`, `load_up_till_now`, `get_ids`, `get_mix_channels`, `get_a_packet` |
| WAV channel export/CLI | [rt_2_wave.rs](../../examples/rt_2_wave.rs) `main`, `Args` |
| CSV packet metadata/CLI | [rt_2_csv.rs](../../examples/rt_2_csv.rs) `main`, `Row`, `Args` |
| Packet byte codec dependency | [jam_packet.rs](../../src/common/jam_packet.rs) `JamMessage`; primary contract in [audio transport](audio-transport.md) |
| Separate/mixed live stream, not recording owner | [room_mixer.rs](../../src/server/room_mixer.rs) `RoomMixer` |

## Deeper analysis

[A10](../work-items/architecture/next-analysis.md#a10-recording-file-format-and-catalog) completes dump
framing, recording state, and catalog semantics.
[A11](../work-items/architecture/next-analysis.md#a11-playback-seek-and-exports) completes playback/EOF/
seek/export behavior. These can be inspected independently; reconcile shared
format assumptions during final integration.

## Related docs

- [Broadcast server](broadcast-server.md): incoming-packet gating and worker topology.
- [Audio transport](audio-transport.md): packet bytes and synthetic identity.
- [Mixing and buffering](mixing-and-buffering.md): reused DSP/channel primitives.
- [Runtime validation surfaces](runtime-and-development.md#validation-surfaces):
  filesystem-sensitive tests and build/launch prerequisites.
