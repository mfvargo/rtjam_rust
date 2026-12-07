# Client regression runner: current state

The standalone [runner package](../../tools/client-regression/runner) validates
a narrow version 1 JSON case descriptor and provides test-only scheduler,
journal, lease, audio and local peer primitives. It is separate from the
product Cargo package and does not depend on product code. The runner CLI
supports descriptor validation, fixture and peer self-tests, fixture-only Docker
`run` and single-case host-audio `run-audio` paths, an experimental
real-client `client-probe`, synthetic audio and network identity probes, and
audio recovery:

```sh
cargo run --manifest-path tools/client-regression/runner/Cargo.toml -- \
  validate tools/client-regression/runner/examples/duration-hold.json
cargo run --manifest-path tools/client-regression/runner/Cargo.toml -- \
  validate tools/client-regression/runner/examples/client-event-hold.json
cargo run --manifest-path tools/client-regression/runner/Cargo.toml -- \
  fixture-self-test tools/client-regression/runner/examples/duration-hold.json /tmp/rtjam-fixture-output
cargo run --manifest-path tools/client-regression/runner/Cargo.toml -- \
  peer-self-test /tmp/rtjam-peer-output
cargo test --manifest-path tools/client-regression/peers/rtjam_peer/Cargo.toml
cargo test --manifest-path tools/client-regression/runner/Cargo.toml
```

## Real-client execution architecture

The experimental `client-probe` runs the **actual supplied `rtjam_sound`
executable as a child process inside a disposable Docker container**, not on
the host and not in a separate container. The host runs the supervisor; the
same runner executable is staged into the container and runs there as the
client worker. Its local fixtures and the client share the container's network
namespace:

```mermaid
flowchart TB
    subgraph host["Docker host"]
        inputs["JSON case + manifest + client executable + image"]
        supervisor["Runner supervisor<br/>identity, Docker, lease, cleanup"]
        alsa["Host kernel ALSA<br/>Loopback cables + Dummy clock"]
        output["Host output<br/>journal, summary, worker evidence"]

        subgraph container["Disposable container: network none"]
            worker["Runner client worker<br/>scheduling and observations"]
            client["Actual rtjam_sound<br/>child process"]
            http["HTTP fixture<br/>registration and ping"]
            ws["WebSocket fixture<br/>commands and telemetry"]
            udp["UDP audio peer<br/>streaming cases only"]
            audio["Audio fixture<br/>feeder, recorder, clock"]

            worker -->|"starts and controls"| client
            worker -->|"schedules and observes"| http
            worker -->|"schedules and observes"| ws
            worker -->|"schedules and observes"| udp
            worker -->|"controls"| audio
            client <-->|"HTTP over loopback"| http
            client <-->|"WebSocket over loopback"| ws
            client <-->|"UDP audio over loopback"| udp
        end

        inputs --> supervisor
        supervisor -->|"creates container; stages and starts worker"| worker
        audio -->|"feeder writes Loopback 0,0"| alsa
        alsa -->|"Loopback 1,0 capture"| client
        client -->|"Loopback 1,1 playback"| alsa
        alsa -->|"recorder reads Loopback 0,1"| audio
        worker -->|"transcript and raw evidence copied out"| supervisor
        supervisor --> output
    end
```

In outline:

1. The host supervisor validates the case, verifies the artifact and image
   identities, acquires the host audio lease, and prepares the virtual ALSA
   devices. It creates a container with no external network and only the
   required virtual audio devices attached, then stages and rechecks the case,
   client executable and runner. A synthetic MAC is provisioned inside the
   isolated network namespace; it is not an external network connection.
2. The container worker starts its local HTTP, WebSocket and audio fixtures
   and, for streaming cases, a UDP peer. Once ready, it launches the client
   with case-owned settings pointing to those local fixtures. The HTTP and
   WebSocket peers stand in for the service; the UDP peer supplies scripted
   audio replies, not a full broadcast server.
3. The audio fixture writes a known signal into a host-kernel Loopback cable
   that the client reads as microphone input. A second cable carries the
   client's playback to the fixture's recorder. Dummy supplies the clock;
   the container accesses these shared kernel devices through the attached
   device nodes, not a physical sound card.
4. The worker drives the JSON-described scenario, checks its applicable
   observations and records evidence. The supervisor copies and verifies
   that evidence, removes the container, restores host audio state and
   writes the terminal result. The host journal's terminal result is
   authoritative, including cleanup status.

The general `run` path does **not** execute the client; it is fixture-only.
Even `client-probe` implements only the supported single-client case shapes.
Hold-only cases do not assert usable audio; streaming cases add specific
UDP and playback assertions. These local peers do not establish live service
interoperability, full-system behavior or long-duration stability.

## Functional reference suite

The [suite tool](../../tools/client-regression/suite/suite.py) runs the five
streaming and status examples below against a selected artifact. Its
[reference definition](../../tools/client-regression/suite/reference.json)
pins the case-template hashes, reference client and manifest hashes, and
Docker image ID. The image recipes are retained in the tree, but their mutable
base and packages do not promise a bit-reproducible image; preserve the pinned
image separately. The existing reference artifact bundle is Git-ignored and
also needs separate preservation. A verified export of the pinned image is
cached locally at
[`artifacts/rtjam-functional-image-e287ae72e31e.tar`](../../tools/client-regression/artifacts/rtjam-functional-image-e287ae72e31e.tar),
with archive SHA-256 recorded in the reference definition. This ignored
cache is not a backup or a guarantee the image is available elsewhere.

Run on the Docker host with Python 3.11 or newer, using absolute paths and an
empty or previously initialized private run root owned by the invoking user:

```sh
sudo -A python3 tools/client-regression/suite/suite.py run \
  --root /path/to/private-runs --runner /path/to/rtjam-regression-runner \
  --manifest /path/to/manifest.json --artifact /path/to/rtjam_sound \
  --image e287ae72e31e18929bcfebd6863b8073c3a3f451468ef51df1c5633ad1e088ed \
  --repetitions 3
sudo -A python3 tools/client-regression/suite/suite.py prune \
  --root /path/to/private-runs
```

By default all five cases run three times, serially, without retrying failures.
Repeat `--case <case-id>` to select a subset. The tool refuses changed case
templates, a different image, or a reference artifact/manifest that differs
from the pinned identities. For either artifact role, it binds only the
manifest digest, role, image, attempt and HTTP `gitHash` identity from the
manifest's `artifact.version_output`; the remaining stimuli and expectations
come from the frozen JSON templates, not from the candidate. A candidate
manifest must declare `artifact_role: candidate`, `artifact.path`,
`artifact.sha256` and its single-line `artifact.version_output`.

The tool checks the terminal journal and independently verifies passing raw
evidence before writing a compact success record under `summaries/`, including
identities, terminal result, criteria and measured observations. It then
removes the completed success's raw working directory. Failures with confirmed
cleanup retain the input, manifest, runner logs, supervisor output, worker
evidence, verifier and suite result under `failures/<case>/<attempt>/`.
Unconfirmed cleanup or a missing terminal record stops the suite and leaves
the attempt under `active/` for inspection and recovery; later suite runs
refuse to start until unfinished attempts are addressed. The root lock
excludes concurrent suite and prune operations; `prune` explicitly removes all
but the newest three completed failures per case and never scans `active/`.
After confirming host recovery, preserve and manually move an unfinished
attempt out of `active/`; the tool does not automatically discard it.
No automatic pruning occurs. Place run roots under the ignored
`tools/client-regression/runs/` or another private cache, not in Git.

The copied [independent verifier](../../tools/client-regression/suite/verify.py)
can also inspect a retained passing worker output with the runner, artifact,
manifest and image hashes supplied explicitly; its CLI documents the
required arguments. It checks retained hashes, commands, status and
case-specific UDP/PCM criteria, not arbitrary future case types.

On `genie1`, three serial attempts of each frozen reference case passed, with
independent verification and confirmed cleanup. A distinct existing
candidate binary with embedded version
`ebbde4a2e659cd2f824e968c08dcf6f6beda505a` and SHA-256
`5fad1ac8d94e5c82772531134fdd2e7cedd09faf2cee0cf141b55a81874f62c2`
passed each case once using the same templates and candidate-specific
identity binding; its build provenance was not independently established.
A deliberately incorrect candidate identity produced a retained
`behavior_mismatch` with the unexpected raw HTTP request and verified
cleanup. The ignored
[`runs/step5-genie1/`](../../tools/client-regression/runs/step5-genie1/)
contains compact summaries and this negative-control failure. These
single-host repetitions do not prove stability, Pi behavior or a release gate.
One additional reference-stream smoke test passed after the unfinished-attempt
guard was added.
The pinned image is `linux/amd64`; a Pi run needs an explicitly established
platform-specific image and reference definition rather than silently
substituting a different image.

## Commands and execution modes

For the Docker path, use
`rtjam-regression-runner run <case.json> <new-output-dir> <manifest.json> <artifact>`.
First replace the fixture example's placeholder artifact-manifest digest and
image digest with real values. The manifest must contain `artifact_role`,
`artifact.path` (the supplied artifact's filename), and `artifact.sha256`.
The image digest is Docker's local `sha256` image ID without the prefix, not
a mutable tag. Startup includes Docker operations and remote copies; size
the case's startup budget accordingly. A missing image or mismatched artifact
is not a pass.

`network-probe` takes the same arguments as `run` and requires an image with
`iproute2`. It adds only `NET_ADMIN` to its network-disabled container for a
root setup operation; the container and synthetic worker run as UID/GID
65534 with no-new-privileges. It checks that veth is already loaded before
creating interfaces, inspects the isolated topology and routes, and records
the selected MAC in the supervisor journal. This is a network identity
experiment, not a client or audio test. The
[probe Dockerfile](../../tools/client-regression/runner/Dockerfile.network-probe)
uses a local mutable base and unpinned packages and is not a reproducible suite
image.

`client-probe <case.json> <new-output-dir> <manifest.json> <artifact>` runs
on the Docker host as root under the same audio lease and recovery lifecycle.
It supports one `rtjam_sound` actor, one HTTP fixture, one single-client
WebSocket fixture, and one audio fixture. It supports an elapsed HTTP hold or
an observed client WebSocket message following one declared fixture send.
For the latter, `send_after_http_hold` names a literal sent message; it is
queued after the held-response observation, and source timestamps must order
hold, send, client trigger and release. The streaming case additionally
schedules its declared mute after the baseline. It rejects extra actors, test
drivers, undeclared outbound messages and unsupported release shapes before allocation.
The client must use
`hw:Loopback,1,0` capture and `hw:Loopback,1,1` playback. The example
duration descriptor's placeholder image digest must be replaced with a
locally available image ID; the image must contain `iproute2`, CA certificates
and the utilities required by the network/audio supervisor. Use a fresh output
directory and suitably sized deadlines. This is a deliberately narrow
experimental path, not a general implementation of the blocked capabilities.

The worker starts the verified executable after fixture readiness, observes
HTTP/WebSocket events and the elapsed hold, and starts the feeder and recorder
after ALSA control reports aggregate opens in the corresponding directions.
Those counts do not identify an owner or subdevice, and a competing
non-cooperating host process could race the lease. In the hold-only cases a
recorded capture is not an audio assertion: a pass means only declared event
observations and capture completed with cleanup. The separate streaming case
adds the explicit signal and connection checks below, not a long-duration
continuity guarantee.

On `genie1`, the final runner SHA-256
`9779b1e99dc72ac5fec7669f062a03e5eef26b83a599ecd48b091c918dcbe7e8`
ran the unchanged reference client through registration, a 2.5-second
registration response hold, WebSocket create/join messages, ping and a
48,000-frame ALSA capture. The receipt-time hold was 2.682 seconds, within
the case's 1.5-second tolerance; cleanup was verified. The capture was entirely
silent. No broadcast server was connected and usable audio is **not**
established. Earlier attempts, including the first failed internal dispatch
and three HTTP completion-accounting failures, are retained along with two
earlier passing observations in `files/client-task7/evidence.tar`; the final
attempt is in `files/client-task7/final-attempt.tar` in the session workspace.
The host timer was restored, the inspected PCM endpoints closed and the
container removed. These attempts alone did not establish the E06 event case or
reference parity.

The [single-client Primus event case](../../tools/client-regression/runner/examples/client-primus-event-hold.json)
holds the HTTP ping response, sends a literal Primus ping, and releases on the
actual client pong. On `genie1`, this case and the duration case each passed
twice from equivalent recorded environments, with independent checks of raw
HTTP/WebSocket bytes, source ordering, hold duration, hashes and cleanup. The
four captures were silent and do not establish streaming. An earlier attempt
gated the WebSocket handshake and failed when the client timed out; its
evidence is retained. The final tested runner SHA-256 is
`0ed7c5c1085b73686c1b4c5ed7f2ec45231e39ed79f31313e1c89a400e5b24fa`.
See the [controller plan](../work-items/testing/rust-environment-controller.md#8-execute-and-replay-the-e06-cases-on-the-host-e06--complete)
for timings, evidence locations and limitations.

Successful validation means **only** that the descriptor parses and satisfies
the current static checks. The command separately reports execution blockers;
it exits successfully for a valid but blocked descriptor. It does not check
the actual artifact/image contents, establish isolation, run a case, or
establish parity. Validation does not create containers, spawn the client, touch
ALSA, start network peers, or mutate host state. The fixture self-test starts a
local HTTP peer and synthetic client only; run it inside an appropriately
isolated container when isolation is required. `peer-self-test` likewise uses
synthetic traffic and IPv4 loopback on the machine where it runs, without
Docker, ALSA, an artifact, or a case descriptor. If a valid case declares
unimplemented requirements, both execution paths report `blocked`, exit 2, and
do not create their output directory or start fixtures. The separate parameter
probe described below can open virtual PCM devices. Cargo itself may build and
resolve dependencies as usual.

## Contract and ownership

[lib.rs](../../tools/client-regression/runner/src/lib.rs) owns the descriptor,
validation, and the planned T02 terminal-result codes.
[actors.rs](../../tools/client-regression/runner/src/actors.rs) owns actor,
client-configuration, endpoint and paired-PCM validation.
[main.rs](../../tools/client-regression/runner/src/main.rs) owns the CLI.
[supervisor.rs](../../tools/client-regression/runner/src/supervisor.rs) owns the
Docker lifecycle, identity checks and terminal journal;
[worker.rs](../../tools/client-regression/runner/src/worker.rs) runs the fixture
and dispatches the experimental [client worker](../../tools/client-regression/runner/src/client_worker.rs)
inside the container.
[stream_schedule.rs](../../tools/client-regression/runner/src/stream_schedule.rs)
owns the streaming case's time-driven actions and status transitions; the
client worker executes those actions and owns fixture and process lifecycle.
[client_stream.rs](../../tools/client-regression/runner/src/client_stream.rs)
owns the stream descriptor and signal oracles, and
[client_evidence.rs](../../tools/client-regression/runner/src/client_evidence.rs)
owns case-specific pass-evidence checks invoked by the supervisor.
The [CLI tests](../../tools/client-regression/runner/tests/cli.rs) verify that
validation does not claim case execution and that unsupported execution and
missing-file inputs fail.
The [duration](../../tools/client-regression/runner/examples/duration-hold.json)
and [event](../../tools/client-regression/runner/examples/event-hold.json)
examples are fixture-only self-test inputs, not product-client test
cases. They describe a fixture-level observation, not an external client
assertion. The HTTP fixture's method, path, body, response status and body are
literal scripted values; they are not generated by product serializers.
The [client duration](../../tools/client-regression/runner/examples/client-duration-hold.json)
and [client event](../../tools/client-regression/runner/examples/client-event-hold.json)
examples describe real-client cases. Normal `run` remains blocked for both;
the elapsed example can be used with `client-probe` after supplying the image.
The multi-actor event example remains unsupported; the single-client Primus
event example above is supported by `client-probe`.
The [client streaming example](../../tools/client-regression/runner/examples/client-stream.json)
is also supported by `client-probe` after supplying the host image digest; it
uses the explicitly limited streaming contract described below.
Their image digest and the event example's scripted-peer digest are
placeholders. Their reference manifest digest identifies the local baseline
captured in [reference build notes](runtime-and-development.md#reference-client-artifact);
validation does not establish that it is present or matches the executable.

The initial descriptor requires case/attempt identifiers, area/tier/priority,
reference/candidate role and artifact manifest digest, image digest, loopback-only
network, case-owned filesystem, locally administered unicast synthetic MAC,
capabilities, fixtures, fixture readiness, one HTTP hold and release,
expectations, evidence, cleanup owner/policy, and independent positive
startup/scenario/observation/teardown budgets in milliseconds. SHA-256 fields
are lowercase 64-character hexadecimal strings. The fixture-side `request_id`
is a scripted exchange label, not a requirement that the client sends it.
HTTP port `0` denotes a dynamically allocated port; nonzero ports are
declarations only. An HTTP fixture may declare up to 63 ordered `subsequent`
exchanges, each with a unique `request_id`, request and response. Its initial
exchange may also specify a `request_id`; when omitted it defaults to the
hold's ID. The hold names exactly one scripted exchange, including a later
exchange when the initial ID is explicit. Other exchanges are answered
immediately. The fixture adapter correlates each request and response with its
own ID. The fixture-only executor drives the entire ordered sequence with
synthetic traffic, waits for all responses after the scheduled release, and
retains a separate raw request and response for each exchange.

Optional named actors declare a role and implementation identity, readiness,
local endpoints and connections. An `rtjam_sound` actor uses the case's
artifact-manifest digest, a relative case-owned working directory, references
to local HTTP and WebSocket endpoints, URL paths, `no_loopback` and explicit
paired test Loopback PCMs. The client probe generates `settings.json`
in that working directory and resolve dynamically allocated ports into local
URLs; the descriptor does not accept arbitrary external hosts or shell
commands. The client's MAC is obtained from its network environment, not from
`settings.json`. `--network none` alone does not provide it.
The experimental fixture-only `network-probe` command provisions two inactive
namespace-local veth endpoints with the declared MAC and validates the
topology and the reference MAC selector before running the synthetic worker.
It is separate from `run` and does not launch the client. A fixture-only
probe passed on `genie1` with verified container removal; the experimental
client probe uses the same provisioner.
Only one `rtjam_sound` actor is allowed in this loopback-only namespace because
the product binds UDP port `9991`.

[client_actor.rs](../../tools/client-regression/runner/src/client_actor.rs)
provides a preliminary client-launch primitive: given fixture addresses resolved
from a validated case, it writes case-owned `settings.json`, selects the
declared ALSA devices, and starts a process with bounded stdout/stderr capture
and process-group cleanup. Its caller must first verify the artifact and
establish container isolation; process-group cleanup alone does not prove that
the whole container or escaped descendants are gone. The experimental client
worker uses this primitive, journals process evidence and relies on the
supervisor for MAC provisioning and whole-container cleanup.

An audio fixture names feeder/recorder endpoints on the opposite sides of the
client's PCM pair, a capture ID and frame count, and a continuous sequence
input with an initial frame index. `audio_ready` means the fixture is armed;
`audio_capture_recorded` identifies a capture, not a waveform comparison.
[audio_fixture.rs](../../tools/client-regression/runner/src/audio_fixture.rs)
contains an initial case-derived clock, feeder and recorder primitive. It
can activate feeding separately from recording, or activate both together,
and can drain playback before starting a delayed capture window. It
streams the requested number of raw frames to a hashed file, and reports
errors and bounded shutdown. Split activation permits the client worker to feed
client capture before waiting for client playback; it does not itself detect
either client endpoint's state. Its sequence generation, capture boundaries and lifecycle
controls have unit tests and it is wired into the experimental client worker. A separate
synthetic host probe exercises its ALSA path, with intermittent XRUN failures
described below. The caller must establish the audio lease and
choose an observed, non-circular activation point; WebSocket readiness alone
does not prove that the client's PCM endpoints are open. Capture may include
startup silence and does not establish waveform alignment or an audio assertion.
General real-client audio capabilities remain blocked. The example input pattern is
periodic and inherits the [sequence verifier](../../tools/client-regression/runner/src/signal.rs)'s
8192-frame limitation.

The opt-in `case-fixture-open-observation` synthetic probe queries Loopback
PCM availability through the ALSA control device, before and after the
synthetic peer opens capture and playback. On `genie1`, in the existing
leased network/audio container, capture availability changed from 8/8 free
to 7/8 and then playback from 8/8 to 7/8; the probe passed and container
removal and host audio cleanup were verified. The runner SHA-256 was
`88771e594c247c8aa7380197c94d1ea0a2799aefac6f66de4bab1340a6098647`.
The evidence is retained in the session workspace under
`files/pcm-open-observation/evidence.tar`. These are aggregate device/direction
counts, not proof of which subdevice or process opened it, of PCM
configuration, or of actual client streaming. Another host process could
race despite the preflight ownership check. No real client was run.
In a separate device-free, unprivileged container using the same image,
`/proc/asound` was an empty masked directory; this does not establish
visibility in every container configuration.

WebSocket fixtures declare a local port, path and literal message scripts.
Incoming messages may set `body_match: "json"` to compare parsed JSON values
without depending on object key order; the default is exact text. The
[WebSocket adapter](../../tools/client-regression/runner/src/websocket_fixture.rs)
maps a single client's connection and scripted messages to case events and
exposes raw TCP chunks. It rejects scripts naming multiple peer actors and is
connected to the experimental client worker for incoming messages.
Connection and message events name the observing actor, a correlation label
and `peer_actor`; a message label must match the declared direction and peer.
For other actors, local endpoint declarations and connection references
identify the counterpart. A planned `websocket_send` actor stimulus names a
connected fixture endpoint, a fixture-declared received message, and an
observed event after which to send it. The event example specifies a scripted
peer sending after the registration response is held; it is not a browser or
a synthetic driver event. The future supervisor must retain an early trigger
and send once the peer is connected, rather than losing it while readiness
progresses. Stimuli are not executed yet. Top-level readiness covers fixtures; per-actor
readiness may refer to a different observer, such as the API fixture seeing a
client request. The eventual supervisor must allow actor readiness to progress
alongside the armed schedule, rather than wait for a post-release event before
releasing the response. The validator rejects the direct circular case where
the client must connect to its WebSocket before its registration response is
available, including when registration follows an earlier held exchange. It
does not prove arbitrary cross-actor causality.

The `elapsed` release declares a hold duration and allowed tolerance; the
`observed_event` release declares an exact actor/event/correlation match,
bounded wait and missing-event classification. It can name a driver event or
the held exchange's HTTP request event or a correlated WebSocket observation. The
[scheduler](../../tools/client-regression/runner/src/schedule.rs) models
early, duplicate and correlated events, monotonic deadlines, measured release
timing and failure decisions. The
[HTTP fixture adapter](../../tools/client-regression/runner/src/http_fixture.rs)
installs the scripted hold before accepting requests and translates the
[local peer](../../tools/client-regression/peers/rtjam_peer/src/lib.rs) events.
The [fixture self-test](../../tools/client-regression/runner/src/fixture_selftest.rs)
uses them with a synthetic client and driver, writes a new private output
directory containing a journal and raw request/response evidence, verifies
blob digests and cleanup, and reports a terminal fixture-only outcome. It
supports one HTTP fixture; other declared HTTP fixtures are blocked. Driver
continue events are synthesized, not observed from the product. Scheduler
timestamps are controller receipt times; fixture source timestamps use the
same process monotonic clock and an origin established before fixture startup.
The self-test checks both source and receipt timing for elapsed holds. It does
not verify artifact/image digests, implement arbitrary oracle IDs, or establish
isolation. Both execution paths listen for release events from the arm point,
as specified in the
[controller plan](../work-items/testing/rust-environment-controller.md).
The test driver emits its synthetic continue event after the hold by default;
set its optional `emit_continue` to `false` to exercise a missing-event
deadline.

### Synthetic client-facing peer interfaces

The independent [peer package](../../tools/client-regression/peers/rtjam_peer)
provides:

- Ordered HTTP request/response steps with per-step deadlines, exact or
  structural JSON body matching, optional hold/release, request IDs, and raw
  requests and responses. A literal registration response can supply the
  token used by a following scripted ping. Rules are installed before binding;
  unmatched requests fail instead of receiving a generic success.
- A [WebSocket peer](../../tools/client-regression/peers/rtjam_peer/src/websocket.rs)
  with one connection, path-checked upgrade, ordered exact-text or structural
  JSON expectations and named literal outgoing text. Events include message
  IDs and ordered raw TCP read/write chunks, including the upgrade; chunks do
  not necessarily correspond to individual frames. The caller must drain the
  bounded event queue. Queue overflow is an error, not dropped evidence.
- A [UDP peer](../../tools/client-regression/peers/rtjam_peer/src/udp.rs)
  with ordered length-checked datagram expectations, explicit per-bit masks
  for dynamic fields, named literal outbound packets and raw observations.
  Its independently parsed 28-byte header uses big-endian integers. The
  540-byte stereo golden test checks header offsets, planar samples and
  corruption without importing the product codec.
- A separate [bounded UDP stream peer](../../tools/client-regression/peers/rtjam_peer/src/udp_stream.rs)
  records received and sent datagrams with monotonic timestamps and addresses.
  It accepts explicit sends and can reply to each packet from a specified
  loopback sender using one or two alternating literal packets with an
  incrementing sequence.
  Evidence capacity, invalid datagrams, unexpected senders, deadline expiry,
  and undelivered queued sends are reported as failures; the datagram that
  exceeds capacity is retained in addition to the configured record limit.
  The experimental streaming client probe persists its datagrams and index;
  the peer alone does not detect kernel-level packet loss.

The peers bind IPv4 loopback only. WebSocket and UDP use a single overall
deadline; HTTP uses a deadline for each step. Controls and event queues are
bounded and shutdown stops and joins each peer within a caller-supplied
deadline. Peers report observations and failures, not case outcomes.
[peer_selftest.rs](../../tools/client-regression/runner/src/peer_selftest.rs)
starts all three, exercises them with synthetic local clients, records a single
runner journal and hashed raw evidence, and verifies peer shutdown. Its
terminal result is scoped to the synthetic check, not client parity.

These library interfaces support the narrow case-driven HTTP, WebSocket and
streaming client probes described above. The current WebSocket peer does not
implement multiple simultaneous clients, reconnect, or the planned correlated
multi-actor event example. The example's separate peer and client connections
therefore require additional integration. General UDP scripts remain future
work; the single-client network namespace isolates its fixed port `9991`.

### Experimental real-client streaming cases

The optional `stream_probe` in the examples is deliberately narrow: one client
with local monitoring disabled, a one-second cable-A capture, a post-registration
HTTP hold, and literal WebSocket user messages for `RoomChange` (21) and
`MuteToRoom` (36). The room name and UDP port/IDs must agree with the
registration response and commands. The UDP peer binds IPv4 loopback, accepts
only `127.0.0.1:9991`, and sends one 128-frame stereo reply per received
packet. It alternates independently specified +0.25/-0.25 left samples and
zero right samples; its remote ID is distinct from the client. The
token-named WebSocket control room is not the UDP audio room. The peer accepts
only named-room `UnitChatRobot` level and ping telemetry outside the ordered
script and preserves raw WebSocket chunks.

The worker starts draining playback when the client opens it, waits for UDP
traffic and the declared warmup, then records exactly 48,000 stereo S16LE
frames. Both the first outgoing datagram and completion of the marked capture
must fall within the declared connect budget. A literal mute is sent after the
declared baseline; post-send status must report connected, the selected channel
muted and the injected remote player. Right mute also requires left unmuted.
By default the independent PCM check requires at least 90%
of frames in the expected ±8192 stereo range, both polarities, and the
128-frame alternating marker in at least 90% of local 1,024-frame windows.
Windows are re-aligned so one short discontinuity does not invalidate later
audio. The UDP check uses separate baseline and post-mute windows: each needs
at least 300 packets/s, no more than 5% sequence breaks, and an active right
unmuted channel. Baseline left/right markers must be active and complementary;
after mute at least 99% of the selected channel must be the encoded zero.
Optional `criteria` declares packet rate, sequence-break tolerance, activity,
silence, opposition, polarity, RMS and playback thresholds. Omitted criteria
retain the original defaults in
[client_stream.rs](../../tools/client-regression/runner/src/client_stream.rs);
the new examples explicitly state them. Recovery and interruption are mutually
exclusive; interruption pause and resumed-window bounds are validated before
execution.
Unit negative controls reject silence, wrong marker timing, channel
corruption/swap and mute leak. These are first-slice criteria, not a calibrated
release-gate tolerance or a long-duration continuity guarantee.

UDP datagrams and their monotonic index, PCM, WebSocket/HTTP wire, status,
process logs, identities, outcome and cleanup are retained with hashes in the
existing journal. Normal `run` remains blocked for this capability. Two fresh
reference runs on `genie1` passed with verified cleanup; the controller plan
records their identities, metrics and evidence. This does not claim
interoperability with a live Nation2 server or a full broadcast-server mock.

The additional experimental descriptors are:

- [Right mute](../../tools/client-regression/runner/examples/client-stream-right-mute.json):
  verifies right-channel silence while left remains active.
- [Mute/unmute](../../tools/client-regression/runner/examples/client-stream-unmute.json):
  waits for the muted window and status, sends the declared unmute, then checks
  post-send unmuted status and a settled active/complementary UDP window.
- [Reply interruption](../../tools/client-regression/runner/examples/client-stream-interruption.json):
  pauses replies through acknowledged peer-thread controls while retaining
  client packets, observes remote-player disappearance, resumes replies and
  observes its return. The case bounds the pause and requires no sends during
  it plus packet rates during pause and recovery. This is not a reconnect or
  malformed-packet test.
- [Metronome status](../../tools/client-regression/runner/examples/client-metronome-status.json):
  a separate `status_probe` requires a baseline `metronomeMute` status, sends
  the literal unmute command, then requires the changed status after the send.
  It does not assert audible metronome output.

When present, `source_monotonic_ns` is measured by the producing fixture or
peer relative to the worker's start and is used for source-order and signal
window assertions. Client HTTP and WebSocket observations, WebSocket wire and
telemetry, and audio capture observations also record
`received_monotonic_ns` immediately after the worker receives the event.
Passing client imports check source <= receipt <= worker-record time for
those timestamped event types. `first_packet_observed` instead records when
the worker noticed the UDP count, not the first datagram's source time.
`worker_monotonic_ns` is sampled at the beginning of transcript recording,
after any preceding processing or blob write and before serialization and
sync; it is not source or durable-persistence completion time. The
supervisor journal has its own monotonic origin, so its values must not be
compared directly to worker timestamps. Passing worker imports require the
case-specific ordered status, recovery or interruption evidence as well as the
existing transcript and blob checks. This remains a small set of explicit
scenario paths, not a generic JSON scenario interpreter.

Client cases may set `instrumentation.audio_trace` to `false` to disable the
optional audio timing trace; it defaults to `true`. Trace collection uses
bounded in-memory buffers, not a file or network consumer on the streaming
path. It aggregates zero-progress/EAGAIN counts and samples the first, then
every eighth successful clock write, recording the total and coalesced counts
and maximum gap between successful clock writes. Feeder successes and
non-EAGAIN failures remain individual events. Sampled records query PCM state
and delay, so trace-on still adds timing-sensitive ALSA calls; it is not
overhead-free. Separate clock and fixture traces are merged by monotonic time,
with a combined 16,384-event limit. Overwrites are counted and make the
attempt a non-pass. The trace is serialized and synced after the audio stream
stops. Passing trace-enabled client results require its bounded, hashed blob
and zero-overwrite evidence; trace-off retains the functional observations.
UDP indexes include received and sent record counts.

The supervisor writes `summary.json` with case, artifact and image identities,
primary outcome, cleanup and evidence locations, plus `failure.txt` for a
failure or cleanup failure. Summary persistence errors prevent a pass and are
reported in the terminal outcome. The summary precedes terminal journal
commit, so consumers must use the `terminal_result` in `journal.jsonl` as the
result authority; a summary alone does not establish a completed pass. If
terminal journal persistence fails the command reports the error, and the
summary may be incomplete or provisional.

One paired trace-on/trace-off run of each of the five demonstrated cases on
`genie1` passed with runner SHA-256
`3d883e3a19fbb598c449144b346be86c42a87ddaf342e84498976ed2ae140cfc`
and the same reference client, manifest and image identities listed below.
Independent checks verified the same case-defined UDP/PCM, command and status
predicates, referenced hashes and trace completeness. Traces contained
3,017–5,958 events, with no overwrites. Each attempt verified cleanup, timer
restoration and closed inspected Loopback PCMs. This establishes only that
both modes met the declared functional thresholds in these observations, not
an overhead bound or stability, dedicated-Pi or longevity qualification.

One final `genie1` reference run of each new case and the original stream case
passed with verified cleanup using runner SHA-256
`e436cd14908d049099ce6e1de3be5e72ae5115cbd2010efafaabd0a9fbecc75b`,
client SHA-256
`42881cee8e7f6ee8905cb1dff991c7aae62af6750622b882102446e3f3f14d7b`,
manifest SHA-256
`1f86dac708deb62264c04d327629a0efef00ae00100e448dbedbdc1bd44a0145`,
and image ID
`sha256:e287ae72e31e18929bcfebd6863b8073c3a3f451468ef51df1c5633ad1e088ed`.
Independent checks of the retained transcript, blobs, wire, UDP windows, PCM
and relevant status fields passed. The host timer was restored, the inspected
Loopback PCMs were closed, and no owned container or active intent remained.
These single shared-host runs do not establish stability, dedicated-Pi behavior,
live service interoperability or release readiness.

After the scheduling refactor, runner SHA-256
`f729d29323d006a773d1ad64f744bee92ce03ffa35c571873a6487d350816d38`
passed all five cases again with the same client, manifest and image identities.
Independent checks verified the same declared signal, wire and status
predicates and evidence hashes; cleanup was verified. The runner suite passed
107 tests and the peer suite passed 25. This is a parity observation, not a
stability or platform qualification.

The Docker `run` path supports that same fixture-only vocabulary. It verifies
the manifest digest and role, the selected artifact digest, and the local
Docker image ID, then copies and rechecks the case, manifest, artifact and
runner inside a newly created container. The selected artifact is staged for
identity verification only; it is **not executed**. The container uses
`--network none`, no host mounts or attached devices, all capabilities
dropped and `no-new-privileges`; its requested image and isolation settings
are inspected before startup. The container image must support the staged
runner's architecture and dynamic libraries, `/bin/sleep`, `/usr/bin/sha256sum`
and a writable `/tmp`. The existing ALSA spike image was used for this
fixture-only check, not selected as the suite runtime image. The declared
synthetic MAC is not provisioned or verified by this fixture-only path.

The host records Docker context, identity, lifecycle and the terminal result
in one T02 journal. The worker's ordered event transcript and raw HTTP bytes
are copied from the container, their referenced hashes checked, and worker
events imported into that journal. Worker monotonic timestamps preserve
in-container ordering and source timings; host journal receipt timestamps for
imported events are **import times**, not live event receipt times. Docker
command logs, staged files and `worker/` evidence remain in the private output
directory. A fixture-only success is not a client, interoperability or parity
result. Exit status is 0 for pass, 2 for blocked and 1 for other outcomes.

The internal worker result binds the case and attempt IDs, SHA-256 of the
exact case bytes, optional synthetic-audio phase, and transcript length and
SHA-256. Import verifies those bindings and referenced raw blobs. A pass also
requires the declared events and mode-specific evidence: HTTP exchanges,
client logs, WebSocket traffic and capture, stream UDP records and verification,
or the records required by the synthetic audio phase. This is an integrity
and completeness check, not authentication against a malicious worker. The
host and worker must use the same runner build; older result files are not
compatible.

SIGINT/SIGTERM request cancellation and container removal. The runner records
a uniquely named container-create intent before calling Docker, removes the
known container, and checks for its absence; it reports cleanup failure while
retaining the primary outcome if removal or confirmation fails. A failed
worker is stopped before evidence collection. If collection itself fails, the
error is recorded and evidence may be incomplete. An unconfirmed Docker
create is a cleanup failure with the recovery name and owner label, even if a
best-effort removal succeeds. Cleanup commands use bounded pipe collection
independently of log-file or journal writes; reporting failures are returned
with the primary outcome and cleanup status instead of preventing safe
removal or restoration. The client worker shuts down acquired peers and
client/audio resources on early failure, persisting UDP reports where possible
and reporting incomplete evidence when recording fails. SIGKILL, host failure or loss of Docker
connectivity can prevent terminal recording and cleanup; inspect the retained
create intent and the specific labeled container before manual recovery.
The device-free `run` path does not use the audio lease or its recovery.

Offline client-worker tests drive early child exit, missing post-mute status,
and an injected capture failure through the observation loop and teardown.
They use real local HTTP, WebSocket and UDP peers and a child process, but
simulate the PCM/audio boundary and client protocol traffic; they are not
real-client or ALSA failure-injection tests.

### Single-case host audio lifecycle

Run the controller **on the Docker host**, as root, using a previously built
runner and a fresh output directory:

```sh
sudo -A /path/to/rtjam-regression-runner run-audio \
  /path/to/case.json /path/to/new-output-dir /path/to/manifest.json /path/to/artifact
sudo -A /path/to/rtjam-regression-runner audio-recover /path/to/new-recovery-output-dir
```

`run-audio` currently runs only the same fixture-only case vocabulary as
`run`; real-client and audio-fixture capabilities remain blocked. It uses
the local Docker socket `unix:///var/run/docker.sock`, not a remote Docker
context; the root user's Docker CLI configuration must work with that socket.
The image must already exist locally (`--pull never`) and additionally provide
`/usr/bin/test`. The host needs `/usr/bin/timeout`, `/usr/bin/fuser`, the
`Loopback` and `Dummy` virtual cards, an empty Loopback timer source and
enabled `snd_dummy` hrtimer. The controller resolves card indices, checks
device identities and that the five virtual PCM nodes have no observed owners,
and leases `/var/lib/rtjam-client-regression/audio.lock` in a private,
root-owned directory. Only cooperating controllers honor this lease; it does
not reserve PCMs against unrelated processes.

Before setting the Loopback timer to `hw:Dummy,0,0`, it durably records the
original timer and container identity in
`/var/lib/rtjam-client-regression/active.json`. It attaches only the Loopback
control and four PCM nodes plus Dummy control and playback, adds their audio
group, and verifies the declared container isolation and node visibility and
permissions. It does not mount host directories or the Docker socket. This
check does not open or stream PCM; no dummy clock, audio workers or product
client are started. After container removal and absence verification, it
checks PCM owners, restores and verifies the original timer, and clears the
intent. A cleanup failure preserves the primary outcome. Cleanup reports if
the teardown deadline was exceeded, although host checks are not preempted by
that deadline; each PCM owner check has its own eight-second timeout.

SIGKILL, host failure, uncertain Docker creation or failed cleanup can retain
the intent and block further audio runs. Once the previous controller has
stopped, run `audio-recover` on the same host. It acquires the lease, checks
the recorded container name, image and owner label before removal, verifies
absence and PCM ownership, restores the timer and clears the matching intent.
If the container is absent while the timer is active, first establish that no
Docker create for the recorded name is still in flight, then rerun recovery
with `--confirm-absent`. Do not use that option merely to suppress a failure.
If intent persistence failed or the intent is malformed, inspect the journal,
the recovery directory, timer, Docker state and PCM owners manually; automatic
recovery cannot interpret a malformed record. Never delete recovery state
until the corresponding host and container state is understood and safe.

On `genie1` a fixture-only audio run completed with verified removal and
timer restoration. A competing run was blocked, a SIGKILL left an intent
that recovery used to remove the owned container and restore the timer, and
the absent-container confirmation path was exercised separately. No
test-owned container, active intent or virtual PCM owner remained. The
session workspace retains the journals and raw fixture evidence. These
checks establish lifecycle behavior, not an audio or client regression pass.

The validator rejects unsupported versions, unknown fields and variants,
malformed identifiers/digests/MACs, missing or duplicate fixture references,
type-incompatible events, invalid local connections, conflicting fixed ports
or PCM endpoints, missing capabilities/readiness/evidence, invalid audio
windows, impossible deadlines and known circular release triggers. Recognized
event oracles are `event-occurs-v1` and `response-release-v1`; the latter
requires an HTTP response-release event. Unknown oracles are rejected. The
fixture self-test implements event occurrence checks; it does not implement a
client/audio behavior oracle. HTTP request `body_match: "json"` describes
structural JSON equality, necessary because object key order is not reliable.
It is implemented for HTTP fixtures; exact matching remains the default.

The descriptor vocabulary is intentionally limited: no general UDP script, full
configuration matrix, arbitrary actor executable, or broader suite cases are
implemented. General actor supervision, WebSocket observations and virtual
audio remain blocked for normal `run`; only the narrow experimental client
probe implements the subset described above.

### Synthetic audio probe

The opt-in `audio-probe` runs synthetic workers through the same local-host
audio lease, container supervisor, journal and recovery lifecycle:

```sh
sudo -A /path/to/rtjam-regression-runner audio-probe \
  /path/to/fixture-case.json /path/to/new-output-dir \
  /path/to/manifest.json /path/to/artifact sequence
```

`network-audio-probe` accepts the same arguments and additionally provisions
and verifies the synthetic network identity before the audio probe. It retains
the same audio lease and recovery precautions and requires the network probe
image and isolation described above. On `genie1`, a sequence run verified
both 512-frame synthetic captures, the case MAC, clock progression, container
removal and timer restoration. It does not execute the product or case schedule.

Phases are `markers`, `swapped`, `silence-a`, `silence-b`, `sequence`,
`parameters-exact`, `case-fixture`, `case-fixture-prefill`,
`case-fixture-delay`, `case-fixture-prefill-delay`,
`case-fixture-setup-delay`, `case-fixture-separate-clock`, and
`case-fixture-separate-clock-delay`. The fixture-only case supplies the pinned image and
artifact identities and deadlines; its HTTP schedule and expectations are
**not executed**. The probe's outcome is not a case pass or client parity.
The host prerequisites and recovery commands above apply. Unsupported client
cases remain blocked. The marker, silence and sequence phases start a dummy
clock and synthetic writers/readers on both loopback cables, record negotiated parameters, clock
progress and bounded worker traces, and verifies two 512-frame raw captures.
Trace overflow is counted. PCM errors, deadline expiration and incomplete
captures fail the probe; they are not retried. Raw PCM blobs and their hashes
are imported into the T02 journal. The surrounding host lifecycle checks
container removal, PCM owners and timer restoration.

`case-fixture` is a separate synthetic test of the audio declaration in the
checked-in client-duration example, not the audio declaration of the supplied
fixture-only case. It activates the case-derived fixture after opening synthetic
opposite-side PCM peers; it verifies a 512-frame input sequence and checks
that the 512-frame fixture capture contains a synthetic output marker. It
records negotiated parameters, clock readiness and hashed raw captures, but
does not check client audio, execute the schedule, prove clock continuity or
establish a real client's readiness. Capture finalization is off the streaming
thread; capture file creation and writes still occur on it.

For the case-fixture phases, a 16,384-entry in-memory ring records monotonic
phase markers and clock/feeder write results, PCM state, reported playback
delay, time since the preceding successful write and any overwritten entries.
The trace is saved and hashed after streaming stops; this instrumentation
itself adds PCM status calls and has not been benchmarked. `case-fixture-prefill`
sets the feeder's start threshold to 1,024 frames; the unmodified
`case-fixture` retains the ALSA default. The `-delay` variants intentionally
sleep 8 ms after the first successful feeder write, before the next write.
With prefill this injected stall occurs while the PCM is still prepared,
not after playback starts. These variants are diagnostics, not acceptance cases.
The `separate-clock` variant prefills the Dummy clock to a 2,048-frame
start threshold and services it in a separate worker while the fixture
sets up and streams; it also uses the 1,024-frame feeder threshold.
`setup-delay` and `separate-clock-delay` both prefill the feeder and inject
200 ms before opening it, but only the latter prefills and separately
services the clock. The worker's failures are propagated and its termination
is joined before shutdown is reported.

On `genie1`, four attempts produced two passes and two XRUN failures. The
first failed on the dummy clock; after moving capture finalization off the
streaming thread, another failed on the feeder. The causes are not established,
and passing runs do not establish stability. The third attempt incorrectly
reported a joined worker's PCM error as a cleanup failure; its journal also
records container removal and timer restoration. Shutdown reporting was then
corrected and a fourth attempt passed with verified host cleanup and both
raw hashes. All four attempts are retained in the session workspace. The
unresolved XRUNs and unverified client activation point block a reliable
real-client audio execution.

An instrumented four-run comparison on `genie1` used separate clean
containers and verified cleanup for each. Baseline and prefill-only runs both
passed. The baseline trace showed the feeder running after its first
128-frame write with 128 frames reported queued. The injected-delay baseline
failed with feeder `EPIPE` after a 9.165 ms gap between write attempts. With
prefill, the first write remained prepared and the same injected delay passed;
the first running write reported 1,024 frames queued. The trace and journal
for every attempt are retained in the session workspace. This demonstrates
one reproducible startup vulnerability and a mitigation for that injected
stall, not the cause of the earlier intermittent XRUNs, resistance to stalls
after playback starts, clock stability, or real-client compatibility. The
prefill is an opt-in synthetic experiment and does not change the default
case-derived fixture behavior.

Another comparison used a single runner build and fresh containers. With the
200 ms setup delay, the single-thread clock received no writes during the
delay and then failed with `EPIPE` after a 200.538 ms write gap. With clock
prefill and a separate worker, the clock made 511 write attempts and accepted
15,708 frames during the delay; the case-fixture probe passed. Its first
running clock write reported 2,047 frames queued, and the feeder started at
1,024 frames. A separate-clock run without the artificial delay also passed.
All three runs reported verified cleanup. A prior unstalled baseline in the
same investigation also hit a feeder XRUN despite a recorded 1.156 ms gap
between successive write observations; the cause remains unestablished.
The 200 ms delay is a deliberate stress test, not a measured endpoint-open
delay. These short synthetic runs do not establish clock continuity or
stability, and do not prove the combined experiment would work with the
actual client.

#### Feeder startup, running stalls and capture I/O study

The opt-in `case-study-<threshold>-<offset-us>-<stall-ms>-<mode>` phases
are bounded diagnostics: thresholds are 128, 256 or 1,024 frames; offsets
are 0, 900 or 1,800 microseconds; stalls are 0, 4 or 30 milliseconds; modes
are `stream`, `buffer`, `longstream` or `longbuffer`. All use a prefilled,
independently serviced clock. The offset is a requested sleep after fixture
activation, **not** a measured offset relative to an ALSA timer tick.
Trace markers record actual elapsed sleep; write entries include call entry
and return times, ALSA state and reported delay. Hardware/application pointer
positions and actual timer phase are not recorded.

On `genie1`, the following nine fresh-container short runs used the same
runner SHA-256 `c6132ada2e409526884f21f24900c743611c7a6ff5ce2b667ed04d652da8bc99`.
Each uses one 512-frame observation and all report verified cleanup:

| Feeder threshold | 0 us offset | 900 us offset | 1,800 us offset |
| --- | --- | --- | --- |
| 128 frames | pass | feeder `EPIPE` | pass |
| 256 frames | pass | pass | pass |
| 1,024 frames | pass | pass | pass |

Actual offset sleeps were approximately 0, 0.964–0.991 and
1.859–1.870 ms. In the 128/900 failure, the first feeder write reported
128 frames queued and the next returned `EPIPE` 1.097 ms later. This does
not prove timer phase caused the failure. One run per cell does not establish
failure rates or stability.

Using runner SHA-256
`6cbfa28bfd46b09f6a781c46256c7d1ea577efffd0004191736eb3a66dcb3a5a`,
the corrected post-start stall diagnostic waits for `Running`, reads a
positive playback delay, and records that queue depth before sleeping.
The 4 ms case observed 1,024 queued frames, slept 4.060 ms and passed;
the 30 ms case observed 1,024 queued frames, slept 30.062 ms and failed
on the next feeder write with `EPIPE`. The separate clock continued accepting
212 and 1,435 frames respectively during those pauses. The synthetic peer
ran independently, but its own timing is not traced. Both had verified
cleanup. The first two requested-stall attempts incorrectly failed to inject
the stall and reported passes; two subsequent attempts correctly failed the
new guard before the injection was fixed. Retain all four as invalid diagnostic
attempts, not stall results.

The same final runner compared `longstream` and `longbuffer` with the
1,024-frame feeder threshold and no injected stall. Both passed with verified
cleanup: each retained a 48,000-frame peer sequence and 48,000-frame fixture
marker capture (192,000 bytes each). Captures took 1,002.212 ms and
999.540 ms from activation respectively; maximum observed successful feeder
write gaps were 7.659 ms and 3.461 ms. The latter is not a controlled
performance comparison. `longbuffer` preallocates capture storage, copies
frames on the streaming thread, and hands the completed buffer to an already
running writer for file creation, hashing and sync. It immediately repeats
single-block service while a read or write makes progress, sleeping when
neither does; this is not ALSA poll-based readiness or a real-time guarantee.
`longstream` retains file writes and hashing on the streaming thread.
The sequence oracle repeats every 8,192 frames and cannot detect a loss of an
entire period; the constant marker cannot prove continuity by itself.
Neither long run is a real-client or sustained-stability result. All 19
attempts, including invalid attempts, journals and PCM evidence, are retained
in the session workspace under `files/audio-feeder-study/`.

Streaming uses nonblocking opens and the C probe's `*_near` setters, including
the client's mmap playback access and threshold; the Rust mmap interface
requires explicit playback start. `parameters-exact` instead opens all four
endpoints with the client's blocking-open/exact-setter style and records
negotiated values, without streaming. A blocking open is bounded externally
by the supervisor's worker deadline, not by an in-process timer. It is not
proof that the product itself starts or streams successfully.

The independent marker oracle checks the literal patterns and silence. The
separate counter oracle checks nonconstant samples in both channels with a
32-bit frame-counter period; it detects a gap or duplicate of 8192 frames,
unlike the existing case `sequence` pattern. Probe alignment derives the
first counter from the capture and bounds it by frames written; it cannot
prove that frames were not lost before the aligned window. The counter wraps
after 2^32 frames. This probe-specific sequence does not change the case
descriptor's existing sequence pattern or enable `virtual_audio_v1` cases.

On `genie1`, two fresh Rust runs of each marker and silence phase matched
the retained C runs' 512-frame raw captures for both cables and all five
streaming parameter sets; clock progression and cleanup were verified.
Two blocking/exact parameter runs matched the C near/nonblocking negotiated
values. Two final-build counter runs passed. Earlier attempts, including two
PCM XRUNs and a Docker teardown timeout followed by successful recovery, are
retained alongside successes. They are not evidence of stable continuous
audio; their causes remain unestablished. The C probe and the raw evidence
remain available for review.

## Additional primitives and limits

- [journal.rs](../../tools/client-regression/runner/src/journal.rs) writes a
  new JSONL journal with runner-assigned sequence/monotonic receipt time and
  UTC epoch time. It preserves a primary failure if cleanup fails and refuses a
  passing result without verified cleanup.
- [evidence.rs](../../tools/client-regression/runner/src/evidence.rs) writes
  new case-owned raw blobs and verifies their length and SHA-256. Callers must
  provide a private case directory and retain the evidence references.
- [lease.rs](../../tools/client-regression/runner/src/lease.rs) offers a
  cooperative file lease and a durable, exclusive recovery intent in an
  already-provisioned private directory. An existing intent signals recovery
  is required. The host-audio lifecycle uses this primitive together with
  [host_audio.rs](../../tools/client-regression/runner/src/host_audio.rs);
  it does not protect against non-cooperating processes.
- [audio_host.rs](../../tools/client-regression/runner/src/audio_host.rs) and
  [rtjam-host-preflight.rs](../../tools/client-regression/runner/src/bin/rtjam-host-preflight.rs)
  provide a root-only, read-only snapshot of virtual cards, timer state, device
  nodes and PCM owners. A successful snapshot still reports `blocked`: it does
  not reserve resources, establish containment, or provide recovery.
- [rtjam-pcm-parameters.rs](../../tools/client-regression/runner/src/bin/rtjam-pcm-parameters.rs)
  opens only the four named test `Loopback` endpoints. `near` uses nonblocking
  opens and the C probe's `*_near` setters; `exact` uses blocking opens and the
  client's exact setters. It prints requested and actual parameters as JSON.
  Run it only with a supervised deadline and an established safe host lease;
  it does not establish either itself. The ALSA crate's `Drop` does not report
  close errors, so post-run device ownership must be verified separately.
- [signal.rs](../../tools/client-regression/runner/src/signal.rs) verifies an
  explicitly sized S16_LE stereo sequence independently of product code. Its
  original 8192-frame pattern cannot detect loss of a whole period; the
  longer-period probe oracle is separate. The
  [synthetic workers](../../tools/client-regression/runner/src/audio_probe.rs)
  do not themselves run the product client; the experimental client worker
  uses a separate case-driven audio fixture.

The [controller work item](../work-items/testing/rust-environment-controller.md)
owns remaining schema work, supervisor and host-lifecycle expansion, general
fixture integration and longer-duration client cases. Neither
the result types nor successful fixture tests are a terminal client test result.
Keep fixture adapters and oracles independent of product implementation and
retain T02 as the single lifecycle and journal owner.
