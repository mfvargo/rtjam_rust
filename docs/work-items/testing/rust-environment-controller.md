# Rust case-driven test environment controller

## Status and goal

**In progress:** port the [ALSA spike](vm-alsa-feasibility-spike.md) tooling to
Rust and evolve it into the environment and execution controller for the
[client regression suite](client-regression.md). Given a versioned test case,
the controller establishes the declared isolated environment, starts and
supervises required fixtures and the selected client artifact, applies
case-defined stimuli/faults, records observations, and proves cleanup.

The runner currently has a limited case validator; see its
[current-state contract](../../architecture/client-regression-runner.md).
The lifecycle, fault mechanisms, and suite are not implemented. Use the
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
  check the clock and timer source, and avoid assuming card indices. The host
  has no audio workload to protect.
- Coordinate cooperating suites so they do not contend for the same virtual
  PCM and timer. Record enough state to identify a stale suite and restore the
  timer after interruption; report unresolved cleanup rather than silently
  reusing a broken environment. Do not design around hostile tests or
  non-cooperating audio workloads.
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

These are scoped tasks for implementation agents. Do not start a dependent
task until its listed prerequisites are available; tasks may report `blocked`
with evidence rather than inventing a capability.

**Progress:** E01 has a standalone Rust package, validated example descriptors,
literal HTTP scripts and the T02 result codes. E02 has a cooperative
file-lease/recovery-intent primitive and read-only audio inspection, but no host
controller or recovery procedure. E03 has scheduler, journal and raw-evidence
primitives wired into a fixture-only self-test, but no complete supervisor.
E04 has a Rust parameter probe and
sequence verifier, but no Rust streaming/clock port or host comparison. E05
has a narrow local scripted HTTP peer and case-driven adapter, with tests for
duration release, driver-event release and missing-event cleanup. The CLI
self-test runs a synthetic client and simulated driver, not the product; the
general case runner and complete T04 interface do not exist. See the
[current-state contract](../../architecture/client-regression-runner.md).
None of E01–E05 is complete; E06–E08 remain unimplemented.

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
| E07 — E02, E03, E04 | Add read-only `diagnose` reporting and explicitly opt-in active audio self-tests to the controller CLI. | Human and machine-readable reports identify actual capabilities, versions, device/clock state, PCM parameters, timing, errors and cleanup. Default inspection does not mutate host state; active tests require declared test-only resources and report their side effects. Trace limits and dropped events are visible. |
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
