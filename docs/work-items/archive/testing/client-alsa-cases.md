# Client regression suite: ALSA devices and PCM behavior

## Purpose and status

Specify C07 tests for the client's real ALSA adapter: PCM configuration and
negotiation, stereo sample conversion, playback pumping, PCM state/error
behavior, and isolation-safe fault injection.

**Planning status:** complete for T07. No loopback VM, feeder, recorder, plugin,
or product test has been created or run. The settings below are source-derived
requests, not claims about negotiated hardware values. Capture the reference
artifact and actual PCM parameters under T01/T02 before treating any result as
a parity baseline.

The test environment is a dedicated Linux VM owned by the
[suite architecture](../../testing/client-regression.md#alsa-feasibility-and-fault-injection).
Never load `snd-aloop`, install packages, or modify audio configuration on the
shared host. No physical Pi, host sound device, JACK runtime, production
service, or user audio is needed.

## Boundaries and prerequisites

- T07 owns ALSA device selection, PCM operation observation, a paired loopback
  proposal, conversion fixtures, and the decision path for otherwise
  unrepeatable PCM faults.
- T02 owns VM isolation, device leases, child-process supervision, readiness,
  teardown, and environment journaling. T01 supplies the unmodified reference
  artifact and build provenance. T04 supplies local registration/WebSocket
  peers for commands sent through the client. T06 supplies the independent
  UDP observer and remote packet peer. T08 owns end-to-end audio/signal
  tolerances beyond direct PCM samples.
- For adapter tests, use a small harness implementing `SoundCallback` and
  invoke the existing `alsa_thread::run` with explicit PCM device names. This
  exercises production adapter code without requiring a product seam; it is
  an instrumented component test, not a substitute for running the unmodified
  client artifact.
- Full-client cases use the actual example executable with `--alsa`,
  `--in-dev`, and `--out-dev`. Startup also needs the local service/WebSocket
  fixture because the client retries registration until it has a token.
- The client uses `set_rate` and `set_period_size` with
  `ValueOr::Nearest`. In `alsa` 0.9.1 these call ALSA's non-`_near` setters;
  the enum is the direction argument, not nearest-value negotiation. Record
  returned hardware and software values, and fail preflight if a required
  setting cannot be installed or observed.

## Source-backed PCM contract

`alsa_thread::run` opens blocking PCM handles (`nonblock: false`) and requests
the following. These are ALSA frame counts, not bytes or interleaved scalar
sample counts.

| Direction | Requested hardware parameters | Other setup |
| --- | --- | --- |
| Capture | 2 channels; `Format::s16()`; 48,000 Hz with `Nearest`; `RWInterleaved`; buffer size 256 frames; period size 128 frames with `Nearest` | Calls `start()` before reading; no software parameters are set in this code path. |
| Playback | 2 channels; `Format::s16()`; 48,000 Hz with `Nearest`; `MMapInterleaved`; buffer size 512 frames; period size 128 frames with `Nearest` | Sets start threshold to actual `buffer_size - period_size`; sets `avail_min` to actual period size. Uses an `io_i16()` handle and its `mmap` operation. |

`s16()` is native-endian signed 16-bit. Record the guest architecture/endianness
and ALSA's negotiated format rather than silently assuming an endian spelling.
The output request size is calculated as `FRAME_SIZE * 4`; with
`FRAME_SIZE = 128`, that is a 512-frame buffer request.

### Input conversion and frame handling

The adapter reads up to 128 stereo frames into an interleaved `[i16; 256]`
buffer. It maps even indices to channel A and odd indices to channel B, each
sample converted by `value as f32 / 32766.0`, then calls
`SoundCallback::process_inputs`.

- A short successful `readi` result (`frames < 128`) logs and continues without
  calling the engine for that iteration. It does not accumulate the short
  frame count into a later full block.
- On a read error it logs and calls `recover(errno, true)`. If recovery
  succeeds, the code proceeds to convert the input buffer and invoke the
  callback; it does not explicitly clear or refill the buffer after the error.
- The conversion divisor is 32766, not 32767 or 32768. Test exact, safe input
  words and record edge behavior separately; do not normalize away channel
  swaps, stale samples, missing frames, or recovery changes.

### Output conversion and pumping

For each available output block, the adapter asks the callback for two 128
sample float channels. `OutputBuffer::load_data` interleaves A/B and converts
each value by `(sample * 32766.0) as i16`. It has no explicit float clamp.
The adapter checks `avail_update`; when at least 128 frames are available it
writes one block using mmap and subtracts 128 from its local available count.
It can request further callback blocks while more than one frame is available.

If `avail_update` errors, the adapter calls `recover(errno, true)` and retries
the availability check. `write_samples_io` returns “pump again” for Prepared,
Suspended, and XRun states; only Prepared explicitly calls `start()`. An mmap
write error is logged and ends the inner pumping loop for that block. Do not
assume that every state transition is recovered or that output stops cleanly:
capture state, emitted PCM data, callback count, thread result, logs, and
watchdog outcome.

## Proposed isolated loopback topology

Use the Linux `snd-aloop` kernel PCM in the guest. The card index/name and
available substream counts are environment facts; query and record them in
preflight. The proposed two independent playback-to-capture paths are:

| Signal cable | Feeder/recorder endpoint | Client endpoint |
| --- | --- | --- |
| A: source into client | Feeder playback `hw:Loopback,0,0` | Client capture `hw:Loopback,1,0` |
| B: client output to recorder | Recorder capture `hw:Loopback,0,1` | Client playback `hw:Loopback,1,1` |

ALSA loopback pairs playback on device 0 with capture on device 1, and
playback on device 1 with capture on device 0. Matching subdevice indices
are the proposed cable pairing. Treat the names above as a proposed mapping,
not universal card IDs: an implementation must resolve a stable card name and
prove the pairing by sending distinct patterns on A and B before using it.
Use literal hardware-device access for the client and the feeder/recorder
where possible; do not route through an unexamined `default`/`plug` conversion
layer that could mask unsupported parameters.

The fixture feeder and recorder should be small supervised programs using
ALSA directly, each with a literal channel/rate/format configuration, a
bounded start/stop contract, and recorded negotiated settings. Avoid
`arecord`/`aplay` defaults as the only oracle. Fixture processes must not share
the same loopback substream as another case.

### Dedicated-VM feasibility experiment

Before building the harness, run this bounded experiment only in the
provisioned test VM:

1. Record VM kernel, ALSA library/utilities, `snd-aloop` availability,
   resolved card name/index, module configuration, and PCM/substream listing.
2. Open all four endpoints in the proposed pairs with a standalone probe.
   Record requested and negotiated parameters for each. Check the client
   capture and playback requests above can be negotiated without a software
   conversion plugin.
3. Use a left-channel-only pattern on cable A and right-channel-only on cable
   B, then swap to different signatures. Prove capture on each endpoint sees
   only its intended source; silence on the other cable must be captured too.
4. Try recorder-first, feeder-first, and client-first open/start orders. Select
   a deterministic order from observed readiness, not a fixed sleep. Confirm
   the client capture starts only after the feeder path can produce frames and
   the output recorder is armed before client playback.
5. Hold each PCM once, then attempt a competing open. Determine whether the
   selected hardware/subdevice provides a reliable busy condition. Reset the
   VM and verify every process/PCM handle is gone.

If the exact parameters or independent cables cannot be demonstrated, classify
the R3 environment as blocked and revise the mapping within the VM. Do not
silently substitute a null PCM or an ALSA conversion plugin and call it
capture/playback parity. The probe does not load modules or alter sound
configuration on a shared host.

## Signal fixtures and independent oracles

For the adapter harness, use deterministic, bounded 128-frame stereo blocks
whose channel signatures differ and are easy to detect in raw samples:

- capture input: e.g. constant left `16383`, right `-8192`, followed by
  channel-specific alternating-sign or ramp blocks;
- callback output: e.g. left `0.25`, right `-0.5`, followed by distinct
  impulse/ramp blocks;
- negative controls: feeder silence, left-only, right-only, and swapping the
  two channels.

The independent feeder/recorder compares exact S16 words for fixture blocks,
frame count, interleaving, and expected adapter conversion arithmetic. Record
raw PCM samples before computing normalized floats. These component-level
examples deliberately avoid pedal DSP. Full-client captures compare the
reference and candidate at the PCM and UDP boundaries with T06/T08; they do
not derive expected output from candidate code.

Use a bounded startup/alignment window and repeated reference runs to establish
any scheduling tolerance. Exact fixed sample words and channel order have no
tolerance; timing jitter may be summarized only where it cannot hide missing,
duplicated, reordered, or swapped samples. A failed cable self-test is a
harness failure, not a client mismatch.

## Case index

R1 means an isolated adapter/fixture test; R2 means local-process integration
with the unmodified artifact. Both stay inside the dedicated VM. Full-client
cases need T02/T04 startup and T07 PCM; UDP or waveform assertions additionally
need T06/T08. Outcomes below are source-inferred until reference execution.

| Case ID | Tier / priority | Stimulus and required observation |
| --- | --- | --- |
| C07-ENV-01 | R1, P0 | Provision/query `snd-aloop`; resolve stable device names and all four endpoints. Probe exact capture/playback capabilities, open/close ownership, card/subdevice availability, and record VM/kernel/ALSA versions. Missing module, permission, or PCM capability is a blocked prerequisite. |
| C07-CABLE-01 | R1, P0 | Prove two independent cable paths with distinct left/right marker patterns and silence controls. Verify A reaches only client capture and B reaches only recorder capture; crossfeed, bypass, or wrong pairing fails preflight. |
| C07-PARAM-01 | R1/R2, P0 | Open the adapter's capture and playback endpoints and record requested versus negotiated channels, format, rate, access, buffer, period, start threshold, and avail-min. Compare observed values with the source requests; fail or block cases that depend on values the device did not negotiate. |
| C07-CAPTURE-01 | R1, P0 | Run the adapter with a controlled `SoundCallback`; feed 128-frame asymmetric S16 blocks. Assert callback channels and exact normalized sample values, frame ordering, block count, and no leakage between channels. Include values that distinguish divisor 32766 from 32767/32768 without relying on candidate conversion helpers. |
| C07-PLAYBACK-01 | R1, P0 | Supply known float channels from the controlled callback. Record cable B as raw S16; assert A/B interleave, frame counts, and independently calculated `*32766` conversion for safe in-range fixtures. Characterize out-of-range values separately without presuming an explicit clamp. |
| C07-PUMP-01 | R1, P1 | Exercise initial Prepared-to-Running startup and multiple available output blocks. Correlate callback count, `avail_update` observations, and recorder frames; characterize actual buffering rather than assuming one output block per input read. |
| C07-SMOKE-01 | R2, P0 | Start the unmodified ALSA client against the paired cables, local T04 peers, and a T06 UDP observer. Inject a marked source block; verify PCM access, client process/audio activity, outbound packet presence, and recorded playback. Use T06 for packet headers/payloads and T08 for end-to-end signal tolerances. |
| C07-PARTIAL-01 | R1, P1 | Use an ALSA ioplug fault fixture if feasible to make capture return fewer than 128 frames. Record whether the callback is skipped and whether short samples are accumulated or discarded. The source predicts skip/no accumulation; do not let an ordinary loopback that always returns full blocks claim this coverage. |
| C07-RECOVER-01 | R1, P1 | Inject a capture read error with recover-success and recover-failure outcomes. Record callback input after recover, returned error/thread outcome, logs, and subsequent PCM usability. Check whether stale/partial buffer contents are observed; keep error schedules isolated from normal parity cases. |
| C07-AVAIL-01 | R1, P1 | Inject playback `avail_update` error followed by successful recovery, then recovery failure. Capture retry count, mmap/write behavior, callback count, error propagation, and bounded completion. |
| C07-MMAP-01 | R1, P1 | Exercise mmap success with full and partial ALSA area availability plus mmap failure. Record exact written frames and whether the adapter logs/continues or returns; preserve raw recorder output and process/thread status. |
| C07-STATE-01 | R1, P1 | Inject Prepared, Running, XRun, Suspended, and unexpected playback states at the adapter's state check. Record calls/effects at the PCM boundary, output progress, callback activity, and watchdog outcome. Characterize the current retry/start behavior; do not assume recovery for XRun/Suspended. |
| C07-START-01 | R2, P1 | Use an unsupported or constrained device fixture and a PCM held busy by a supervised child. Record ALSA open/config/start failure, whether it is logged from the detached sound worker or reaches the client process, process liveness, and bounded teardown. Include exact parameter rejection only where the raw device/plugin rejects rather than converts requests. |
| C07-STOP-01 | R1/R2, P1 | Stop the callback normally and while capture is waiting for input. Determine whether `is_running` is rechecked before a blocking read returns, whether `StopAudio` can reach the engine while blocked, and whether runner teardown releases both PCMs. A watchdog kill is harness cleanup, not graceful product shutdown. |
| C07-PRIORITY-01 | R2, P2 | Observe ALSA worker thread scheduling request/result under the unprivileged VM policy. Record permission failure or granted priority; do not grant host privileges or fail audio parity solely because real-time priority was unavailable unless a tier explicitly requires it. |
| C07-REPEAT-01 | R2, P1 | Re-run the R2 smoke slice on clean VM snapshots with the same device mapping, then compare reference/candidate raw PCM and UDP observations. Require exact channel/marker content and reviewed timing tolerances; report unstable references rather than widening tolerances. |

### Fault-injection choice

First evaluate an ALSA `ioplug` device for the specific operations the adapter
uses: blocking capture `readi`, playback availability, mmap-interleaved `io`,
PCM state transitions, and recover results. It must run in the VM, expose a
deterministic script/journal, and fail closed on unexpected operations. Prove
that it supports the production access modes; a plugin that silently emulates
RW or mmap differently is not evidence for the corresponding adapter path.

Use `snd-aloop` for real client calls and signal flow; use ioplug only for
faults that cannot be made deterministic on loopback. If ioplug cannot present
a needed condition, propose the smallest application boundary around PCM
operations for review. Keep production construction bound to real ALSA by
default. Any seam is an implementation change requiring:

1. A separate component-test report showing the injected path reaches each
   intended branch.
2. A parity check that the production-default path makes the same requests
   and emits the same raw loopback results as the pre-seam reference.
3. A full unmodified reference/candidate R2 comparison for the unaffected
   baseline slice.

Do not refactor the ALSA loop or replace its PCM implementation as part of this
planning task. Ordinary loopback tests must remain the primary end-to-end
evidence; ioplug/seam cases supplement them.

## Readiness, cleanup, and failure classification

T02 preflight must confirm the VM image, isolated audio ownership, both cables,
no host PCM mounts, exact PCM access, supervised feeder/recorder, and local
service/WebSocket peers. Full-client readiness requires observed fixture
registration plus PCM opens and real marker flow; thread creation, process
liveness, `println!` output, or open handles alone are insufficient.

Each case gets separate startup, signal, and teardown deadlines. Give the
feeder and recorder explicit stop controls; on timeout, stop the client and
fixture processes, reap them, confirm all PCM handles close, and reset the VM
overlay before reuse. Capture raw input/output samples, negotiated PCM
parameters, schedules, logs, client/thread exit state, and remaining process
owners before teardown.

- Missing `snd-aloop`, permissions, unsupported access mode, lost fixture
  journal, or cable self-test failure: `blocked` or `harness_error`, not pass.
- Reference/candidate sample or behavior divergence under a verified setup:
  `behavior_mismatch`.
- Failure reproduced inconsistently across unchanged reference runs:
  `reference_instability`; do not mask it with broader tolerance.
- Expected PCM panic/hang/thread failure: a characterized client outcome plus
  cleanup obligation, not a successful harness result unless explicitly
  asserted by the case.

No system packages, kernel modules, device permissions, network, or services
are changed outside the dedicated VM. No null PCM-only result is reported as
capture/playback parity.

## Implementation work breakdown

The [T11 implementation plan](../../testing/client-suite-implementation.md) consolidates
these proposed paths; they are not implemented yet.

| Work item | Proposed path | Dependencies | Acceptance |
| --- | --- | --- | --- |
| T07-I1: loopback feasibility probe | `tools/client-regression/alsa/probe/` | T02 VM image; this handoff | Guest-only probe records module/card/subdevice state, all four endpoints, negotiated tuples, concurrency/busy behavior, and cable isolation; probe exits nonzero on crossfeed or wrong endpoint pairing. |
| T07-I2: feeder, recorder, and device lease | `tools/client-regression/alsa/fixtures/` | T02 resource ownership; T07-I1 | Synthetic S16 feeder and recorder use explicit device names and settings, journal raw frames/readiness, terminate under supervisor deadlines, and release all PCMs. |
| T07-I3: adapter conversion harness | `tools/client-regression/cases/alsa_adapter/` | T07-I1/I2; pinned build inputs T01 | Controlled `SoundCallback` reaches `alsa_thread::run`; exact input normalization, channel order, output interleave/conversion, and repeated-block pumping are checked against independent literals. |
| T07-I4: PCM fault fixture decision | `tools/client-regression/alsa/faults/` | T07-I1; ALSA ioplug feasibility result | Demonstrates deterministic requested error/state conditions for `readi`, `avail_update`, mmap, and recovery, or documents each unsupported condition and a narrowly scoped seam proposal with parity requirements. |
| T07-I5: unmodified-client ALSA slice | `tools/client-regression/cases/alsa_client/` | T01 reference; T02 supervisor; T04 peers; T06 UDP observer; T07-I1/I2 | Reference and candidate run against the same paired PCM fixture, produce the required marker at independent PCM/UDP observers, and leave no process or PCM handles behind. |
| T07-I6: signal oracle handoff | T08-owned fixtures/case references | T07-I2/I5; T08 signal plan | Documents raw capture formats and provenance for T08; does not embed candidate DSP expectations or substitute adapter conversion checks for end-to-end audio tolerances. |

## Open evidence and limits

- `snd-aloop` support, exact device naming, actual negotiated tuples, busy
  behavior, start ordering, and cable independence must be demonstrated in the
  dedicated VM. This document proposes but does not execute them.
- Some loopback configurations cannot deterministically produce short reads,
  suspend, mmap errors, or selected recovery failures. The ioplug capability
  experiment decides which are feasible; unsupported conditions stay explicit.
- The adapter's `readi` recovery path can process a buffer after an error; its
  output state path does not explicitly recover Suspended/XRun at the state
  check. Characterize rather than silently improve either behavior in parity
  work.
- T06 owns packet-level observations, T08 owns signal tolerances, and T10 owns
  integrated outage/long-duration schedules. T07 owns the PCM-specific inputs
  and captures those tasks consume.
- The task index and parent coverage/index integration are complete in T11.
  This T07 handoff does not certify test code, the VM, or a passing reference
  suite.

## Implementation map

| Behavior | Primary source |
| --- | --- |
| Capture/playback open, hardware/software parameters, conversion, reads, and writes | [ALSA adapter](../../../../src/sound/alsa_thread.rs) `run`, `open_record_dev`, `open_playback_dev`, `OutputBuffer`, `write_samples_io` |
| Backend selection and worker priority | [client startup](../../../../src/sound/client.rs) `run`, `start_alsa_thread` |
| Callback boundary used by the adapter harness | [SoundCallback](../../../../src/sound.rs) `is_running`, `process_inputs`, `get_playback_data` |
| Full client CLI and ALSA device options | [rtjam_sound example](../../../../examples/rtjam_sound.rs) `Args`, `main` |
| Standalone ALSA example; diagnostic prior art only | [alsa_io example](../../../../examples/alsa_io.rs) `main`; uses physical `hw:CODEC`, not a test fixture |

## Related docs

- [Suite architecture](../../testing/client-regression.md): dedicated VM and test
  environment requirements.
- [Coverage map](../../testing/client-regression-coverage.md): C07 ownership and adjacent
  C06/C08 paths.
- [Planning tasks](client-regression-planning.md): T07 scope.
- [Implementation plan](../../testing/client-suite-implementation.md): integrated runner,
  peer, PCM, and signal implementation order.
- [Sound client](../../../architecture/sound-client.md#startup-and-callbacks):
  adapter lifecycle and callback flow.
- [Runner design](client-test-runner.md): PCM allocation, startup readiness,
  isolation, and teardown.
- [UDP cases](client-udp-cases.md): independent packet observations at the
  client network boundary.
- The [T08 signal handoff](client-signal-cases.md) owns waveform fixtures and
  tolerances; reference calibration and numeric tolerances remain unexecuted.
