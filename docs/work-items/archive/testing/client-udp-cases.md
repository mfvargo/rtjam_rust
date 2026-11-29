# Client regression suite: UDP and room behavior

## Purpose and status

Specify external UDP observations for client coverage C06: packet bytes,
destination and room state, server replies, remote-player assignment, and
network fault characterization. The unmodified client and
[JamMessage](../../../../src/common/jam_packet.rs) define current behavior. This is
a test handoff, not a new protocol specification or a claim that the cases
have run.

**Planning status:** complete for T06. No packet peer, client case, or
reference capture has been implemented. Byte fixtures and expected behaviors
below are source-derived; capture them against the T01 reference before
freezing them as parity results. The external room/server implementation is
not required: a local synthetic UDP peer supplies stimuli and records raw
datagrams.

## Scope and dependencies

- T06 owns independently authored UDP packet fixtures, the local peer's
  receive/reply journal, room-connect/disconnect observations, and client
  remote-player assignment as visible through status.
- T02 owns the disposable VM, process supervision, port lease, readiness, and
  journal envelope. T04 supplies the local registration/WebSocket path used
  to deliver actual client commands and capture status.
- The client starts its audio engine only after backend startup. Full-process
  UDP cases therefore require the virtual ALSA capability from T07, even when
  their assertion is packet-only. T08 owns audio waveform/mix tolerances;
  C06 records routing and packet evidence but does not duplicate that oracle.
- Keep the client packet codec out of the peer and expected-value generator.
  The peer must encode/decode from literal offsets and independently specified
  math. Raw datagrams remain the primary record; decoded fields are a
  convenience view.
- All endpoints are inside the dedicated test VM. Bind the client's fixed
  `0.0.0.0:9991` only in its isolated network namespace. No public network,
  production room, or other repository is used.

## Source-backed wire and lifecycle behavior

### Datagram layout and codec

`JamMessage` has a 28-byte header in a 1024-byte buffer. Multi-byte integers
are big-endian. Header offsets (inclusive start, exclusive end) are:

| Bytes | Field | Client behavior relevant to cases |
| --- | --- | --- |
| `0` | channel | Remains zero for ordinary client sends. |
| `1` | sample rate | `JamSocket::send` sets it to zero. This is not a negotiated sample rate. |
| `2` | audio-chunk count | `encode_audio` writes `packet_length / 32` as `u8`. |
| `3` | beat | Client engine reads this from received packets; ordinary client sends do not update it. |
| `4..12` | server time | Client copies received server time to its next outgoing packet. |
| `12..20` | client timestamp | Replaced at each client send with wall-clock microseconds. |
| `20..24` | client ID | Set on connect, cast from signed command value to `u32`. |
| `24..28` | sequence | `JamSocket` starts at zero and increments after each send. |
| `28..` | audio | Two planar channel blocks: all channel-1 samples, then all channel-2 samples; each sample is big-endian offset `u16`. |

For a normal 128-frame stereo callback, each channel contributes 256 bytes:
the outgoing datagram is 540 bytes, and byte 2 is 16. The conversion computes
`(clamp(sample + 1, 0, 2) * 32766) as u16`; decode computes
`value / 32768 - 1`. Thus zero encodes as `0x7ffe`; the mapping is quantized
and not a symmetric, lossless float round-trip. Different input lengths are
not themselves a protocol negotiation.

`set_nbytes` accepts any datagram length at least 28 and even. Decoding uses
`floor((length - 28) / 4)` samples per channel, so a valid even payload with
two trailing bytes ignores those bytes; a header-only packet decodes to two
empty channels. It does not validate header semantics, 32-byte chunk alignment,
equal channel lengths encoded on wire, or a particular client ID. The fixed
1024-byte receive buffer bounds what reaches `set_nbytes`; oversized UDP
datagram truncation is an OS/socket observation to record, not a promise to
accept arbitrary sizes. Do not send oversized vectors through the product
encoder as a normal test: it has no explicit capacity guard.

### Client send, receive, and room state

- `JamEngine` binds port 9991. `RoomChange` records the destination string and
  ID; it does not perform a handshake. DNS/endpoint failures can arise later
  on send. The engine ignores the `connect` result, and the UDP send result is
  also ignored by its audio path.
- `JamSocket::send` fails if there is no client ID. Once connected it writes
  the packet and increments sequence for each send attempt that reaches
  `send_to`; verify exact sequence under successful local sends. Do not assume
  a remote acknowledgement or reliable delivery.
- `Disconnect` clears socket destination/client ID, resets socket sequence to
  zero, and clears `ChannelMap`. It does not directly clear the mixer's queued
  audio. A direct room switch uses `connect` without first clearing the map or
  resetting sequence; characterize the resulting old-ID and sequence state.
- `recv_from` discards the sender address. The engine processes a structurally
  accepted datagram from any sender that can reach the bound port; it does not
  compare source address with the configured room destination. Keep this
  characterization wholly within the isolated test network.
- Each received datagram updates engine beat and copies its server-time field
  into the next outbound packet before payload handling. Header-only replies
  therefore affect these fields without allocating a remote-player slot.
- Valid nonempty decoded audio is mapped by packet `client_id`, appended to
  two adjacent mixer channels, and updates the player's sequence/liveness
  state. There is no client-side packet reordering or retransmission path.
  T08 owns whether/when that queued audio is audible.

### Remote slots, expiry, and sequence observations

`ChannelMap` reserves mixer channels 0 and 1 for local audio and provides 11
remote two-channel slots. New IDs occupy the first available slot; an existing
ID refreshes its current slot. `Player` expires after one second of silence
using the strict condition `keep_alive + 1_000_000 < now`; pruning occurs
while the engine polls the network. A later packet can reuse a freed slot.
Clear/reuse does not promise that old jitter-buffer samples are flushed.

`Player::update` increments `drops` by one whenever `previous_sequence + 1`
differs from the received sequence; it does not count the exact number of
missing packets. The first packet is compared with initial sequence zero, so
an initial sequence other than one counts as a discontinuity. Duplicate,
reordered, and skipped packets all affect this heuristic; test observed
outputs, not an ideal loss counter. Sequence wrap at `u32::MAX` may overflow
the `previous_sequence + 1` expression in debug mode and wrap in optimized
builds. Preserve reference profile behavior and isolate any panic case.

The map is keyed by packet client ID, not UDP source. A second sender using an
already-seen ID refreshes that ID's slot. `EMPTY_SLOT` is the sentinel ID
40000; a packet with that ID may leave a slot appearing empty after update.
These are source-visible edge cases for isolated characterization, not
recommended protocol behavior.

## Peer and oracle design

Run one small local peer with independently authored header parsing/encoding,
scripted datagram sends, a receive journal, and explicit fault scheduling.
Bind it to a per-case loopback port; include its full socket address in the
case manifest. Do not use the test VM's external interfaces. Journal raw
datagram bytes, source/destination addresses, monotonic receive/send time,
decoded literal fields, scheduled action, and send result. Retain packets
before normalization.

Expected bytes come from a separately maintained field-offset table and
golden fixtures. At minimum, the peer self-test must:

1. Encode and decode a literal 28-byte header with distinct values that expose
   endian and offset mistakes, including server/client timestamps, client ID,
   sequence, and beat.
2. Independently encode two different sample patterns and verify their planar
   channel order, exact quantized `u16` words, clipping endpoints, and 540-byte
   128-frame packet length.
3. Parse a captured client packet without importing the Rust enum or codec;
   reject a deliberately corrupted offset/endian expectation.
4. Construct header-only, minimum-payload, odd, short, 2-byte-tail, and
   maximum-buffer fixtures and check the fixture's own length handling.

The source-derived expected values are only starting points. Freeze the
reference peer trace after verifying the test fixture itself against those
independent examples. Compare candidate and reference from equivalent VM
snapshots; do not generate a golden packet with candidate code.

For volatile client timestamps, require a valid 8-byte big-endian value in the
case's captured interval and compare consistency/order, not byte identity.
For raw candidate/reference packet comparison, normalize only documented
volatile timestamp bytes; retain all other header bytes, datagram lengths,
packet counts, payload words, and ordering. Use injected server time, beat,
IDs, and sequences as fixed stimuli. Reproducible external stimulus ordering
must use peer acknowledgements/capture events, not sleeps.

## Case index

R1 denotes peer/oracle self-tests and any isolated codec component tests. R2
denotes the unmodified client process with local peers; in practice engine
cases need T02/T04 startup and T07's virtual ALSA backend. R3 adds live virtual
ALSA and T08 signal evidence where stated. Expected behavior is
source-inferred until captured against the T01 reference.

| Case ID | Tier / priority | Stimulus and required observation |
| --- | --- | --- |
| C06-PEER-01 | R1, P0 | Run independent header/payload fixture self-tests. Check byte offsets, big-endian integers, zero/clipping sample words, 128-frame length, header-only and malformed lengths. A deliberate endian/offset mutation must fail the self-test. |
| C06-TX-01 | R2 + T07, P0 | Configure local room and deliver 128-frame marked, asymmetric ALSA input. Capture raw outbound packets; assert destination, 540-byte length, bytes 0/1/2, injected client ID, sequence progression, timestamp shape, server-time echo, payload channel order, and independent sample quantization. Compare signal content with T08. |
| C06-TX-02 | R2 + T07, P1 | Deliver at least two known callback frames and a controlled period with no remote response. Record packet count, callback-to-packet relationship, lengths, and sequence gaps. Calibrate timing from reference; do not invent a one-datagram-per-period or latency SLA if the actual callback path differs. |
| C06-REPLY-01 | R2 + T07, P0 | Send a header-only reply with fixed server time and beat from the configured peer. Require the next client packet to echo server time, retain peer-supplied beat in status, and show no remote player for the empty payload. |
| C06-REPLY-02 | R2 + T07, P1 | Send accepted payload from configured peer, then from a different local source address with distinct beat/time/ID. Observe source-address acceptance, next-packet echo, status, and slot effects. Assert actual client behavior without treating source validation as desired policy. |
| C06-ROOM-01 | R2 + T04/T07, P0 | Deliver `RoomChange` through the real WebSocket command route; observe `connected`, first destination packet, configured client ID, initial sequence, and no handshake assumption. Invalid hostname/port and unbound local destination cases record command response/process survival and observed send behavior with external routing blocked. |
| C06-ROOM-02 | R2 + T04/T07, P1 | Switch directly from endpoint A to B without `Disconnect`; verify where subsequent outbound datagrams go, whether sequence continues, and whether A's remote ID remains visible until expiry. |
| C06-ROOM-03 | R2 + T04/T07, P0 | `Disconnect`, confirm no later audio datagram reaches the former endpoint, `connected` becomes false, and channel-map entries disappear after status update. Reconnect and verify sequence reset. T08 separately observes residual queued audio after map clear. |
| C06-RX-01 | R2 + T07, P0 | Send one remote ID with distinct left/right marker patterns; confirm one `players[]` entry after local entry, two adjacent channel telemetry slots, client ID, sequence-derived drops, and T08-observed channel separation. |
| C06-RX-02 | R2 + T07, P1 | Send two IDs, repeat one ID from a second source, then add a third. Confirm ID-based reuse and first-free paired-slot order through status, not private vectors. Include the reserved `EMPTY_SLOT` ID as an isolated edge case. |
| C06-RX-03 | R2 + T07, P1 | Fill all 11 remote slots; send one additional unique ID, then refresh an existing ID. Confirm capacity behavior and whether later valid IDs can take a slot after expiry. No crash is expected from the normal-capacity case; characterize status/audio effects. |
| C06-RX-04 | R2 + T07/T08, P1 | Refresh one ID just before the one-second expiry boundary, then stop it and poll past the strict expiration boundary. Observe player status removal, first-free reuse, and stale queued-audio behavior separately. Use bounded reference-calibrated timing. |
| C06-SEQ-01 | R2 + T07, P1 | Inject initial sequences 0, 1, and a non-one value; then contiguous, skipped, duplicate, reordered, and near-wrap sequences. Compare `drops` after each packet to the source heuristic; isolate `u32::MAX` in debug/release cases to capture overflow behavior safely. |
| C06-RX-FAULT-01 | R2 + T07, P1 | Inject short, odd, header-only, header-plus-2, minimum one-sample-per-channel, and accepted normal packets. Record acceptance/error evidence, status, process and subsequent valid-packet handling; no malformed packet may escape the VM. |
| C06-RX-FAULT-02 | R2 + T07, P2 | Inject oversized datagrams and payload sizes around the 1024-byte receive buffer; record OS-truncated received length and client result. Do not infer universal truncation behavior across operating systems from one Linux VM. |
| C06-NET-FAULT-01 | R2 + T07, P1 | Apply deterministic peer silence, response loss, burst delivery, and peer restart; record outbound continuity, receive effects, status, and process lifetime. The client has no retransmission guarantee; do not assert recovery/reordering. T10 owns broader cross-boundary schedules. |
| C06-CODEC-EDGE-01 | R1/R2 + T07, P2 | Check payload lengths with a two-byte tail, clipping, and malformed size. Demonstrate which are accepted/ignored by current decoder and which cannot be encoded through public product behavior. The wire format does not encode independent channel lengths. Preserve findings as characterization, not validation of a desired packet shape. |

### Readiness, cleanup, and result classification

Before client launch, T02 must own port 9991, a clean VM, and the required
ALSA endpoints; T04 must have local registration and WebSocket peers ready.
Before a room case, require the client to emit an observed packet to the
expected peer or observe the required command/status transition. Do not call a
successful `RoomChange` parse or an open UDP socket proof of destination
readiness.

Give each case bounded startup, stimulus, observation, and teardown deadlines
from T02. Keep one client at a time on port 9991 and serialize access to its
PCM pair. Run cases with invalid commands, sequence overflow, or engine panic
in disposable VM overlays. Record raw packets, fixture schedule, status
frames, process exit/signal, and any surviving resources before cleanup.

Classify a missing peer/port/PCM/journal as `harness_error` or `blocked`
according to T02; classify a stable reference/candidate difference as
`behavior_mismatch`; label nondeterministic reference output as
`reference_instability`. A panic/exit is a captured client outcome plus
teardown obligation, never a successful assertion unless the case explicitly
characterizes it. No retry-until-green.

## Implementation work breakdown

The [T11 implementation plan](../../testing/client-suite-implementation.md) consolidates
these proposed paths; they do not exist yet.

| Work item | Proposed path | Dependencies | Acceptance |
| --- | --- | --- | --- |
| T06-I1: independent packet oracle | `tools/client-regression/peers/udp/codec.py` or equivalent small standalone tool | T01 source/artifact identity; this handoff | Implements offsets and sample math without importing product code; golden header/payload fixtures, including deliberate endian/offset corruption self-test, pass locally. |
| T06-I2: scripted UDP peer and journal | `tools/client-regression/peers/udp/peer.py` or equivalent | T02 journal/resource contract; T06-I1 | Binds only test-local addresses, sends literal scheduled datagrams, records raw bytes/addresses/timestamps and errors, and fails unexpected traffic rather than replying with a default success. |
| T06-I3: client transmit/echo/room cases | `tools/client-regression/cases/udp/transmit/`, `room/` | T01 artifact; T02 supervisor; T04 command/peer path; T07 live client startup | TX, header reply, switch/disconnect/reconnect cases run against the reference and candidate; assertions preserve packet bytes except declared volatile timestamp fields. |
| T06-I4: remote-ID/slot/expiry cases | `tools/client-regression/cases/udp/players/` | T02; T04; T07; T06-I1/I2; T05 status schema | Cases observe slot and status effects through outgoing status and independently recorded packet stimuli; capacity, reuse, duplicate-source ID, expiry, and sequence outcomes are reference-backed. |
| T06-I5: malformed and fault schedules | `tools/client-regression/cases/udp/faults/` | T02 teardown; T04/T07; T06-I2; T10 integration | Length, loss/burst/restart and debug/release overflow cases are isolated, bounded, and produce raw evidence; VM isolation prevents any external datagram. |
| T06-I6: suite routing integration | [T11 implementation plan](../../testing/client-suite-implementation.md) and parent indexes | T01-T10 handoffs, including T06 case designs | C06 in the coverage map and architecture index link to the planned cases; unresolved behavior, OS-specific limits, and external-service gaps remain explicit. |

## Unresolved evidence and limits

- T01 must select the exact reference artifact/profile and lock the external
  `pedal-board` dependency; T05 status fields provide the observation schema.
- T07 must prove the real client can run with the chosen virtual ALSA devices.
  Packet-only intent does not remove that process-start dependency.
- T08 must decide independent signal thresholds for remote slot routing,
  queued audio after disconnect/expiry, and channel separation.
- The single Linux VM establishes only its own UDP truncation, scheduling, and
  network behavior. It does not prove cross-OS socket semantics.
- Source address is ignored by current client receive logic. The test records
  this fact and does not decide whether a future protocol should authenticate
  room senders.
- The planning-task index and parent coverage/index integration are complete
  in T11. This T06 handoff remains a case design, not executed or implemented
  test code.

## Implementation map

| Behavior | Primary source |
| --- | --- |
| Header fields, lengths, endian operations, audio conversion | [JamMessage](../../../../src/common/jam_packet.rs) `JAM_HEADER_SIZE`, `JAM_BUF_SIZE`, `encode_audio`, `decode_audio`, `set_nbytes`, `is_valid` |
| UDP bind, TOS, nonblocking socket, destination and sequence state | [JamSocket](../../../../src/sound/jam_socket.rs) `new`, `connect`, `disconnect`, `send`, `recv`; [socket constructor](../../../../src/common/sock_with_tos.rs) `new` |
| Room connect/disconnect and send/receive engine flow | [JamEngine](../../../../src/sound/jam_engine.rs) `connect`, `disconnect`, `read_network`, `send_my_audio`, `process_param_command` |
| Remote ID assignment and expiry | [ChannelMap](../../../../src/sound/channel_map.rs) `get_loc_channel`, `prune`; [Player](../../../../src/common/player.rs) `update`, `is_old`, `EXPIRATION_IN_MICROSECONDS`, `EMPTY_SLOT` |
| Observable player/status fields and signal consequence | [level status producer](../../../../src/sound/jam_engine.rs) `build_level_event`; [mixer](../../../../src/sound/mixer.rs) `add_to_channel`, `get_depth_in_msec` |

## Related docs

- [Suite architecture](../../testing/client-regression.md): parity, isolation, and oracle
  independence.
- [Coverage map](../../testing/client-regression-coverage.md): C06 scope and adjacent T07/T08
  coverage.
- [Planning tasks](client-regression-planning.md): T06 source scope.
- [Implementation plan](../../testing/client-suite-implementation.md): integrated suite
  routing and execution order.
- [Audio transport](../../../architecture/audio-transport.md): shared packet and
  socket implementation map.
- [Mixing and buffering](../../../architecture/mixing-and-buffering.md): paired
  remote slots, queued samples, and signal-path ownership.
- [Command/status cases](client-command-status-cases.md): `levelEvent` and
  `players[]` field shape.
- [Runner design](client-test-runner.md) and
  [WebSocket cases](client-cloud-websocket-cases.md): process, readiness,
  command injection, and raw status capture.
