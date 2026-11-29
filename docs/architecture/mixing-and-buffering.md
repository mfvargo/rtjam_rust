# Mixing and buffering

## Purpose and scope

Cover reusable channel assignment, stereo mixing, gain/pan/mute, adaptive
buffering, and client click rendering. The caller owns when audio is inserted
and pulled; this spec does not own transport, recording scheduling, or effects.
The implementation map is verified, but complete numeric and edge-case
contracts remain to be specified.

## Architecture and ownership

`Mixer` owns 24 `ChannelStrip` instances, master gain/metering, and a
`ClickTrack`. Each strip owns gain, mute, `Fader`, a `JitterBuffer`, and a
dependency-provided `PowerMeter`.

`ChannelMap` assigns each remote client ID two adjacent channels, reserving
strips 0/1 for local input. It has 11 remote slots. This is a mixer constraint,
not an admission cap in the broadcast server's recipient list. `Player` is
shared tracking state, not a central room membership registry.

`JamEngine`, `RoomMixer`, and `PlaybackMixer` instantiate/reuse these primitives.
Their ingestion and scheduling choices are not interchangeable.

## Important flows and contracts

### Assignment and mix

Remote decoded channels are appended to the strips selected by `ChannelMap`.
The map finds an existing ID or fills the first empty slot; it can return
`None` when no slot exists. Client engine reads prune stale map entries.
Clearing a map does not itself flush the strips' queued samples.

`Mixer::get_mix` zeros output, adds every strip, adds the click, applies master
gain, and updates its meter. `get_chan_mix` is a different surface: it adds one
strip to caller-provided output, without the whole-mix click/master stage.
Playback export depends on that distinction.

### Gain, pan, and mute

Mixer gain setters convert from dB using dependency utilities. Strip gain is
linear and clamped to 0..8; its getter returns linear gain. `Fader` clamps pan
to -1..1 and computes left/right coefficients. Do not infer units from the name
of a telemetry field or substitute the similarly named local utility functions
without checking their callers and math.

A muted strip still consumes jitter-buffer samples and updates its meter.
The engine's outbound room mute is a separate stage described in the
[sound-client spec](sound-client.md#engine-frame-path).

### Adaptive buffering

Appending adds samples to a vector. Reads update depth statistics and adapt
low/high water thresholds. Filling returns silence; excess-depth reads discard
samples; underruns can return remaining samples plus silence and resume filling.
`get` returns the requested vector length. These mechanisms trade gaps against
latency; they are not a demonstrated gap-free playback guarantee.

Depth reporting is in samples internally; `Mixer::get_depth_in_msec` divides
by 48, reflecting a 48 kHz assumption. Threshold formulas and overflow behavior
need exact analysis before tuning.

### Click rendering

Server metronome beat travels in packet headers. `ClickTrack` resets its sample
cursor on beat changes, renders tic/toc assets into both outputs, and is muted
by default. Tempo ownership remains in the broadcast server, not this renderer.

## Change guidance

- Put general mix/buffer behavior here, not separately in client, room, and
  playback adapters. Review those consumers for a shared primitive change.
- Keep ID assignment separate from network recipient membership and wire IDs.
- Check channel-index bounds, equal output lengths, unit conversions, and
  stale queued samples before treating public methods as fully validated APIs.
- Do not present `MAX_DEPTH` as a proven hard memory bound: append and adaptive
  thresholds require closer examination.
- Existing focused tests cover basic construction and a few buffer/map cases;
  they do not establish all numeric, capacity, or slot-reuse behavior.

## Implementation map

| Task/behavior | Primary owner or consumer |
| --- | --- |
| Whole mix, master gain, depth reporting | [mixer.rs](../../src/sound/mixer.rs) `Mixer`, `MIXER_CHANNELS`, `get_mix` |
| Individual channel/export mix | [mixer.rs](../../src/sound/mixer.rs) `get_chan_mix`, `add_to_channel` |
| Per-strip processing and mute semantics | [channel_strip.rs](../../src/sound/channel_strip.rs) `ChannelStrip`, `mix_into`, `calc_values` |
| Pan coefficients | [fader.rs](../../src/sound/fader.rs) `Fader::set` |
| Remote ID/paired-slot assignment | [channel_map.rs](../../src/sound/channel_map.rs) `ChannelMap`, `get_loc_channel`, `prune`, `clear` |
| Buffer adaptation and silence/drop policy | [jitter_buffer.rs](../../src/sound/jitter_buffer.rs) `JitterBuffer::append`, `get` |
| Statistics feeding buffer adaptation | [stream_time_stat.rs](../../src/common/stream_time_stat.rs) `StreamTimeStat`; external moving-average/filter implementations |
| Beat-triggered click rendering/assets | [click_track.rs](../../src/sound/click_track.rs) `ClickTrack::mix_into`; [tic.raw](../../src/clicks/tic.raw), [toc.raw](../../src/clicks/toc.raw) |
| Local gain/power helpers; not the mixer conversion owner | [utils.rs](../../src/utils.rs) `to_db`, `to_lin`, `get_frame_power_in_db`, `get_coef` |
| Client monitoring consumer | [jam_engine.rs](../../src/sound/jam_engine.rs) `read_network`, `send_my_audio`, `get_playback_data` |
| Live-room consumer | [room_mixer.rs](../../src/server/room_mixer.rs) `RoomMixer` |
| Recorded-audio/export consumer | [playback_mixer.rs](../../src/server/playback_mixer.rs) `PlaybackMixer` |

## Deeper analysis

[A04](../work-items/architecture/next-analysis.md#a04-mixing-channel-assignment-and-buffering) supplies
numeric, slot-reuse, and buffer-state contracts.
[A06](../work-items/architecture/next-analysis.md#a06-audio-timing-and-resource-boundaries) addresses
resource/timing implications, without changing algorithms during investigation.

## Related docs

- [Sound client](sound-client.md): local input/monitoring integration.
- [Broadcast server](broadcast-server.md): mixed-room scheduling and tempo.
- [Recording and playback](recording-and-playback.md): file playback/export.
- [Runtime validation surfaces](runtime-and-development.md#validation-surfaces):
  focused test routing.
