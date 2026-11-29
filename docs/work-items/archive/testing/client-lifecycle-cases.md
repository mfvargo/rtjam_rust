# Client regression suite: lifecycle, faults, and long-duration behavior

## Purpose and status

Specify the cross-boundary campaign for C13/C14: service/chat/PCM/UDP failures,
continued activity across independent workers, bounded command/room/board
transitions, timer and counter edges, stop behavior, and longer soak
confirmation.

**Planning status:** complete for T10. No fault schedule, clock seam, soak, or
reference run has been implemented. Source-derived outcomes below are
characterization hypotheses until captured on the T01 reference artifact.
This plan does not promise graceful recovery or a performance SLA.

Use the [T02 runner](client-test-runner.md) as the sole process, isolation,
readiness, journal, and teardown owner. Reuse T04 local HTTP/WebSocket peers,
T06 UDP stimuli/observer, and T07 ALSA fixtures. T10 combines their interfaces
for a small risk-based campaign; it does not define another runner, peer
protocol, PCM layer, or expected-signal oracle.

## Scope, evidence, and dependencies

- T10 owns event-anchored cross-boundary scenario ordering, fault precedence,
  long-duration budgets, and comparison of service/chat/audio/room/process
  continuity. It consumes T02/T04/T06/T07 designs.
- T01 supplies artifact/profile/dependency identity; T05 supplies status
  schemas; T08 supplies signal alignment and tolerances. T03 owns safe
  administrative command effects. T09 owns hardware-present simulation.
- Keep reference and candidate runs in fresh equivalent VM snapshots and
  execute one client at a time. Every peer, signal, command, PCM, process, and
  timer event is recorded using T02's journal sequence and monotonic timestamp.
- Inject one primary fault per scenario, then add a second fault only where a
  case explicitly tests precedence. Otherwise a simultaneous failure can make
  it impossible to attribute behavior.
- Do not use the candidate as its own oracle. Capture raw HTTP/WS/UDP/PCM,
  file, exit, and status evidence on the unchanged reference first. Keep
  source-inferred expectations visibly distinct from frozen observations.
- Cases involving audio require the T07 virtual PCM path. Cases that mutate
  room state or deliver commands use T04/T06 real local peers. If a capability
  is unavailable, mark that tier blocked rather than downgrading an
  end-to-end assertion into a helper-level success.

## Source-backed lifecycle and timer behavior

### Independent client workers

The client registers synchronously before audio startup; registration retries
every two seconds while tokenless. It starts a WebSocket worker using a copy
of the initial token, optional hardware worker, waits one second, constructs
the engine, then starts the selected audio worker and API ping thread before
entering the main loop.

The main loop polls one inbound WebSocket command, one queued status, and its
own WebSocket ping each iteration, then sleeps 200 microseconds. The engine
polls one command per `process_inputs` frame. The channel queues are not
declared bounded, and no global supervisor propagates every worker failure to
the main process.

The API ping thread sends a `jamUnit/ping` immediately while it has a token.
For a non-null `jamUnit` response it sleeps ten seconds. An error or null
`jamUnit` clears the token; the outer loop attempts registration and sleeps
two seconds. The WebSocket worker independently reconnects after failed
connection/read operations, but retains the startup token. The engine also
retains its startup token. Re-registration therefore does not demonstrate
token refresh propagation to existing WS/engine workers.

The ALSA worker is spawned with a maximum-thread-priority request. If
`alsa_thread::run` returns an error, the wrapper logs it and the worker ends;
the main loop and API/WS threads may remain alive. The client discards the
audio handle in `run`. A living process, successful API ping, open WebSocket,
or `connected` status does not independently prove audio flow.

### Engine time and timers

`common::get_micro_time` reads `SystemTime::now()` relative to the Unix epoch,
not a monotonic clock. `JamEngine::set_now` subtracts its prior wall-clock
value; a backward clock step can underflow. `MicroTimer::expired` uses strict
comparison `(last_time + interval) < now`; equality is not expired. Timer
addition and elapsed-time subtraction have no explicit overflow/backward-time
guards.

| Behavior | Source interval and reset |
| --- | --- |
| `levelEvent` refresh | Initially 2 seconds. `SetUpdateInterval` sets requested `iValue1 * 1000` microseconds clamped to 150,000..2,000,000 and resets a 10-second fallback timer. |
| Update fallback | On an engine frame after the fallback expires, `send_status` restores the 2-second interval when emitting an update. The fallback timer is not restarted by that branch. |
| Engine light update | 50 ms; only applies when a hardware sender exists. |
| WebSocket client ping | 2 seconds, emitted by the main loop; separate from REST API ping and engine `levelEvent`. |
| REST API ping | Immediate on ping-thread entry while token exists, then 10 seconds after a valid response; re-registration loop sleeps 2 seconds. |
| Room idle disconnect | 90 minutes from engine creation or latest `RoomChange`/`ConnectionKeepAlive` timer reset. Timer is checked once per `process_inputs` frame before command polling. |
| Remote player expiry | Strictly more than 1 second since the last packet; pruning occurs during engine network reads. |
| WebSocket connection read | Socket read timeout is 200 ms; a read error resets room state and enters the reconnect loop. Reconnect waits two seconds only when creating a room fails. |

`RoomChange` resets the idle timer and records a destination; it is not a
successful network handshake. `ConnectionKeepAlive` resets the timer but does
not reconnect a socket already disconnected. Since `check_disconnect` runs
before `check_command`, a keepalive delivered on the first frame after expiry
may be processed only after the engine has already disconnected. Capture this
ordering rather than assuming a boundary command wins.

### Queue and counter behavior

The main loop and engine consume messages opportunistically; one inbound command
per main-loop iteration and one engine command per audio frame. Stress cases
must observe delivered/processed command order, output, and queue delay, not
infer a bounded queue or loss-free real-time guarantee. The room and API workers
also have independent blocking/sleep behavior, so a held REST request must not
be confused with a periodic retry.

Remote packet drop telemetry comes from `Player::update`, which increments by
one whenever `previous_sequence + 1 != received_sequence`; it is not an exact
missing-packet count. `previous_sequence + 1` can overflow at `u32::MAX` in
debug versus optimized profiles. T06 owns packet-sequence coverage; T10 only
uses it as a cross-boundary trigger and records any profile-specific crash.
Command interval multiplication and wall-time timer arithmetic also have
profile/clock edge risks. Isolate those cases in disposable processes or
component harnesses.

## Scenario protocol and precedence

Every integrated scenario uses a versioned event schedule. Each step names:
the prerequisite readiness event, stimulus actor, exact input/fault, expected
next observation, timeout budget, and cleanup owner. Order by observed peer
events and T02 monotonic journal sequence; do not use arbitrary sleeps as
readiness. Use the VM monotonic clock for cross-component sequencing. Record
UTC only for human context.

Define fault precedence before launching a scenario:

1. Establish all baseline readiness predicates and record a stable pre-fault
   window for each relevant boundary.
2. Inject one named fault and record the peer/PCM event proving it occurred.
3. Keep unrelated dependencies healthy and observe them independently.
4. Restore the faulted dependency only when the case explicitly tests restore;
   record restoration readiness before any follow-on stimulus.
5. Apply a second fault only in a dedicated precedence case and declare which
   observation distinguishes the first fault's consequence from the second.

For example, “WebSocket unavailable while UDP audio continues” keeps local
API and virtual ALSA/UDP paths healthy; “PCM fails while API and WS continue”
keeps both control peers healthy. A simultaneous PCM and API failure belongs
only in an explicitly scheduled precedence case, not in either single-fault
case.

Compare channels independently. A passing control-plane trace cannot excuse
audio loss, and correct audio cannot excuse a missing command/status/file
effect. Preserve faults, their times, raw bytes/samples, all worker/process
states, and cleanup result.

## Campaign and case index

R2 means local process/protocol; R3 adds virtual ALSA and real signal flow; R4
means bounded fault/soak confirmation. R1 is a narrow timer/counter component
test. All expected behavior is source-inferred until recorded against the
reference. Priorities order a lean campaign, not a combination matrix.

| Case ID | Tier / priority | Event schedule and required observations |
| --- | --- | --- |
| C13-CONTROL-01 | R3/R4, P0 | Establish registration, WS room, ALSA marker flow, UDP peer, and stable API pings. Drop only the WS peer; record reconnect attempts, status/commands delivered or delayed, API request continuity, UDP packet/signal continuity, and client lifetime. Restore WS in a separate phase and capture room recreation; no recovery guarantee beyond reference observations. |
| C13-API-01 | R3/R4, P1 | With audio and WS healthy, script a REST ping error/null response, then successful re-registration. Record request intervals, client process, UDP/PCM continuity, WS room continuity, and which original token remains in WS/engine outputs. T04 owns response scripting; do not assume refreshed token propagation. |
| C13-PCM-01 | R3/R4, P0 | With local API/WS peers and UDP observer healthy, cause a T07-scripted capture or playback failure. Record raw PCM fault, ALSA worker log/exit, whether UDP audio ceases, continued REST/WS activity and commands/status, and teardown. A still-alive client is not audio recovery. |
| C13-UDP-01 | R3/R4, P0 | With PCM and control peers healthy, stop the UDP peer or suppress replies while room is configured. Record outbound packet attempts/captures, local `connected` status, inbound-player expiry, PCM behavior, and process lifetime. The client may continue sending and does not have a UDP acknowledgement-based disconnect guarantee. |
| C13-REST-BLOCK-01 | R2/R3, P1 | Hold one API request beyond the scenario budget while startup or ping is synchronously waiting. Record request arrival/hold, active client state, WS/audio observations that remain possible, then terminate under T02. Do not expect another retry while the blocking call remains held. |
| C13-QUEUE-01 | R3, P1 | Burst a fixed count of alternating benign commands and status-producing triggers through T04 while the engine processes fixed ALSA/UDP frames. Correlate injected, main-loop received, engine-applied, output status, and signal events; preserve order and backlog. Use T05/T08 oracles; do not assert undocumented queue capacity. |
| C13-TRANSITION-01 | R3, P1 | Repeat a bounded deterministic sequence of room A -> disconnect -> room B, remote ID arrival/expiry, board replacement, gain/mute change, and restore. Verify command/status/packet/signal ordering, stale audio, and process stability against T06/T08. Use fresh snapshots for each replay. |
| C13-STOP-01 | R3, P1 | Send `StopAudio` with PCM and control peers ready. Record engine/ALSA progress, process liveness, API pings, WS pings/status, and UDP output separately. Characterize which loops continue and whether blocked ALSA read prevents stop observation; T02 supervisor termination is not graceful product shutdown. |
| C14-TIMER-UNIT-01 | R1, P0 | Verify `MicroTimer` strict boundary: not expired at `last + interval`, expired after it; reset, interval change, and advance behavior. Use explicit synthetic integer times and independent expected arithmetic. Add checked overflow/backward-time characterization in profile-isolated tests; do not run unsafe overflow in a shared process. |
| C14-UPDATE-01 | R3, P1 | Send `SetUpdateInterval` with values below minimum, at/within bounds, and over maximum. Timestamp status emissions and verify 150 ms..2 s clamp, then fallback to default after 10 seconds. Anchor to actual command receipt and engine frame; keep ALSA pacing real. T05 owns status fields. |
| C14-KEEPALIVE-UNIT-01 | R1, P1 | With a narrowly scoped test clock or timer harness, establish room connection, advance to just before 90 minutes, reset via `ConnectionKeepAlive`, and verify no disconnect until strictly more than 90 minutes after reset. Check expiry boundary and command/frame ordering. This does not replace full elapsed-time confirmation. |
| C14-IDLE-REAL-01 | R4, P0 | Run the unmodified reference with stable local peers/PCM and a room connection; send no keepalive, then observe disconnect only after 90 minutes plus at least one audio-frame polling margin. Budget 95 minutes total per run for startup, 90-minute interval, observation margin, teardown, and reporting. Capture periodic control/audio health to distinguish harness loss. |
| C14-KEEPALIVE-REAL-01 | R4, P2, optional gate | Run the unmodified reference; send `ConnectionKeepAlive` at approximately minute 89, verify the old 90-minute deadline does not disconnect it, then observe expiry only after more than 90 minutes from the keepalive. Budget at least 185 minutes including startup, strict-boundary polling margin, teardown, and reporting. |
| C14-WALL-CLOCK-01 | R1/R4, P2 | In a component test, inject a backward/forward wall-clock step around `set_now`, `MicroTimer::expired`, and elapsed arithmetic. Record panic/wrap behavior per build profile. Never change host/VM wall clock during unrelated ALSA/audio tests; any full-process clock-step run is a separate disposable VM experiment and is not required for initial parity. |
| C14-COUNTER-01 | R1/R3, P2 | Near sequence and update-interval arithmetic boundaries, compare debug/release profiles and record panic, wrap, telemetry, and process consequences. T06 owns packet fixtures; T05 owns interval command/status; T10 owns cross-boundary process safety and profile labels. |
| C14-SOAK-01 | R4, P1 | Run an unchanged-reference 15-minute deterministic soak with local service/WS/UDP peers, virtual ALSA, stable markers, periodic benign room/board changes, and resource/process journaling. Budget 20 minutes including setup/teardown. Require no harness leaks and compare audio continuity/event counts to repeated short reference runs; do not create a CPU/memory/latency SLA. |

The 15-minute keepalive row above is intentionally not accepted as a timer
reset test. A real keepalive-reset-to-expiry confirmation requires a separate
run budget of at least 185 minutes (keepalive at approximately 89 minutes,
then strict 90-minute expiry plus polling/teardown margin). The integrated
[implementation plan](../../testing/client-suite-implementation.md) keeps it optional unless
product owners require that costly real-time confirmation; otherwise
the 95-minute no-keepalive reference test plus timer-level reset test are the
initial coverage gate. Do not shorten or mislabel the 90-minute rule.

### Short deterministic tier

The initial short campaign should complete in approximately 12 minutes,
excluding build/reference provisioning:

1. `C14-TIMER-UNIT-01` and `C14-KEEPALIVE-UNIT-01` with explicit synthetic
   times (seconds, not wall-clock sleeping).
2. `C13-CONTROL-01`, `C13-API-01`, `C13-PCM-01`, and `C13-UDP-01` as separate
   fresh-snapshot cases, each with a 90-second scenario deadline and bounded
   T02 setup/teardown budgets.
3. One `C13-TRANSITION-01` and one `C13-QUEUE-01` with fixed fixture seed and
   event-count deadlines; capture baselines before enabling fault phases.

Run each case once for diagnosis and at least five fresh unchanged-reference
self-replays for any case selected as a release-gate candidate before deriving
candidate tolerances. Preserve all first failures; repeated runs are planned
calibration, not retry-until-green. The
[implementation plan](../../testing/client-suite-implementation.md) requires five fresh
reference self-replays for release-gate candidates before candidate comparison.

### Longer confirmation and execution budgets

| Campaign | Planned wall time | Gate and notes |
| --- | --- | --- |
| Short deterministic faults | About 12 min plus provisioning | Synthetic timer cases plus separated control/API/PCM/UDP/queue/transition cases. All event waits use per-case T02 deadlines. |
| General soak | 15 min observation; 20 min total case budget | `C14-SOAK-01`; repeat at least three times on the unchanged reference before labeling the behavior stable. |
| Idle disconnect | 90 min elapsed + frame/strict-boundary margin; 95 min total budget per run | `C14-IDLE-REAL-01`; no clock acceleration, actual audio frames and health checks must continue. A capability/resource outage invalidates the run. |
| Real keepalive-reset confirmation, optional gate | At least 179 min elapsed + startup/strict-boundary/teardown; 185 min total budget | `C14-KEEPALIVE-REAL-01`; send keepalive around minute 89; verify no disconnect at old deadline and expiry only after more than 90 minutes from reset. |

Long runs record periodic health markers at a cadence sufficient to show
continuous peer/PCM/runner health, but those markers must not themselves send
the keepalive command under test. A gap in health evidence makes the timer
result inconclusive, not a disconnect pass.

## Clock/counter strategy and seams

### Real time versus accelerated time

Use actual guest time for the unmodified binary's 10-second API ping,
2-second WS/status refreshes, 90-minute idle timeout, ALSA frame pacing, and
UDP packet arrival. This gives external behavior evidence for ordinary timer
interactions. System wall clock remains unmodified for normal R2/R3/R4 cases.

Synthetic-time component tests can cheaply cover strict expiration arithmetic,
reset, interval clamps/fallback scheduling, and timer overflow boundaries.
However `MicroTimer` unit tests alone do not prove the engine calls it in the
correct frame order. If engine-level accelerated coverage is needed, propose a
test-only clock seam at `JamEngine`'s timer source/frame driver. Keep ALSA's
blocking `readi`, callback cadence, local peer pacing, and wall-clock journal
on their real clocks; never globally scale `get_micro_time`, `sleep`, or the
whole process time domain.

Any seam is a separate implementation change and requires explicit approval,
production-default behavior unchanged, and a pre/post seam reference
comparison. Do not add a seam as part of this planning task. Where injection
cannot be proven to isolate engine logic from audio pacing, keep the case at
the timer unit level and retain real elapsed-time confirmation for the
externally visible 90-minute behavior.

### Counter and arithmetic edges

- `MicroTimer::expired` adds two `u128` values; synthetic near-maximum tests
  must be isolated by build profile so a debug panic cannot kill shared runs.
- `MicroTimer::since` and `JamEngine::set_now` subtract values; backward clock
  inputs can underflow. Do not change host time to force this in a suite run.
- `SetUpdateInterval` multiplies signed `iValue1` by 1000 before casting;
  extreme inputs may panic/wrap differently in debug and release. T05 owns
  literal command cases; T10 owns isolated process and profile cleanup.
- `Player` sequence discontinuity counter behavior and `u32::MAX` edge are
  assigned to T06. T10 does not duplicate its packet oracle.
- API retry attempt counters and WebSocket `messageId` ordering are owned by
  T04 unless a lifecycle case needs them to establish fault precedence.

Use separate artifact manifests for debug/release. Do not assume one profile's
panic/wrap output is portable to another compiler or target.

## Readiness, cleanup, and result classification

For each integrated case require only relevant predicates:

- API fixture readiness: listener bound; client registration/ping request
  observed and scripted response completed.
- WS readiness: observed upgrade plus `createChatRoom` and `roomAdd`; a TCP
  accept alone is insufficient.
- Audio readiness: T07 negotiated PCM parameters and a marker traversing the
  real client path; worker creation/logging alone is insufficient.
- UDP readiness: peer observed a packet or the declared room reply/state
  exchange; a local `connected` bool alone is insufficient.
- Timer readiness: record the exact reset/command/frame event that starts the
  timer and use observed subsequent output to establish expiration.

Use T02's per-process-scope cleanup. Capture the active runner state, last
healthy event per boundary, raw peer/PCM traces, status, logs, exit/signal,
open port/PCM owners, and fixture state before stopping processes. Timeout
does not imply a client hang unless evidence shows the harness remained
healthy and the process missed a declared observable deadline. A deliberate
fault that prevents readiness is still a case outcome, not a successful
readiness skip.

Classify missing VM capability/peer/PCM as `blocked`; broken fixture or journal
as `harness_error`; deadline with ambiguous ownership as `case_timeout`;
observed stable reference/candidate difference as `behavior_mismatch`;
inconsistent unchanged-reference replay as `reference_unstable`; and
unproven teardown as `cleanup_failure`. Preserve first failures and raw
evidence. Diagnostic replays have separate IDs and never overwrite a failed
result.

## Implementation work breakdown

The [T11 implementation plan](../../testing/client-suite-implementation.md) consolidates
these proposed paths; none exist yet.

| Work item | Proposed path | Dependencies | Acceptance |
| --- | --- | --- | --- |
| T10-I1: scenario event schema | `tools/client-regression/scenarios/lifecycle/` | T02 journal; T04/T06/T07 readiness/fault contracts | Each scenario is versioned, event-anchored, declares one primary fault, expected observations, deadlines, precedence, cleanup, and result categories; no arbitrary sleeps or implicit retries. |
| T10-I2: short cross-boundary faults | `tools/client-regression/cases/lifecycle/faults/` | T01/T02/T04/T06/T07; T05/T08 oracles | Separate WS, REST, PCM, UDP, queue, and transition cases run from clean snapshots; control/audio continuity is independently observed and raw failure evidence retained. |
| T10-I3: timer and profile edge cases | `tools/client-regression/cases/lifecycle/timers/` | T01 debug/release manifests; T05 interval cases; T06 sequence cases | Strict boundary/reset/fallback and overflow/backward-time behavior is recorded with synthetic time where safe; any engine clock seam is separately approved and does not scale ALSA/network pacing. |
| T10-I4: real elapsed idle confirmation | `tools/client-regression/cases/lifecycle/idle_disconnect/` | T01 reference; T02 long-run supervisor; T04/T06/T07 stable peers/PCM | A single uninterrupted reference run confirms the 90-minute disconnect boundary with 95-minute budget and continuous health evidence; any outage invalidates rather than passes it. |
| T10-I5: soak and repeatability report | `tools/client-regression/cases/lifecycle/soak/` | T02; T04/T06/T07; T08 comparator | 15-minute soak, 20-minute budget, and three unchanged-reference repetitions preserve event counts, audio observations, process/resource state, and run variance without inventing performance thresholds. |
| T10-I6: suite integration evidence | [T11 implementation plan](../../testing/client-suite-implementation.md) | T01-T09, A15 distribution status, T10 cases | C13/C14 cases are routed, long-run costs and optional 185-minute confirmation are explicit, required blocked cases remain visible, and the final parity gate distinguishes planning from execution. |

## Validation and unresolved limits

Planning validation must verify source links/symbols, case IDs, timer
relationships, event ordering, separate responsibility owners, and explicit
budgets. Implementation validation starts with deterministic timer/peer
self-tests, then one short reference case per boundary, then at least five
fresh unchanged-reference replays for release-gate candidates, then longer
soaks and the real 90-minute reference run. Do not run full long durations on
the shared machine as part of documentation validation.

Open implementation questions:

- Whether the final controller can keep local HTTP/WS/UDP/PCM health evidence
  alive and journaled for 95 minutes without affecting the client.
- Whether a narrow engine-only clock seam is needed beyond direct
  `MicroTimer` tests; do not assume a process-wide fake clock is safe.
- Whether T02 supervisor budgets can accommodate an optional 185-minute
  keepalive-reset confirmation and the compute/CI cost is justified.
- What stable marker density and signal tolerances T08 can use over a 15-minute
  run without hiding missing/duplicated frames.
- Which debug/release and architecture artifacts T01 actually supports. Only
  those declared profiles/targets may be claimed by the lifecycle campaign.

No test, runner, peer, clock seam, product behavior, dependency, or tolerance
has been changed or executed by this planning handoff.

## Implementation map

| Behavior | Primary source |
| --- | --- |
| Registration/startup order, thread spawning, main poll loop, API ping | [client.rs](../../../../src/sound/client.rs) `run`, `init_api_connection`, `run_main_loop`, `jam_unit_ping_thread`, `handle_room_ping` |
| WS reconnect/read polling | [websocket.rs](../../../../src/common/websocket.rs) `websocket_thread`; [room.rs](../../../../src/common/room.rs) `make_stream`, `join_room`, `get_message` |
| Engine frame ordering and audio-worker lifecycle | [JamEngine](../../../../src/sound/jam_engine.rs) `process_inputs`, `send_status`, `check_disconnect`, `connect`, `disconnect`, `process_param_command` |
| Timer strict boundary and arithmetic | [MicroTimer](../../../../src/common/stream_time_stat.rs) `new`, `expired`, `reset`, `advance`, `since` |
| Wall-clock source | [common.rs](../../../../src/common.rs) `get_micro_time` |
| Remote player expiry and sequence counter | [Player](../../../../src/common/player.rs) `update`, `is_old`, `EXPIRATION_IN_MICROSECONDS`; detailed packet oracle belongs to [T06](client-udp-cases.md) |
| ALSA worker errors and callback pacing | [alsa_thread.rs](../../../../src/sound/alsa_thread.rs) `run`, `write_samples_io`; detailed PCM faults belong to [T07](client-alsa-cases.md) |
| Local cloud and command fault events | [T04 cases](client-cloud-websocket-cases.md), [T05 cases](client-command-status-cases.md) |

## Related docs

- [Suite architecture](../../testing/client-regression.md): tiers, isolation, parity, and
  completion gate.
- [Coverage map](../../testing/client-regression-coverage.md): C13/C14 ownership.
- [Planning tasks](client-regression-planning.md): T10 scope.
- [Implementation plan](../../testing/client-suite-implementation.md): integrated lifecycle
  schedule and release gate.
- [Runner design](client-test-runner.md): lifecycle, independent watchdogs,
  and result classification.
- [Cloud/WebSocket cases](client-cloud-websocket-cases.md): REST and room
  protocol fault controls.
- [UDP cases](client-udp-cases.md): room/client packet schedules.
- [ALSA cases](client-alsa-cases.md): PCM fault and virtual-device controls.
- [Signal cases](client-signal-cases.md): waveform oracle and continuity
  tolerances.
- [Command/status cases](client-command-status-cases.md): timer interval and
  telemetry expectations.
