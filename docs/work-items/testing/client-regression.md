# Client regression suite: architecture and strategy

## Purpose and scope

Design a hermetic, external-behavior regression suite for the existing Rust
sound client. Current code is authoritative: a candidate build must preserve
the reference build's behavior under the same inputs and declared environment.
This document is the current source of truth for the regression environment,
parity rules, and suite-wide coverage strategy. It does not report implemented
tests or certify parity.

Start with ALSA only. Simulate Pi-specific dependencies. No test may require
production cloud services, another repository, physical audio/Pi hardware,
user files, or Internet access. The broadcast server, recording/export tools,
JACK runtime, web UI, deployment/update infrastructure, and physical electrical
behavior are outside the initial suite. The suite's executable-under-test is
not a decision about the production delivery format; native versus container
distribution is tracked separately in [A15](../architecture/next-analysis.md#a15-runtime-packaging-and-distribution-direction).

## Document and task index

| Need | Read next |
| --- | --- |
| Reference executable, build inputs, and offline reproducibility | [Build baseline](../archive/testing/client-build-baseline.md) |
| VM isolation, per-case resources, runner lifecycle, and observation journal | [Runner design](../archive/testing/client-test-runner.md) |
| Proving VM isolation and the two-cable ALSA topology | [VM/ALSA feasibility spike](vm-alsa-feasibility-spike.md) |
| Rust case-driven environment controller and deterministic faults | [Environment controller plan](rust-environment-controller.md) |
| CLI, settings, and safe administrative behavior cases | [CLI/config/admin plan](../archive/testing/client-config-admin-cases.md) |
| Local registration, service ping, WebSocket envelopes, and reconnect/fault cases | [Cloud/WebSocket cases](../archive/testing/client-cloud-websocket-cases.md) |
| Sound command IDs, decoding/routes, and unit status schemas | [Command/status cases](../archive/testing/client-command-status-cases.md) |
| Broad feature/failure coverage and source owners | [Coverage map](client-regression-coverage.md) |
| Handing off detailed design to narrower agents | [Planning tasks](../archive/testing/client-regression-planning.md) |
| Integrated implementation sequence and acceptance gate | [Implementation plan](client-suite-implementation.md) |
| T02/T04 reusable lifecycle and peers for Nation2 chat verification | [Interoperability extension](client-suite-implementation.md#t02-and-t04-reusable-chat-interoperability-support) |
| UDP packet and room behavior cases | [UDP cases](../archive/testing/client-udp-cases.md) |
| Virtual ALSA and PCM fault cases | [ALSA cases](../archive/testing/client-alsa-cases.md) |
| Signal, mixing, pedal, tuner, and click cases | [Signal cases](../archive/testing/client-signal-cases.md) |
| Simulated Pi and OS boundary cases | [Pi/OS cases](../archive/testing/client-pi-os-cases.md) |
| Lifecycle, fault, timer, and long-duration cases | [Lifecycle cases](../archive/testing/client-lifecycle-cases.md) |
| What the client currently does | [Sound client](../../architecture/sound-client.md) |
| Build/CLI/configuration ownership | [Runtime and development](../../architecture/runtime-and-development.md) |
| Cloud/chat/command owners | [Control plane](../../architecture/control-plane.md) |
| Packet and signal-path owners | [Audio transport](../../architecture/audio-transport.md), [mixing and buffering](../../architecture/mixing-and-buffering.md) |
| Direct Pi controls outside ALSA | [Hardware control](../../architecture/hardware-control.md) |

The [architecture analysis backlog](../architecture/next-analysis.md) can supply
evidence but is not a prerequisite for this client-only plan. The integrated
implementation sequence and open prerequisites are tracked in the
[implementation plan](client-suite-implementation.md).

## Parity and evidence

Capture a reference artifact from the agreed current source snapshot before
refactoring. Source baseline `d8c81d1` is the initial anchor; record any
source-changing worktree patches when selecting the actual artifact. Keep its
executable, dependencies, build profile/target/toolchain, native library image,
and digest. Do not replace it with a refactored or instrumented candidate.

Run reference and candidate in fresh equivalent environments, replay identical
external stimuli, and compare:

- HTTP requests, WebSocket messages, UDP headers/payloads, and their observable
  ordering;
- ALSA input/output signals, channel separation, and signal changes from commands;
- files, exit status, continued activity, and dependency-boundary effects.

Compatibility includes deprecated/no-op commands, existing failure behavior,
and surprising behavior, not only intended happy paths. Record known defects
as characterization cases. Fixing one later requires an explicit behavior-change
decision and an independently reviewed baseline exception, not automatically
regenerating expected output from the candidate.

"Any build" means running this suite against every supported artifact/profile
in its declared matrix. It is not proof of identical behavior for every possible
compiler, platform, device, or input. Start with Linux/ALSA release builds;
add debug checks for profile-sensitive behavior. Architecture coverage such as
ARM64 must be specified and executed before claiming cross-target parity.

### Comparison rules

Use frozen reference captures plus independently specified structural/signal
assertions. A simulator must not import candidate packet codecs, command enums,
DSP, or JSON serializers as its expected-output oracle. Otherwise a shared
regression could make both sides "agree."

Keep raw observations and a reviewed normalization list. JSON key order may be
canonicalized; field names/types, array order, command IDs, message-ID relationships,
and packet counts may not be discarded arbitrarily. Build hashes must equal the
respective artifact's recorded hash, not each other. Control the virtual MAC
where possible; verify identity consistency rather than dropping identity fields.

Align audio by a marker within a bounded window. Derive frozen sample/energy/
frequency/timing tolerances from quantization and repeated reference runs.
Do not require byte-identical wall timestamps or host scheduling, and do not
normalize away channel swaps, mute failures, lost commands, or changed ordering.
Unstable reference behavior is a reported limitation, not permission for an
unbounded tolerance. No absolute latency SLA is invented in this first pass.

## Recommended dedicated environment

The owner selected shared-host Docker for the active
[feasibility spike](vm-alsa-feasibility-spike.md). The VM topology below is
the original proposal; its isolation guarantees and reset contract must be
reassessed for the shared-kernel environment before any client suite run.

Use an immutable Linux test VM as the reference execution environment. It gives
the suite its own kernel, virtual audio devices, network, filesystem, and clock.
A container can host services or fast cases inside it; a generic container on a
shared host is not a self-contained replacement for kernel ALSA support. The
VM ownership, isolation preflight, runner states, and journal contract are
detailed in the [T02 runner design](../archive/testing/client-test-runner.md).

```text
Dedicated test VM: no outside route, no host audio/GPIO/user-directory mounts
  supervisor + isolated per-case files + raw observation journal
    reference OR candidate rtjam_sound --alsa
      HTTP <-> scripted local rtjam-nation peer
      WS   <-> scripted local chat/UI peer
      UDP  <-> independent packet peer / synthetic remote musicians
      ALSA capture  <- virtual cable A <- signal feeder
      ALSA playback -> virtual cable B -> signal recorder
      Pi/OS boundaries -> approved fakes for component/fault cases
```

Run reference and candidate sequentially from clean snapshots with the same
virtual device mapping; do not let them compete for one PCM or fixed UDP port.
The engine binds UDP `9991`. Parallel cases need separate network namespaces
and audio subdevices/VMs, or must serialize. Namespace isolation alone does not
isolate ALSA devices.

### Required provisioning and build inputs

| Input/capability | Requirement |
| --- | --- |
| Build environment | Rust/Cargo toolchain snapshot, C compiler/linker, `pkg-config`, Git/source metadata for `vergen` |
| Native libraries | ALSA, JACK, and OpenSSL development/runtime libraries required by the current unconditional dependencies; JACK runtime tests remain excluded |
| Dependency reproducibility | Resolve/preserve an exact Cargo lock and dependency source snapshot, including the Git `pedal-board` revision; cache or vendor them in the image for offline execution |
| Audio kernel/userspace | VM kernel with `snd-aloop`, compatible ALSA userspace and `alsa-utils`, and permission to access only the test virtual PCMs |
| Local peers | Minimal HTTP/WebSocket server and UDP peer; use the existing Rust ecosystem unless detailed planning establishes a concrete reason otherwise |
| Isolation | Private filesystem/network/DNS/process environment, fixed locale/timezone and recorded scheduling configuration; no production credentials or shared host devices |
| Fault controls | Local service drop/refusal/delay scripts, PCM fault capability or approved I/O seam, fake Pi I/O, process supervision, and long-duration/clock strategy |
| Results | Per-case raw traces, signal captures, exit/file outcomes, artifact/environment manifests, and machine-readable pass/fail/blocked reports |

The [manifest](../../../Cargo.toml) uses wildcard and branch dependencies;
[.gitignore](../../../.gitignore) excludes `Cargo.lock`. Freeze the resolved graph
before accepting reference results. Source commit alone is insufficient to
recreate the client. Provisioning may acquire approved public build inputs;
the assembled image must build/run offline. Do not install packages or load
kernel modules on a shared host as a side effect of running this suite.

Plan offline release builds of the product example, not all diagnostic examples.
Exact reproducible commands and native prerequisites belong to
[T01](../archive/testing/client-regression-planning.md#t01-reference-artifacts-and-build-reproducibility).
No build success is claimed by this documentation.

### ALSA feasibility and fault injection

Provide two separate virtual loopback cables: one for feeding client capture,
one for recording client playback. Establish feeder/recorder startup order and
prove there is no accidental feedback path or input-to-recorder bypass.
Preflight must exercise the actual client requirements: two channels,
signed-16-bit interleaved capture, mmap-interleaved playback, requested 48 kHz,
128-frame periods, and its buffer/start-threshold settings. Record negotiated
parameters rather than asserting requests were honored.

ALSA null PCM may help simple smoke cases; it cannot verify captured output.
Loopback alone may not reproduce partial reads, mmap failures, suspend, or every
XRUN/recovery path. Prefer a narrowly scoped ALSA plugin/I/O fault boundary
where feasible; approve an application seam only when necessary. The exact
choice and feasibility checks are delegated to
[T07](../archive/testing/client-regression-planning.md#t07-alsa-devices-conversion-and-fault-injection).
Kernel/OS abstraction removes the need for physical Pi audio, not the need to
verify real ALSA calls.

### Local cloud and WebSocket peers

Serve only the client-used REST/Primus-chat behavior. Configure normal cases
with local `api_url`/`ws_url`. Missing/malformed-settings cases fall back to
hard-coded URLs: test-local DNS/routing must map those names to local peers or
observe blocked requests, never allow real Internet fallback.

Script successful registration, missing tokens, invalid JSON, HTTP errors,
timeouts, disconnects, re-registration, room creation/join, incoming UI commands,
and captured status. Assert the client's real HTTP/WebSocket bytes and nested
message envelopes; mocks at helper-return level do not validate those paths.
Unexpected peer requests must be recorded and fail the scenario, not receive
success-shaped defaults.

The other WebSocket codebase is unavailable. Local fixtures are therefore
Rust-client-authoritative characterization, not certification of an external
service. Keep an explicit future reconciliation TODO, and do not block the
hermetic suite or fetch another repository automatically. The local peer's
route, frame, fixture, and case contract is detailed in
[T04](../archive/testing/client-cloud-websocket-cases.md); external reconciliation remains open.

### Pi and other mock boundaries

Real request parsers, transport clients, engine/mixer/packet code, and pinned
pedal DSP should remain in the main regression path. Fake their external peers,
not the behavior being protected.

ALSA does not handle the direct `rppal` GPIO/I2C paths. Non-Pi process tests
exercise the no-hardware branch; separate component cases capture hardware
messages and simulate GPIO/codec/ADC outcomes. A true hardware-available path
may need small injection seams; their design and production-default parity
proof belong to [T09](../archive/testing/client-regression-planning.md#t09-pi-and-os-dependency-boundaries).
Passing the no-hardware branch alone is not coverage of simulated hardware.

Control MAC discovery and file/command dependencies inside the VM. Test
administrative commands with harmless fixtures and dedicated child processes,
not host shutdown/update actions. The [T03 cases](../archive/testing/client-config-admin-cases.md)
define the allowlisted fixture PATH, expected process/file observations, and
which engine commands remain blocked pending virtual ALSA. Record mock-visible
effects separately from what an unmodified executable demonstrably exercises.

## Execution tiers and rollout

| Tier | Purpose | Keep real |
| --- | --- | --- |
| R1: deterministic boundary/component cases | Fast failure/parser/signal characterization with narrow fakes | Owning client logic; externally supplied inputs and captured outputs |
| R2: local process/protocol integration | Unmodified executable with local cloud/UI/UDP peers | CLI, configuration, HTTP/WS clients, dispatch, engine, packet codec |
| R3: virtual ALSA end-to-end | Input through ALSA to UDP/local output and back; real commands change signal | Product ALSA adapter plus complete client signal/control path |
| R4: bounded failure/long-run cases | Disconnect, retry, overload, PCM faults, idle timers, repeated lifecycle | Relevant production paths; clearly label accelerated/injected cases |

All tiers stay inside the dedicated environment. Component tests supplement,
not replace, R2/R3. Implement a small R2/R3 vertical slice first, then widen
feature and failure coverage. Avoid a broad prerequisite refactor.

The first vertical slice should register locally, create/join chat, pass a
room-change command through real WebSocket input, transmit a marked two-channel
ALSA signal as UDP, play injected remote audio, observe a mute/gain change, and
capture status/file/process outcomes as applicable. Its reference self-replay
must be stable before adding candidate comparison.

## Harness gates and completion

Readiness comes from observable peer requests, PCM negotiation, signal flow,
and expected messages, not arbitrary startup sleeps. Every case has startup,
assertion, and teardown deadlines. A watchdog timeout distinguishes an expected
baseline stall from harness failure; it is not proof of graceful shutdown.
Kill/reap only supervised test PIDs and clean only resolved case-owned paths.

Required environment capabilities failing preflight produce a blocked/failed
required tier, never a silently skipped success. Failure diagnostics must
include raw data, normalized differences, timelines, selected mocks, and
remaining processes/ports/devices. No retry-until-green policy.

Detailed tasks must demonstrate that deliberate observation corruption detects
a command-ID change, channel swap, mute leak, missing field, wrong file effect,
and missing retry. Self-tests of fixtures/comparators are environment gates,
not substitutes for client regression cases.

The suite is ready to guard refactoring when each coverage area maps to
implemented cases or a reviewed explicit gap, required tiers pass on the
unchanged reference, and a candidate is compared without importing its
implementation into the oracle. Report simulated versus real paths, build
matrix limits, and deferred external-service evidence. This plan alone does
not meet that gate.
