# Rust case-driven test environment controller

## Status and goal

**In progress:** port the [ALSA spike](vm-alsa-feasibility-spike.md) tooling to
Rust and evolve it into the environment and execution controller for the
[client regression suite](client-regression.md). Given a versioned test case,
the controller establishes the declared isolated environment, starts and
supervises required fixtures and the selected client artifact, applies
case-defined stimuli/faults, records observations, and proves cleanup.

The runner currently has a case validator, fixture-only self-test and
fixture-only Docker supervisor and experimental real-client hold and streaming
paths; see its
[current-state contract](../../architecture/client-regression-runner.md).
The full lifecycle and client suite are not implemented. Use the
existing stable build environment and record the actual
environment and artifact identities; adapt the tooling when that environment
changes. The initial execution target is Docker on the approved shared Linux
host, with explicit ownership of test-only virtual audio. Docker is not a
separate kernel or a production packaging decision.

The controller is the implementation of the existing T02 runner contract,
not a second runner or competing journal. It coordinates the T04 HTTP/WebSocket
peers, T06 UDP peer, T07 audio fixtures, and T10 event schedules; those
components retain ownership of their domain behavior and independent oracles.
The [implementation sequence](client-suite-implementation.md) remains the
suite-wide integration and release-gate authority.

## Execution sequence: from here to a client run

Follow these tasks in order. Each builds on the preceding task; the E-numbers
map the steps to the detailed handoffs below, not to additional work that must
be started separately. Existing primitives and the fixture-only host results
are starting points, not completion of these tasks. If a required capability
cannot be established, retain the evidence and report `blocked` rather than
substituting a fake success. Update the
[current-state contract](../../architecture/client-regression-runner.md) as
implemented behavior is verified.

The first target was **E06**: two case-driven runs of the unmodified client,
one with a duration hold and one with an observed-event release. It is not
the broader **R02-6** regression slice, which also verifies WebSocket
commands, UDP and audio behavior together. Task 9 now covers that subsequent
milestone. Neither milestone alone establishes release-gate parity.
Older suite handoffs refer to a dedicated VM; for these tasks use the trusted
Docker-host lifecycle described here, without claiming it resets the host
kernel or changes the broader slice's behavioral assertions.

Streaming acceptance belongs to Task 9, not the Task 7 duration-probe or Task 8
bounded-interaction cases. Task 9 evaluates room connection and sustained use:
connecting to a room may take a few seconds, and perfect or lossless audio
during startup is not required. Record startup timing and startup-only errors
separately. A short startup discontinuity is not a blocker if the client
reaches usable streaming within the case's declared connect budget and the
disruption does not persist into steady state. Failure to reach streaming
within that budget, or recurring/persistent errors or gaps after streaming is
established, remains a failure. Cases declare their own observation budget;
this is not a new product SLA.

### 1. Build and identify the reference client (T01) — complete

- Build the unmodified `rtjam_sound` executable in the established environment.
  Record source/worktree state, target and build profile, toolchain, native
  dependencies, resolved dependency graph, embedded build identity and binary
  digest in an artifact manifest. Record the test image identity separately.
  Use the [T01 build handoff](../archive/testing/client-build-baseline.md).
- **Done when:** the executable can be staged into the suite container and its
  digest and recorded identity can be checked before execution. Preserve the
  manifest and build evidence; do not use placeholder hashes as proof.

**Result:** An offline release build of clean commit
`d8c81d1d99d1fbc640a17083be01d3a322ea5757` was captured on 2026-11-29.
The [local reference bundle](../../../tools/client-regression/artifacts/reference-d8c81d1d99-eda96be64613/)
contains the executable, manifest, frozen lock, Git source bundle, vendored
dependencies and build/staging evidence. It is intentionally ignored by Git;
back it up separately. Manifest SHA-256:
`1f86dac708deb62264c04d327629a0efef00ae00100e448dbedbdc1bd44a0145`.
The executable's embedded hash and SHA-256 were verified both locally and
inside a device-free, network-disabled container on `genie1`. The container
used the existing ALSA spike image solely for staging verification; the suite
runtime image is not yet selected.

The existing ignored lock was reused; its historical provenance is unknown.
A fresh offline build from the retained vendor bundle succeeded and emitted
the same embedded source hash, but was **not bit-identical** to the reference.
Dependency source paths differ in the binaries; the full cause of the hash
difference is not established. The build ran in the established Debian/WSL
environment, not a pinned build image. Thus this completes Step 1's artifact
and staging gate, not all T01 reproducible-environment or parity goals. See
the [build notes](../../architecture/runtime-and-development.md#reference-client-artifact).

### 2. Make cases describe an actual client run (E01) — complete

- Extend the current descriptor and validation for the selected artifact and
  image, case-owned configuration and working directory, explicit ALSA
  endpoints, local fixture endpoints, required capabilities, client readiness,
  observations and named, implemented oracles. Retain the two existing
  release forms and independent deadlines.
- **Done when:** real-client duration and event cases can be represented, and
  invalid references, unsupported capabilities/oracles, conflicting resources
  and impossible schedules fail before execution or host mutation. Declared
  capabilities remain blocked until their implementations exist. Test both
  valid and rejected cases. A parsed digest is not a verified file.
- For the later T02/T04 interoperability extension, represent multiple
  named actors, role/implementation identity, local endpoints, actor-specific
  readiness, correlated WebSocket events and evidence, and separate startup,
  scenario, observation and teardown budgets in this same case format.
  Validate actor references and event types before starting anything; do not
  treat an unsupported actor or fixture capability as a passing case.

**Result:** Version 1 now describes named actors, local endpoint references,
case-owned client settings, paired virtual PCM fixtures, actor readiness,
correlated WebSocket/audio observations and both release forms. The
[duration](../../../tools/client-regression/runner/examples/client-duration-hold.json)
and [event](../../../tools/client-regression/runner/examples/client-event-hold.json)
examples validate; ordinary execution remains blocked. The elapsed example
can also be run through the experimental `client-probe` after providing an
image digest; the event example remains unsupported. The scripted-peer and image identities in the examples are
placeholders. Existing fixture-only cases remain supported. Unsupported
capabilities are reported before the self-test allocates resources, and
unknown oracles and invalid references are rejected. See the
[current-state contract](../../architecture/client-regression-runner.md) for
the supported vocabulary, actual oracles and remaining limitations.

### 3. Implement the case runner and supervisor (E03, E05) — complete for the fixture-only slice

- Add a real `run` path using the existing scheduler, journal, evidence store
  and fixture adapter. Manage a disposable suite container and its processes,
  readiness, deadlines, raw evidence, terminal result and cleanup. Stage and
  verify the artifact and image identities; keep one T02 journal. Initially
  exercise this with a synthetic process and the existing HTTP fixture, not
  the product.
- **Done when:** duration and correlated-event holds execute through `run`;
  observed ordering and timing, raw evidence and a single terminal outcome
  are retained. Tests cover missing events, timeout, actor failure and cleanup,
  including a failure during teardown preserving the primary outcome. A
  fixture-only pass is explicitly labeled and never reported as client parity.
- The later interoperability tier uses this same supervisor and journal to
  manage the isolated server and simulated or real peers, not an independent
  process launcher or result file. Keep local-only connectivity and prove
  isolation for the chosen topology before starting actors; the current
  loopback-only descriptor does not yet describe a multi-container network.

**Result:** `run` verifies and stages the selected manifest, artifact and image,
supervises a synthetic process and the existing HTTP peer in a disposable
network-disabled, device-free container, and retains one host journal and raw
fixture evidence. It does not execute the product artifact. Tests cover both
release forms, missing events, process failure, an unconfirmed create and
failure to remove a container while preserving the original failure. The
fixture-only path blocks real-client capabilities before allocation.

On `genie1`, using the existing spike image and the Step 1 reference artifact
for identity staging only, both release forms passed with verified container
removal. The 50 ms duration case measured 229.410 ms between fixture source
events, within its declared 1,000 ms tolerance; request/response hashes and
one terminal record were checked. A suppressed driver event returned
`case_timeout` with verified cleanup, and a SIGTERM cancellation returned
`harness_error` with verified cleanup. These are fixture tests, not client or
audio parity. Worker observations are imported after execution, not streamed
live; abrupt host failure and failed evidence transfer can leave incomplete
evidence or require manual container recovery. See the
[current-state contract](../../architecture/client-regression-runner.md).

### 4. Add suite-scoped host audio lifecycle (E02) — complete for the single-case fixture slice

- Run the host-side controller where it can access the approved Docker host's
  virtual audio state; a remote Docker context alone does not provide access to
  that host's `/proc` files. Coordinate cooperating suites with the existing
  lease, resolve virtual devices, retain recovery state, set and restore the
  loopback timer, and attach only the needed virtual devices to the disposable
  container. Keep execution offline by default and do not mount unrelated host
  resources. Reassess existing host audio workloads before changing audio
  state; the previously assumed absence of such workloads was contradicted.
- **Done when:** on the approved host, normal completion and an interrupted
  run both leave a usable or explicitly recoverable timer/container state;
  concurrent cooperating suites cannot claim the same resources. Verify
  cleanup and report errors without discarding the original failure. No
  separate privileged service or elaborate hostile-test defense is required.

**Result:** `run-audio` leases the host's virtual audio, records recovery
intent before changing the timer, attaches the seven required virtual nodes,
and restores the timer after verified container removal. `audio-recover`
handles interrupted runs. On `genie1`, a fixture-only run passed with verified
cleanup; a concurrent run was blocked by the lease; and recovery after
SIGKILL removed the owned container and restored the timer. A second
interruption verified that recovery of an absent container with an active
timer requires explicit confirmation. No test-owned containers or virtual
PCM owners remained, the original empty timer was restored, and no active
intent remained. Journals and fixture evidence are retained in the session
workspace, not versioned. See the
[current-state contract](../../architecture/client-regression-runner.md) for
commands, recovery precautions and limitations.

This is one case per audio lease, not yet a multi-case suite. It neither
starts audio workers nor runs the product client; device visibility and
permissions are not an audio-stream or parity test.

### 5. Port and prove the audio workers (E04) — synthetic proof complete

- Implement the Rust dummy clock, stereo feeder and recorder, and connect them
  to the supervisor and independent verifier. Reconcile the client's exact
  ALSA setters and blocking/mmap behavior with the C probe's `*_near` setters
  and nonblocking opens. Preserve raw PCM and negotiated parameters.
- **Done when:** C and Rust results are compared on the approved host in two
  fresh containers for both cables, normal/swapped markers and silence, with
  clock health and cleanup recorded. A nonconstant signal and independent
  checks detect channel swaps, gaps and duplicates, including a deliberate
  corruption test. The existing 8192-frame repeating verifier alone cannot
  establish detection of loss of a full period. Keep the C probe and evidence
  until the comparison is reviewed.

**Result:** A supervised, explicitly synthetic `audio-probe` now starts the
Rust dummy clock and both cables' feeder/recorder counterparts under the E02
lease. On `genie1`, two fresh Rust containers per phase produced matching
512-frame captures on both cables for markers, swapped markers and each
silence phase. Independent comparison against the retained two-container C
spike runs also matched the five requested/negotiated streaming parameter
sets and clock progress. Two blocking-open/exact-setter parameter runs matched
the four C near-setter results; they did not stream. Two sequence runs passed
with a new 32-bit-period counter varying both channels; independent unit
tests reject swaps, duplicates and a jump of 8192 frames. Raw captures,
parameters, bounded traces, clock state, cleanup journals and comparison
results are retained in the session workspace. The C probe remains in place.

The evidence also includes failures: the first Rust port needed an explicit
mmap playback start, one Docker teardown exceeded its budget and required
successful recovery, and two later attempts hit PCM XRUNs despite verified
cleanup. Their causes are not established; later passing runs do not erase
them or establish reference stability. Longer continuity and XRUN
characterization remain E08. This completes the **synthetic worker proof**,
not case-driven client audio fixtures: the probe does not run case schedules
or the product, and `virtual_audio_v1` cases stay blocked until the workers
are integrated with real actors.

### 6. Supply the client-facing peer interfaces (E05, T04, T06) — synthetic interface proof

- Extend the local scripted HTTP peer to handle the real client's registration
  and subsequent requests required by the chosen cases. Add the minimum
  WebSocket and UDP fixture interfaces needed to start and observe the client,
  with literal independent wire expectations and bounded lifecycle controls.
  Follow the [T04](../archive/testing/client-cloud-websocket-cases.md) and
  [T06](../archive/testing/client-udp-cases.md) handoffs; do not use production
  services or product serializers/codecs as the oracle.
- **Done when:** peer self-tests exercise expected and unexpected traffic,
  malformed input, raw observations, hold/release, missing-event deadlines and
  teardown. Demonstrate that the required fixture interfaces can be started,
  observed and stopped by the runner. Do not claim the complete T04/T06 case
  inventories are implemented.
- The later T04 extension adds scripted WebSocket/Primus peer operations for
  multiple connections, observed room/message events, raw text frames,
  controlled disconnects and reconnects. T02 owns lifecycle, correlation and
  the terminal result; T04 owns fixture protocol and independent literals.
  Define the control interface and self-test its framing, bounded waits,
  unexpected traffic and verified shutdown before using it as a case actor.

**Initial synthetic result:** The independent peer library provides ordered HTTP scripts
(including structural JSON registration and subsequent requests), a
single-connection WebSocket peer, and a loopback UDP peer with masked literal
packet expectations. Focused peer tests cover holds, deadlines, malformed and
unexpected traffic, raw wire observations and teardown. The runner's
`peer-self-test` starts, observes and stops all three with synthetic traffic,
one journal and hashed evidence; see the
[current-state contract](../../architecture/client-regression-runner.md#synthetic-client-facing-peer-interfaces).
That self-test was not a real-client run or the full T04/T06 inventories.
Tasks 7 and 8 subsequently integrated narrow real-client HTTP and WebSocket
cases; UDP is not yet case-driven, and the original event example's separate
client and peer connections still need a multi-connection extension. Keep
unsupported capabilities blocked until their actual runner integration exists.

### 7. Integrate and observe the unmodified client — duration-probe integration complete

- Run one bounded elapsed-duration case against the verified, unmodified
  reference executable with case-owned settings, local HTTP/WebSocket fixtures
  and explicit virtual PCM names. Observe declared fixture/client readiness
  and the actual scripted exchanges; supervise the client and tear down the
  client, peers, clock and leased resources. Audio capture is retained as
  evidence only. This task does not require a UDP peer, a broadcast-server
  connection or proof of usable streaming.
- **Done when:** the duration case has run against the actual client and
  retained request/response, process and capture evidence, with verified
  cleanup. Unsupported capabilities, unexpected behavior and cleanup failures
  have distinct, truthful outcomes. A pass establishes only the declared
  duration-case observations; it does not assert room connection, audio
  delivery or streaming usability.

**Implementation history before the integrated probe:** A case-derived client launch primitive writes
the local settings and ALSA arguments and supervises a process group with
bounded log capture. HTTP case declarations and their adapter now support the
registration followed by a correlated ping; a single-connection WebSocket
adapter translates independently specified room messages and raw wire chunks.
A preliminary case-derived audio fixture starts a clock, prepares the declared
virtual endpoints and can stream a sequence and capture raw frames after
activation. Before integration, its ALSA path was not connected to the client
worker. A supervised synthetic host probe
exercised that path: two of four attempts passed, while the other two reported
clock and feeder XRUNs. Moving capture finalization off the streaming thread
did not establish a cause or eliminate the failures. A reporting error in the
third attempt classified a joined worker's PCM error as a cleanup failure;
the journal independently recorded container removal and timer restoration,
and shutdown reporting was subsequently corrected. All four attempts are
retained. The intermittent XRUNs leave reliability unproven, but did not by
themselves block the bounded real-client attempt; activation was later
integrated in the experimental duration probe.
An instrumented synthetic A/B on `genie1` found that a controlled 8 ms
stall immediately after the feeder's first write produced `EPIPE` with the
default start threshold, while an experimental 1,024-frame start threshold
passed the same stall before the PCM began running. Both unstalled variants
also passed, and all four containers and host audio state were cleaned up.
This identifies a reproducible startup vulnerability but does not establish
the cause of prior XRUNs or solve real-client readiness and integration; see
the [runner current-state spec](../../architecture/client-regression-runner.md#synthetic-audio-probe)
for the trace and limitations.
The follow-up synthetic experiment prefilled the Dummy clock as well and
serviced it on a separate worker. A deliberate 200 ms setup delay caused an
XRUN with the original single-thread clock, while the separate-clock variant
continued writing through the delay and passed; the same variant also passed
without the injected delay. All runs had verified cleanup. This demonstrates
the setup-stall mechanism under deliberate stress, not that it caused the
earlier spontaneous XRUNs or that real-client audio is ready.
The subsequent 128/256/1,024-frame startup matrix produced one feeder
`EPIPE` at 128/900 us and eight passes; the requested sleep offsets are not
measured timer phases. A corrected post-start test passed a measured 4.060 ms
stall with 1,024 frames queued and failed with `EPIPE` after a 30.062 ms
stall. One-second synthetic streaming and preallocated-buffer captures both
passed, with verified cleanup; neither establishes real-client stability.
The [runner current-state spec](../../architecture/client-regression-runner.md#feeder-startup-running-stalls-and-capture-io-study)
records all variants, invalid attempts and evidence limitations. These
short synthetic results are diagnostic context, not a reason to require
perfect startup audio or to keep tuning the harness before trying the real
client. The separate clock, feeder prefill and buffered capture are
experimental options, not mandatory acceptance settings; record whichever
configuration is used and change it in response to observed real-client
behavior.
The HTTP adapter also supports holding a later scripted exchange, while an
earlier registration completes; validation rejects a WebSocket release trigger
when registration is at or after the held exchange. This permits a separate
single-client event-case design without using a synthetic continue event; it
does not implement the existing multi-connection example. The fixture-only
worker now executes HTTP sequences with a synthetic client, collecting each
exchange and allowing the hold on the initial or a later response.
The experimental `client-probe` now wires the verified artifact, synthetic MAC,
case HTTP and WebSocket fixtures, scheduler and split-activation audio fixture
into the existing leased supervisor. On `genie1`, the final build ran the
unmodified reference through the duration hold, registration, WebSocket
create/join, ping, audio capture and verified cleanup. It produced 48,000
frames of silence; no broadcast server was connected and this does not prove
usable audio. The result is a pass only for the declared event/capture
observations, not an audio-quality or room-connection assertion. Earlier
dispatch and HTTP-completion failures were retained. See the
[runner current-state spec](../../architecture/client-regression-runner.md)
for exact scope, identity and evidence. This completes the narrow duration
integration for this narrowed Task 7 scope.

Task 7 is complete under this duration-probe acceptance. Task 8 subsequently
executed the observed-event case and replayed both E06 cases. Task 9 owns the
meaningful UDP/audio/room-streaming assertion. Keep unsupported general
real-client capabilities blocked, and retain the silent capture as evidence
without treating it as either streaming success or a Task 7 failure.

A targeted isolated host probe found `/proc/asound` masked in a device-free
container, so that path cannot be assumed available to the worker. An
additional leased synthetic audio probe observed capture and playback open
counts through ALSA's control device: 8/8 free before either synthetic
endpoint opened, 7/8 capture after capture opened, then 7/8 playback after
playback opened. Cleanup was verified. The counts are aggregate and do not
identify the subdevice, owner, configuration or running state; they provide
a candidate activation signal only when combined with isolation, subsequent
real-client audio evidence and explicit race handling. They do not prove
client readiness. See the [runner current-state spec](../../architecture/client-regression-runner.md)
for the exact evidence and limitations.

A fixture-only Docker run on `genie1` exercised registration followed by a
held ping, using the reference artifact for identity staging only. The 50 ms
hold measured 505.989 ms within its 1,500 ms tolerance; request/response
ordering, four raw-evidence hashes, a single terminal result and container
cleanup were verified. This is not a real-client or audio run.
An isolated, device-free network probe confirmed that the existing spike image
has neither `ip` nor `busybox`; it has `setpriv` and only the loopback
interface under `--network none`. The probe was removed and its absence
verified. A subsequent manual, device-free network proof used a separate image
with `iproute2` and two inactive veth ends with the same case MAC, both inside
the `--network none` namespace. The reference executable selected the declared
MAC as an unprivileged user. Its first startup then panicked because the image
lacked system CA certificates; after adding `ca-certificates`, it selected the
same MAC and retried registration against an intentionally unavailable
loopback endpoint until the 15-second timeout. Neither run reached successful
registration, WebSocket or audio startup. Both containers were removed and
their absence verified.

The certificate-enabled probe image ID was
`sha256:e287ae72e31e18929bcfebd6863b8073c3a3f451468ef51df1c5633ad1e088ed`.
Its local mutable base and unpinned apt packages do not establish a
reproducible runtime image. The separate fixture-only `network-probe` supervisor path passed on
`genie1` using that image, checked the inactive same-namespace pair, loopback
routes and selected MAC, ran the synthetic HTTP worker, and verified container
removal with one terminal result. The first attempt blocked because the
topology check expected a numeric peer index while the actual `ip` output
reported the peer name; its container was also removed and the validation
was corrected. Both journals are retained in the session workspace. These
synthetic results must not be treated as a client case.

A read-only host process check found an existing `rtjam_sound -i hw:USB -o
hw:USB` workload, contradicting the earlier no-audio-workload assumption. The
user identified it as a remnant and stopped its `rtjam-jack.service`. A
subsequent check found the service inactive, no `rtjam_sound` process, no
virtual PCM owners and no active audio recovery intent. A combined
`network-audio-probe` then ran on `genie1` under the existing audio lease with
the same isolated synthetic MAC. The sequence probe passed with both 512-frame
captures independently checked against their recorded hashes and expected
samples, clock progression, one terminal result, container removal and
restoration of the previously empty timer. This is still synthetic; it does not
run the case schedule or the product client. Its journal and raw captures are
retained in the session workspace.

### 8. Execute and replay the E06 cases on the host (E06) — complete

- Run one elapsed-duration hold and one bounded observed-event release using
  the unchanged reference, then repeat each from an equivalent clean
  environment. The event case must use a real observed client/peer event that
  can occur while the response is held, not a synthetic continue event or a
  response-dependent circular trigger. Specify the expected client behavior
  and independent assertion for each case before running.
- **Done when:** both cases satisfy their declared client observations,
  release ordering and timing tolerance; raw evidence, artifact/environment
  identity, outcome and verified cleanup are retained for every attempt.
  Record differences and failures. A hold is not evidence that the client has
  an application timeout: characterize actual behavior and keep watchdog
  `case_timeout` separate. Capture data in E06 is evidence only; E06 does not
  require room connection or usable streaming. Task 9 owns room-connect and
  audio acceptance and must distinguish startup-only discontinuities from
  persistent steady-state errors.

**Case assertions before execution:** The duration case expects the literal
registration and ping exchanges, WebSocket create/join messages and a completed
capture. Its registration response must be held for 2,500 ms within 1,500 ms
tolerance. The single-client event case releases registration normally, holds
the first ping response, and sends a scripted Primus ping after that hold is
observed. It expects the unchanged client to create and join its token-named
control room and reply with a Primus pong while the HTTP ping remains held;
the correlated client pong releases it within a 10-second event deadline.
Independently inspect retained HTTP bytes and WebSocket wire
frames against literal expectations, hold/trigger/release source ordering,
case-specific deadlines, evidence hashes and cleanup on each attempt. Capture
completion is an observation, not an assertion of audible or UDP streaming.

**Result:** On `genie1`, both cases passed twice with the unmodified reference
artifact and the same runner, image and recorded host/PCM configuration.
Independent inspection checked literal HTTP requests/responses, decoded
WebSocket frames, evidence hashes, source-time order and cleanup. Duration
source holds were 2,744.667 and 2,736.611 ms (allowed 2,500–4,000 ms).
Event hold-to-pong times were 420.195 and 387.341 ms; pong-to-response-release
times were 473.010 and 365.888 ms, respectively. All four 48,000-frame captures
were silent. No UDP room or usable audio was asserted, and neither case
establishes an application timeout.

The first event attempt used a different, handshake-gated design and failed
with a WebSocket reset after the client reported `HandshakeError::Interrupted`;
the client uses a 200 ms read timeout during its handshake. Cleanup was
verified. The passing case instead sends Primus ping on the established
connection after the HTTP hold and observes the client's pong. All five
attempts, their descriptors and an independent verifier are retained in the
session workspace under `files/client-task8/`; their archive SHA-256 values are:

| Attempt | Archive SHA-256 |
| --- | --- |
| event-1 (failed handshake gate) | `f032c017731b27ff9d838e44e12195fa56ed119295e1649d440a4cc923f3e866` |
| event-2 | `0ce07ab0c86d679cadf999567b5ec8441ff494a5b701547f8f105198484d6863` |
| event-3 | `7c696b7569b4930d99805284667b9a22219b24975b4337a551da412e4862b6f2` |
| duration-1 | `129e3573dd93b9231055347e689384c23bb767736c71ffcc9d7319929431cdc1` |
| duration-2 | `c57d1f083b6fd2db5a5fedee872b5a1a674d25c59754890acb99d17f242434be` |

The four passing attempts used reference SHA-256
`42881cee8e7f6ee8905cb1dff991c7aae62af6750622b882102446e3f3f14d7b`,
manifest `1f86dac708deb62264c04d327629a0efef00ae00100e448dbedbdc1bd44a0145`,
runner `0ed7c5c1085b73686c1b4c5ed7f2ec45231e39ed79f31313e1c89a400e5b24fa`
and image `e287ae72e31e18929bcfebd6863b8073c3a3f451468ef51df1c5633ad1e088ed`.
The image uses a mutable base and unpinned packages; matching recorded identity
does not establish a reproducible build or release-gate parity.

### 9. Complete the broader first regression slice (R02-6) — complete

- Extend the fixtures and independent oracles as necessary for local
  registration and WebSocket room/command traffic, marked two-channel ALSA
  input, independent UDP observation and remote audio playback, a measured
  mute or gain change, and status capture. The UDP fixture must deterministically
  observe client packets and inject scripted packets; a full broadcast-server
  mock is not required unless a case's declared predicates need one. Verify
  usable streaming within the case's declared connect budget, while treating
  startup-only discontinuities separately from persistent steady-state errors.
  Use the
  [suite implementation sequence](client-suite-implementation.md) and its
  T05/T08 handoffs for command and signal expectations.
- **Done when:** the unchanged reference satisfies every declared external
  predicate, raw protocol/audio evidence and cleanup are retained, and a
  replay from an equivalent environment is recorded. Report any missing
  prerequisite as `blocked`; do not infer audio or command success from process
  liveness. Release-gate calibration and five planned reference replays remain
  later work (E08), not a claim made by this slice.

**Result:** On 2026-11-30, the case-driven experimental client probe ran the
unchanged reference and a fresh replay on `genie1`. Both passed the declared
8-second connection budget, complementary two-channel outbound marker, remote
playback marker, measured left room mute, post-mute status and cleanup checks.
The WebSocket fixture sent literal `RoomChange` (21) and `MuteToRoom` (36)
user envelopes; the local UDP peer observed the client and injected sequenced
128-frame remote audio. This is not a full broadcast-server mock or a live
Nation2 integration.

The two final attempts used reference SHA-256
`42881cee8e7f6ee8905cb1dff991c7aae62af6750622b882102446e3f3f14d7b`,
manifest `1f86dac708deb62264c04d327629a0efef00ae00100e448dbedbdc1bd44a0145`,
runner `8add8f2d8baba199929a4e78fd21af696aa009c5162be977628243080721ab7f`,
image `e287ae72e31e18929bcfebd6863b8073c3a3f451468ef51df1c5633ad1e088ed`,
and product baseline `d8c81d1d99d1fbc640a17083be01d3a322ea5757`.
Recorded host audio devices and negotiated fixture parameters matched across
attempts. The image's mutable build inputs remain a reproducibility limitation.

| Metric | Reference | Replay |
| --- | ---: | ---: |
| First client UDP packet after command | 2.064 ms | 2.649 ms |
| Completed one-second marked playback capture after command | 2,050.515 ms | 2,039.464 ms |
| UDP received / injected packets | 2,142 / 2,142 | 2,104 / 2,104 |
| Baseline / post-mute observed packets | 827 / 563 | 826 / 563 |
| Post-mute left zero samples | 72,064 / 72,064 | 72,064 / 72,064 |
| Steady-window UDP sequence breaks | 0 / 0 | 0 / 0 |
| Playback frames matching the phased marker | 48,000 / 48,000 | 48,000 / 48,000 |

Both post-mute status messages reported connected, the left mute and the
injected remote player. An independent verifier decoded retained WebSocket
wire frames, UDP packet bytes and PCM, verified raw blob hashes and compared
host audio parameters. It did not use product serialization or codec helpers.
Both results reported verified container and host-audio cleanup.

The first attempt was a retained `behavior_mismatch`: its initial oracle
incorrectly assumed the outbound processed samples preserved the input's DC
level. Raw packets instead showed a strong complementary signal (baseline
left/right RMS approximately 1,943 encoded units), followed by an exactly
muted left channel; the remote PCM contained ±8191 in both channels. The
revised independent oracle checks complementary polarity, energy, packet
rate, sequence and mute rather than that unsupported DC assumption. Synthetic
negative controls reject silence, channel swap, wrong remote marker timing and
mute leakage, while a brief playback gap remains acceptable. A second attempt
passed the revised signal check; two subsequent runs additionally checked the
remote marker's 128-frame timing and playback completion against the connect
budget. After adding focused status negative controls, the final build ran the
reference and replay again. Thresholds are not release-gate calibration.

The session evidence archives have SHA-256 values:
`e5aeb5e1194161c18e46e1429eb944047a3913daf6802933bf0a9f93e9a5a079`
(first failed attempt),
`9467338855ddbfac69de7550c968d71335f807d7fb3a69dfaf55195b575c8346`
(second attempt),
`4ebf63be7ceeefafcca84a3ea2bf5a0f930c0f9f6e02535a35bb62d473757a16`
and
`64b1a5518168cd68de11f9d9e019d3e4846894c387ad6918ad3c9dad1da3f2df`
(earlier passing runs),
`a42f964b9a0351e421ecb8c4d8ef26399775807241a38efc57fd12b1bf351a72`
(final reference), and
`bd25a8ce2ac3b20cc4ef1688920c9f1eedc72bca65a77d5dab937f0a1bd6cdee`
(final replay). Host and local archive hashes matched. The files and independent
verification script remain in the session's `client-task9` evidence directory.

**Next task:** assess audio continuity over a several-minute
steady-state observation, excluding the separately recorded startup interval
from the continuity assertion and using a nonrepeating counter oracle.
E08 owns that longer observation; it should report gaps/errors and duration,
not promise perfect audio or imply a universal stability guarantee. Run
deeper E07 timing diagnostics if the real-client attempt fails to reach
streaming within its declared budget or shows recurring/persistent errors
after startup. The remaining regression inventory follows the slice unless a
specific prerequisite requires it.

### Later: on-demand audio timing diagnostics

**E07/E08 follow-up; not a prerequisite for the early client harness.**
The two observed XRUNs may be transient host contention, but their causes
are unverified. Preserve the failed and successful evidence; do not retry an
XRUN within a case or infer stability from the passing attempts. Do not treat
an isolated synthetic startup XRUN as a user-visible product failure by
itself. Prioritize investigation when the real client cannot reach usable
streaming within the declared room-connect budget, or when errors recur or
audio gaps persist after startup. Keep startup and steady-state evidence
separate so that a startup tolerance does not hide a later stream failure.

Add opt-in timing instrumentation to the audio workers so a test can request
enough evidence to investigate timing failures:

- Record monotonic timestamps and outcomes around PCM waits, reads and writes,
  including failures, plus endpoint identity, clock progress and relevant
  PCM state/buffer observations where they can be obtained safely. Make
  sampling limits and the timing/meaning of any deferred state snapshot
  explicit; do not present a later observation as the exact failure state.
- Keep collection disabled by default and bounded when enabled. The audio path
  must not wait for a log consumer or perform synchronous file/network I/O.
  Use preallocated, nonblocking per-worker storage or an equivalent bounded
  mechanism; move formatting and persistence off the timing-sensitive path.
  Count and report dropped events and any incomplete evidence.
- Integrate diagnostic records with the existing supervisor journal and raw
  evidence, preserving the original failure and cleanup outcome. Do not
  instrument or modify the product executable as a substitute for observing
  the unmodified client.
- **Done when:** focused tests cover opt-in behavior, bounded overflow,
  timestamped PCM errors and cleanup without blocking a worker on a full
  trace buffer. If real-client failures justify host investigation, compare
  instrumentation on and off over equivalent runs, reporting measured timing
  overhead, dropped events, XRUNs and host conditions; retain every outcome.
  Use that evidence to guide E08 continuity work, not to pursue exact startup
  timing absent a user-visible problem, assert an unmeasured latency guarantee
  or invent an SLA.

### Later: T02/T04 support for Nation2 W03

The [suite implementation plan](client-suite-implementation.md#t02-and-t04-reusable-chat-interoperability-support)
owns the staged work, case matrix and acceptance criteria. This is a later,
optional cross-repository tier, not a prerequisite for E06 or Rust-only
parity. Nation2 W03 owns interoperability verification and its actual
ActionHero/browser test setup. A scripted T04 server is useful for independent
Rust characterization but cannot establish compatibility with the actual
Nation2 service.

Extend T02's existing `run` path to supervise the required local actors and
fixture controls, using one case description, one journal, and one terminal
outcome. Before launch, pin each actor's implementation and source/artifact
identity, validate dependencies and bounded readiness, and verify isolation
of all network, DB, Redis and filesystem targets. Nation2's W01 must provide
the approved disposable service environment before its real server is
started. Block on a missing isolation proof or dependency, not on the
assumption that a container alone is isolated.

For each attempt record actor roles and whether each is an actual
implementation, instrumented component, or simulator; raw correlated frames,
commands and observations; independently declared expectations; deadlines;
and verified teardown. Classify fixture/actor failures separately from
behavior mismatches and timeouts, retain the first failure if cleanup also
fails, and never turn a fixture-only pass into an interoperability result.
Protect synthetic secrets and use case-owned files only. T04 does not replace
Nation2's handlers with a mock when W03 claims actual-server coverage.

## Spike findings to carry forward

- The virtual `snd-aloop` cables and `snd-dummy` high-resolution PCM clock
  carried the expected short stereo marker/silence windows in two sets of
  fresh containers. The default jiffies clock produced separately recorded
  failures. These results do not prove host reset, long-run stability,
  blocking-open behavior, complete containment, or physical-device parity.
- The [host controller](../../../tools/client-regression/alsa/probe/run-virtual-clock.sh)
  checks PCM users but does not lease the host-global audio/timer resources.
  Concurrent controllers and non-cooperating host processes can race. A shell
  trap cannot guarantee restoration after host failure or forced termination.
- The [stream probe](../../../tools/client-regression/alsa/probe/pcm-stream.c)
  uses short constant-pattern windows and finite trace/clock limits. It cannot
  detect missing or duplicated identical frames or support the planned soaks.
  Clock health and real-time-safe diagnostic collection need explicit design.
- The [capture verifier](../../../tools/client-regression/alsa/probe/verify-captures.mjs)
  checks capture contents and cleanup messages, but does not establish the
  process exit status or overall run outcome. A valid sample window cannot
  turn a failed run into a pass.
- The [C parameter probe](../../../tools/client-regression/alsa/probe/pcm-common.c)
  calls `snd_pcm_hw_params_set_rate_near` and
  `snd_pcm_hw_params_set_period_size_near`. The client calls the Rust ALSA
  crate's `set_rate` and `set_period_size` in
  [alsa_thread.rs](../../../src/sound/alsa_thread.rs); in `alsa` 0.9.1 those
  wrap the corresponding non-`_near` ALSA functions. `ValueOr::Nearest` is the
  direction argument, not a call to a `*_near` function. Reconcile this with
  the actual pinned dependency before claiming equivalent negotiation; the
  archived T07 description of nearest-value negotiation must not be used as
  proof. Previously observed exact 48 kHz/128-frame settings remain evidence of
  those specific runs.
- Preserve the spike's successful and failed raw logs and their digests from
  the session evidence bundle in durable test artifacts before its session
  storage is discarded. Do not retain only a success summary.

## Scope and boundaries

### Initial scope

1. A versioned, validated case description and a single Rust
   runner/controller, initially exercised against the approved remote Docker
   host. Its default behavior is fail-closed and offline during test runs.
2. Read-only preflight/diagnostics; straightforward trusted-host preparation;
   suite-level resource coordination; container lifecycle; supervised
   test-only ALSA clock and paired PCM fixtures; a journal and result.
3. Case-defined, bounded timing/fault scheduling using both elapsed durations
   and observed-event release. Start with one local HTTP response-hold
   integration and a synthetic event-driven case, reusing the T04 peer
   interface rather than inventing a second service implementation.
4. An independent Rust audio feeder/recorder and verifier, compared with the
   existing C probe on the same controlled environment before the C probe is
   retired. Retain the C probe and prior evidence until that comparison is
   reviewed.
5. A small full-client vertical slice only after environment setup, a T01 reference
   artifact, and the required T04/T06/T07 fixture interfaces exist. No
   reference/candidate parity claim follows from a fixture-only test.

### Deferred, not implicit requirements

- Running a different runtime/hypervisor, production container parity, real
  cloud services, physical Pi/audio behavior, cross-platform support, or
  concurrent audio workers before their isolation is demonstrated.
- General host administration, arbitrary shell hooks, arbitrary privileged
  plugins, global wall-clock changes, or modifying product code to make tests
  pass. A product seam needs separate approval and a documented parity impact.
- Implementing every C01-C15 case or every failure mode in this controller
  work item. Undefined capabilities are reported `blocked`, not simulated as
  successes.

## Architecture

```text
versioned case + artifact manifest
               |
  T02 Rust controller / one journal
    validate -> preflight -> lease -> prepare -> run -> capture
                                             -> teardown -> report
        |                     |                  |
  host boundary          isolated container   independent oracles
  audio lease, timer     client + T04/T06     literal expectations,
  restore/recovery       peers + ALSA workers raw PCM/protocol evidence
```

Recommended implementation is one Rust package/CLI under the existing proposed
`tools/client-regression/runner/` owner, with small modules and bounded
subcommands such as `preflight`, `run`, `diagnose`, and `recover`. Names and
wire formats are proposals until E01 settles them. Host and container worker
modes may use the same binary. A suite-scoped host controller may run with
the privileges needed for Docker and the virtual timer; the host trusts the
test. Avoid a separate security service or fine-grained privilege separation
unless an actual deployment requires it. Ship or stage test-owned artifacts;
do not expose the Docker socket, host user directories, credentials, or
physical devices to the case container.

| Responsibility | Proposed owner and invariant |
| --- | --- |
| Case model | One T02 versioned descriptor; domain fixtures supply typed capability/action definitions, not separate incompatible case formats. Reject unknown versions, unsupported actions, invalid references, contradictory budgets, and unsafe resources before host mutation. |
| Supervisor | T02 owns lifecycle, container/process scope, deadlines, teardown, resource leases, and the sole terminal result. Worker and peer failures flow into it; fixtures do not independently declare a case pass. |
| Host control | A trusted, suite-scoped host controller coordinates the virtual card, clock and timer source, records state needed for cleanup, and reports failures. The container is disposable for the suite; do not expose the Docker socket or unrelated host resources. Docker shares the host kernel. |
| Fixture adapters | T04/T06/T07 implement their own local protocol and signal operations; the controller starts them, checks readiness, dispatches declared actions, and records their events. Extend by adding typed capabilities with a version and tests, not arbitrary descriptor-provided shell commands. |
| Scheduler | One scheduler consumes the T02 event stream, arms actions, observes deadlines, and sends bounded requests to fixture owners. It does not duplicate their networking, audio or protocol implementations. |
| Journal/evidence | One append-only event vocabulary and run manifest, with controller-assigned sequence/monotonic receipt timestamps, source clock identity/timestamps when available, UTC for correlation, raw blob references/digests, artifact identity, outcomes, and cleanup evidence. Do not compare timestamps across clock domains without a defined mapping. Preserve errors and first failures. |
| Comparison | Independent, versioned literals and signal/protocol oracles compare raw observations. Product parsers, codecs, conversion/DSP helpers, and serializers must not generate expected outcomes for parity tests. |

Use the project's existing `alsa` crate for ALSA bindings, with native ALSA
libraries in the tool environment. Pin and record the version actually used;
Rust does not remove kernel, device, timing, or privilege constraints. Prefer
a separately built harness package over linking the whole product by default.
Product library integration is useful for explicitly labeled component tests
such as `SoundCallback`/`alsa_thread::run`, not as the external oracle or a
replacement for testing the unmodified executable. Harness deadlines use a
monotonic clock, not the client's wall-clock helper.

## Case description and scheduling contract

E01 specifies one concrete, versioned machine-readable format; JSON with
tagged action/event variants is a reasonable starting point, not an already
implemented interface. Include at least:

- Case/version/attempt ID, reference or candidate artifact-manifest digest,
  expected observations/oracles, and declared required capabilities.
- Container/image identity and isolation policy; fixture set; local endpoints,
  device/PCM leases, synthetic identity, and case-owned input/output paths.
- Fixture and client readiness predicates; scheduled steps with event
  predicates, correlation IDs, action owner, declared order, and release
  condition; explicit startup, scenario, observation, and teardown deadlines.
- Duration units, allowed timing window, cancellation/restore semantics,
  expected behavior, raw evidence requirements, and cleanup ownership.

For discussion, the following JSON sketches show the intended shape; they omit
the artifact, environment, assertions and other required descriptor fields,
and are **not** runnable cases or a finalized schema. The same scheduler and
peer capability handle both forms:

```json
{
  "schema_version": 1,
  "case_id": "duration-hold",
  "requires": ["http.response_hold.v1"],
  "arm": {
    "actor": "api",
    "action": "hold_response",
    "request_id": "request-1"
  },
  "release": {
    "target": "request-1",
    "after_event": "api.response_held",
    "condition": {"kind": "elapsed", "milliseconds": 2500},
    "tolerance_ms": 250
  },
  "deadlines_ms": {"startup": 10000, "scenario": 20000, "cleanup": 5000}
}
```

```json
{
  "schema_version": 1,
  "case_id": "event-released-hold",
  "requires": ["http.response_hold.v1", "test_driver.events.v1"],
  "arm": {
    "actor": "api",
    "action": "hold_response",
    "request_id": "request-1"
  },
  "release": {
    "target": "request-1",
    "after_event": "api.response_held",
    "condition": {
      "kind": "observed_event",
      "event": "test_driver.continue",
      "correlation_id": "request-1",
      "listen_from": "arm"
    },
    "wait_deadline_ms": 5000,
    "on_missing": "case_timeout"
  },
  "deadlines_ms": {"startup": 10000, "scenario": 20000, "cleanup": 5000}
}
```

Two release forms are required:

1. **Duration:** pre-arm a local fixture to hold a specific response; after the
   fixture confirms that request was received and is held, maintain the hold
   for a declared monotonic duration, then release or close it as specified.
2. **Observed event:** pre-arm a hold; release it when a specified, correlated
   observation occurs, such as a separate client request, UDP packet, or
   explicit test-driver event. The wait always has a finite independent
   deadline and an explicit missing-event outcome.

These are illustrative behaviors, not runnable schema examples. A case must
arm the fixture *before* the matching request can be answered, avoiding a
race between observing a request and issuing the hold. Event matching must
define what happens if an event arrives before the waiter is installed,
multiple events match, the trigger and deadline race, or the actor disappears.
Sequence observations through the journal; do not use fixed sleeps as
readiness. Event-driven waits may also accept a supervised external test
driver, but a human interaction must never make an automated run unbounded.

An expected **client** timeout or retry is an observable case outcome, not the
runner's timeout. A supervisor deadline is an infrastructure guard: if it
expires, preserve the active state and evidence, teardown, and report
`case_timeout`. Missing expected observations are classified according to the
case and evidence; do not guess client fault when a fixture or clock failed.
The requested duration is not a hard real-time guarantee: record actual
trigger/release times and case-declared tolerance. If the environment cannot
meet that tolerance, report the limitation/failure rather than passing on a
nominal timer alone.

To test a client timeout boundary, first identify a timeout actually implemented
by the relevant client path, its trigger and observable result. Hold the
appropriate fixture before the request can complete, choose durations on both
sides of that threshold with explicit tolerances, and verify the resulting
client behavior against the reference. A 2500 ms hold is only a scheduling
example; it does not assert that a particular API operation times out then.
If the client has no timeout on that path, characterize the bounded hold and
supervisor termination instead of fabricating one.

The virtual ALSA clock paces PCM; it is **not** a simulated application clock.
Do not advance host time or accelerate the unmodified client's wall clock to
make a timeout happen. Synthetic-time component tests and any process clock
seam are separate, explicitly authorized tiers and do not replace real-time
confirmation.

## Trusted-host lifecycle and recovery

- Resolve test-only `Loopback`/`Dummy` identities and actual device nodes;
  check the clock and timer source, and avoid assuming card indices. Assess
  possible effects on existing host audio workloads before mutation.
- Coordinate cooperating suites so they do not contend for the same virtual
  PCM and timer. Record enough state to identify a stale suite and restore the
  timer after interruption; report unresolved cleanup rather than silently
  reusing a broken environment. Do not disturb unrelated audio workloads.
- Separate initial module provisioning from suite execution. Stop the
  suite-owned container and clock, restore the timer, and retain the original
  failure alongside any cleanup failure. On a crash, inspect the retained
  state and perform or instruct recovery before the next suite.
- Keep tests offline by default and attach only the virtual devices and files
  needed by the suite; do not mount host user directories, physical devices or
  the Docker socket. The container is trusted and may be writable and remain
  alive for the suite. Verify cleanup and reset between cases as needed rather
  than assuming a fresh container for each case.
- Docker does not reset the shared host kernel. Explicitly reset or check the
  host-global timer and virtual PCM state required for repeatable tests.

## Extensibility and broader use cases

These are candidate adapters or later tiers, not promises of initial coverage.
All retain the case model, lifecycle, evidence, and one scheduler.

| Use case | Extension and constraint |
| --- | --- |
| REST/WS timeouts and reconnection | Local peer holds, closes, delays or releases a correlated request/frame; compare real client observations, not the fixture's expectation alone. T04 owns wire behavior. |
| UDP loss/reorder/jitter | Local peer scripts bounded packet send/drop/reorder schedules; T06 owns independent packet bytes and sequence observation. Do not impair shared-host networking. |
| ALSA faults and continuity | Clock loss, device busy, stalls, underruns or constrained parameters only where a safe fixture can produce and observe them. Unsupported fault injection remains `blocked`; do not change production code without approval. |
| Audio quality and drift | Sequence-bearing stereo fixtures, capture windows, gap/duplication/order checks and repeated-reference calibration. The current two cables share one clock and do not prove independent-clock drift. |
| Lifecycle/resource resilience | Supervised process termination, fixture loss, safe filesystem effects, resource contention, and bounded cleanup. Never target unrelated processes, devices or user files. |
| Pi/OS simulation | T09 fake raw hardware boundaries; the real client policy remains in place. Hardware-only claims remain outside the virtual suite. |
| Soak, CI and remote workers | Longer, continuously supervised clock/fixture sessions, explicit budgets, stable artifacts, and retained evidence. Multiple workers require proven disjoint resources; a shared host is not performance isolation by itself. |
| Support diagnostics | A read-only environment report and opt-in active self-tests may reuse the controller's observations. A product-facing diagnostic is a separate decision and must not silently change the host. |

For diagnostics, include actual image/kernel/ALSA versions, card identities,
clock source and liveness, requested/negotiated PCM settings, readiness,
XRUN/errors, process exits, ownership, teardown, and requested versus actual
fault timing. Offer a human summary and machine-readable data. Keep
real-time-path collection bounded and nonblocking where feasible; report
dropped/limited trace data explicitly. Recorded scheduling statistics are
diagnostic evidence, not an invented latency SLA.

## Implementation handoffs

These are the existing ownership and acceptance contracts for the
[sequential tasks](#execution-sequence-from-here-to-a-client-run) above. Do not
start a dependent task until its listed prerequisites are available; tasks may
report `blocked` with evidence rather than inventing a capability.

**Historical progress snapshot:** E01's initial client and actor descriptor/validation is complete;
real-client capabilities remain blocked until implemented. E02 has a cooperative
file-lease/recovery-intent primitive and read-only audio inspection, but no host
controller or recovery procedure. E03 has scheduler, journal and raw-evidence
primitives wired into a fixture-only Docker supervisor, but not a general
multi-actor/client supervisor.
E04 has a Rust parameter probe and
sequence verifier, but no Rust streaming/clock port or host comparison. E05
has a narrow local scripted HTTP peer and case-driven adapter, with tests for
duration release, driver-event release and missing-event cleanup. The CLI
self-test and Docker run use a synthetic client and simulated driver, not the
product; the general client runner and complete T04 interface do not exist. See the
[current-state contract](../../architecture/client-regression-runner.md).
E02–E05 are not complete; E06–E08 remain unimplemented.

On 2026-11-29, a device-free, network-disabled, read-only Docker container on
`genie1` ran 22 runner-library and four peer tests successfully (container
exit status 0). It had no mounted host paths or exposed devices, used an
unprivileged user, and dropped all capabilities. Its temporary container and
image were removed and the loopback timer remained unchanged. This tests the
library primitives and local loopback peer only; it is not E02 containment
acceptance, an ALSA probe comparison, or a client parity result. The retained
session log has SHA-256
`7ee3446e6b5fc7ccaed62b2480ca7b694303a8caa3a46c144c39ff13bde91f20`.

A later fixture-only run on the same host passed both example cases in a fresh
device-free, network-disabled, unprivileged container with no host mounts or
capabilities and a **writable** container filesystem. The container exited 0
and was removed; the host timer remained empty. The 2,500 ms duration case
measured 2,681.148 ms between peer source events (within its 250 ms tolerance);
raw wire evidence digests and terminal cleanup were independently checked.
The session log SHA-256 is
`d1cfc526e4afa592ffb814662829087113f760f3396d56e3114da4caf250b57f`.
This does not establish E02 isolation/recovery, ALSA parity or client behavior.

| ID / prerequisites | Work and target | Done when |
| --- | --- | --- |
| E01 — none | Define the T02 case schema, capability/action/event vocabulary, result contract and validation in the runner package. Document exact paths and ownership. | Valid duration and event-release examples parse; unknown versions/actions, missing deadlines, bad references, unsafe resources and impossible schedules fail before mutation. The schema expresses a reference/candidate role without using candidate code as its oracle. |
| E02 — E01 | Implement the trusted-host, suite-scoped container lifecycle, resource coordination, preflight and practical interruption recovery. | Cooperating suites do not simultaneously use the same audio/timer resources; test normal cleanup, interruption recovery, timer restoration and error reporting. Tests are offline by default and the container is not given unrelated host resources. A container reset is not a host-kernel reset. |
| E03 — E01 | Implement T02's single journal, typed event correlation and duration/event-release scheduler; fixture actions use owner-provided interfaces. | Tests cover pre-arm ordering, early/duplicate/missing events, event/deadline races, cancellation, actor failure and cleanup. Actual monotonic trigger/release timing and declared tolerance are recorded; expected client timeouts remain distinct from supervisor `case_timeout`. Every failure retains a terminal result and raw evidence reference. |
| E04 — E01, E02, E03 | Port parameter, clock, feeder/recorder and verification behavior to Rust; keep the C spike temporarily for comparison. | Reconcile exact versus `_near` setters and blocking/mmap distinctions with the actual client binding. On the approved host, compare C and Rust requested/negotiated parameters, both cables, swapped markers and silence, clock health, raw captures and cleanup from two fresh containers. Verify distinct nonconstant channel sequences can expose swaps, gaps and duplicates; deliberately corrupted inputs fail. Preserve earlier failures and do not interpret a successful capture as a successful failed run. |
| E05 — E01, E03; minimal T04 peer available | Integrate a local HTTP hold/release and a synthetic event-driven release through T04's peer contract. No production service or duplicate peer stack. | The fixture is armed before the request, proves the hold, releases after the declared duration or correlated event, and records actual ordering/timing. Cover missing events, timeout and teardown. No fixture-level pass is reported as client parity. |
| E06 — E01–E05; T01 reference artifact and required T04/T06 fixtures available | Run a minimal unmodified-client slice driven by case descriptions, including one duration boundary and one bounded event-release scenario. | Record independent client/peer/audio observations and raw evidence; distinguish expected client timeout, mismatch, harness error, case timeout and cleanup failure. Repeat from equivalent clean environments and preserve differences. Reference and candidate never overlap on shared PCM/port resources. |
| E07 — E02, E03, E04 | Add read-only `diagnose` reporting, explicitly opt-in active audio self-tests, and [on-demand audio timing diagnostics](#later-on-demand-audio-timing-diagnostics). | Human and machine-readable reports identify actual capabilities, versions, device/clock state, PCM parameters, timing, errors and cleanup. Default inspection does not mutate host state; active tests require declared test-only resources and report their side effects. Timing collection is opt-in and nonblocking on the audio path; trace limits, dropped events and measured overhead are visible. |
| E08 — E02–E06 | Establish longer audio/clock continuity and suite integration; coordinate T10 soak and additional adapters separately. | Clock monitoring and teardown work beyond the spike's 20-second limit. A bounded sustained test reports timing/PCM failures without retries; the planned T10 soak is separately executed or explicitly blocked. Release-gate cases require at least five planned unchanged-reference self-replays and independently tested comparators before candidate comparison. |

E02 may use one on-demand suite supervisor with the host privileges it needs;
no separate privileged service is required. A lock coordinates cooperating
suites, not arbitrary host users. E05/E06 have external peer/artifact
prerequisites and must not fabricate them.

## Completion

- The Rust controller runs the described case-driven vertical slice and has
  measurable automated checks for schema rejection, isolation, scheduling,
  audio, recovery and negative controls. Unsupported requirements remain
  explicit blockers.
- Raw evidence, manifests, per-attempt terminal outcomes and cleanup results
  are durable and reviewable. The first failure is retained, and reference
  stability is established before using a case as a release gate.
- The [spike](vm-alsa-feasibility-spike.md), T07/T02-derived plans and affected
  suite documentation reflect verified behavior, including the corrected ALSA
  setter contract and the shared-host reset/containment limitations.
- Update the relevant authoritative architecture/navigation docs with
  **implemented and verified** behavior before moving this completed plan to
  `work-items/archive/testing/`. Do not archive the separate spike until its
  own completion criteria or an explicitly approved replacement are satisfied.
