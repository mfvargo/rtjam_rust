# Rust client harness improvement plan

## Status and purpose

**In progress:** refine the working case-driven Docker harness before expanding it
into a broad client regression suite. The current runner has demonstrated a
narrow, real-client functional slice: local registration and WebSocket control,
virtual ALSA input/output, deterministic UDP observation and injection, remote
playback, mute response, status capture, retained evidence and cleanup.

This plan is the follow-on to the completed first streaming slice. It is
intentionally not a rewrite proposal. The existing slice is the behavioral
baseline; improvements must preserve its externally demonstrated behavior and
should be driven by several additional cases rather than abstraction guesses.

The plan separates two goals:

- **Functional harness:** provide the simplest controlled environment needed to
  run externally described cases and report trustworthy pass, failure, blocked
  and cleanup outcomes. This is the immediate goal.
- **Longevity platform:** run for many minutes or hours and characterize
  continuity, resource drift, clock behavior and long-run stability. This is
  deferred until the functional suite is usable and broad enough to justify
  the investment.

The harness is not intended to become a general diagnostics engine. It should
capture the raw observations, timing, resource state and failure context that
an agent or operator needs to troubleshoot. Interpretation and deeper
diagnostic experiments should remain case-specific or external.

## Decisions and boundaries

- Keep Docker as the primary execution model. Final functional passes may run
  on a dedicated Raspberry Pi used only as the Docker host. That removes
  unrelated hardware contention and provides more representative hardware
  timing without requiring the harness to emulate every Pi detail.
- Keep the case description external and JSON-driven. Cases should declare
  actors, fixtures, stimuli, schedules, evidence and pass/fail criteria.
  Implement a new Rust seam only when an actual case needs it.
- Keep independent peers and oracles outside product code. Do not import
  candidate codecs, command enums, serializers, DSP or expected-output helpers
  into the oracle.
- Keep error tolerance in the case criterion that owns the behavior. A full
  suite pass means every required case passes its declared criteria; there is
  no separate undocumented "acceptable release degradation" rule.
- Treat startup delay and startup-only discontinuities separately from
  steady-state continuity. The functional suite may accept declared startup
  behavior; longevity cases will later define their own duration and
  continuity criteria.
- Prefer bounded, useful instrumentation over instrumentation for its own sake.
  Instrumentation must not block an audio worker, perform synchronous heavy I/O
  on a timing-sensitive path, or silently change the behavior being measured.
- Preserve failed evidence as the primary troubleshooting artifact. Successful
  runs need only a compact summary, identities, case/attempt number and a link
  to the source revision or CI check unless a case explicitly requires more.

## Ordered implementation sequence

### 1. Harden failure cleanup and evidence before adding breadth

**Purpose:** ensure failures leave enough trustworthy evidence and do not
silently skip peer shutdown, container removal or host recovery.

**Status: complete.** Acquired client resources are cleaned up on early
failure; UDP reports are persisted or evidence incompleteness is reported.
The supervisor proceeds with safe cleanup despite cleanup reporting failures,
gates audio restoration on confirmed container absence, and validates worker
identity, transcript, referenced blobs and mode-specific pass evidence.
Offline tests exercise early client exit, missing post-mute status and a
capture failure through the client-worker observation loop and teardown. They
use a real child process and local HTTP, WebSocket and UDP peers, with a
simulated PCM/audio boundary and scripted client traffic; they do not execute
the product client or real ALSA. The tests verify retained UDP evidence and
peer/process shutdown. Additional tests cover failed UDP and HTTP peers,
evidence and journal writes, removal despite a failed cleanup log,
restoration gating, and corrupt or incomplete imported evidence.

After adding the test seam, all 98 runner tests passed. On `genie1`, final
runner SHA-256
`62a1d08d686a4236327c35d66fcfa8ddff8a6198135dfe1d5b63a4a39b8cd786`
passed the real-client stream and observed-event cases. Independent checks
verified result identities, transcript and blob hashes, stream UDP/PCM
predicates and cleanup. The timer was restored, inspected Loopback PCMs were
closed, and no owned container or active recovery intent remained. The
archive is retained in the session workspace as
`files/client-hardening/final-v4.tar` (SHA-256
`5899b068f361ae808661e58df92764e189bf9b00fc0e4023919e9523548598e4`).

Before the test seam, runner SHA-256
`7186deb4ae2d47d5988c1d9dd329624ad7e3d70b86b5ca363781ebb4930fd137`
passed the existing real-client stream, duration and observed-event cases,
and synthetic `parameters-exact` and `markers` probes. Independent checks
verified identities, transcript and blob hashes, the stream UDP/PCM predicates,
and cleanup; the timer was restored, inspected Loopback PCMs were closed, and
no owned container or active recovery intent remained. The real-client and
audio archives are retained in the session workspace as
`files/client-hardening/final-v3.tar` (SHA-256
`608ccdfd921c3a0a1797568cf98ec613a257ed020f933445eeac2b51b9299b6d`)
and `files/client-hardening/audio-v3.tar` (SHA-256
`09c11b716b8c2cda4a1f6b495f4081472f148edf0fb44c02d79d5c85c2c98374`).
These runs do not establish live service interoperability or longevity.

Address the known control-flow risks in the client worker and supervisor:

- Make UDP, WebSocket, HTTP, audio and client shutdown/reporting unconditional
  for every acquired resource.
- Preserve the primary client result while recording secondary evidence and
  cleanup failures.
- Keep host cleanup independent from the ability to write a journal record.
  Never restore host audio state before container absence is established.
- Make evidence completeness explicit, not only blob checksum-validity.
- Retain recovery intent when ownership or cleanup is uncertain.

**Done when:**

- Offline tests force early client exit, missing status, peer failure, capture
  failure, evidence-write failure and journal-write failure.
- UDP reports are persisted or an explicit evidence-incomplete outcome is
  recorded; a peer is never treated as joined and stopped without verification.
- Container removal is attempted whenever safe even if an earlier report fails.
- Host timer restoration is attempted only after confirmed container absence;
  otherwise recovery state remains actionable.
- A pass cannot be imported without the required transcript, result and
  evidence for that case.
- Existing successful fixture and real-client behavior is unchanged.

### 2. Add a small set of broad functional cases

**Purpose:** use real requirements to reveal reusable seams before refactoring.
Do not build a generic scenario framework first.

**Status: complete for the adjusted breadth below.** Four additional
JSON-defined cases and the original stream case passed against the unchanged
real reference client on `genie1`; each has bounded deadlines and named
evidence. The new cases define their own streaming tolerances where applicable.

| Case | Reference observation | Does not establish |
| --- | --- | --- |
| [Right mute](../../../tools/client-regression/runner/examples/client-stream-right-mute.json) | Right UDP channel muted, left active; status agrees. | Other commands, service integration or long-run stability. |
| [Mute/unmute](../../../tools/client-regression/runner/examples/client-stream-unmute.json) | Unmute status and both UDP channels recover after a settled window. | Reconnect or repeated control cycles. |
| [Reply interruption](../../../tools/client-regression/runner/examples/client-stream-interruption.json) | No peer sends during a bounded pause; client sends continue; remote player disappears and returns. | Malformed/reordered packets, server behavior or long-run recovery. |
| [Metronome status](../../../tools/client-regression/runner/examples/client-metronome-status.json) | Literal unmute command followed by the expected status change. | Audible metronome output or metronome timing. |

These are a deliberately adjusted cross-section, not a claim that the list
below is fully implemented. Refused/malformed registration or ping behavior
is **blocked as a functional case**: existing held-response examples exercise
a delay, not the expected behavior and independent criteria for those failure
responses. A real-client clean-stop/failure lifecycle case is **blocked**:
offline worker tests exercise teardown failures but the experimental case
path does not yet expose a case-defined clean stop and bounded product failure
assertion. Neither is counted as a passing case or inferred from fixture
capability.

The cases reveal two repeated patterns: acquisition/readiness and owned
teardown around HTTP, WebSocket, audio and client resources; and a
baseline-stimulus-postcondition sequence using source timestamps and retained
wire/status evidence. The meaningful difference is that the interruption
controls an independent UDP peer and must preserve client receives while
replies are suppressed, whereas metronome status is a WebSocket-only effect
without an audio-output oracle. Recovery adds a second command and measured
post-settle signal window. These observations inform Step 3; they are not a
mandate for a generic scenario framework.

Runner self-tests reject wrong commands, corrupted signal/channel packets,
wrong or missing status, reordered/missing case evidence, interrupted peer
control, and cleanup/evidence corruption. The final suites passed 103 runner
tests and 25 peer tests. One final run per case and the original stream used
runner SHA-256
`e436cd14908d049099ce6e1de3be5e72ae5115cbd2010efafaabd0a9fbecc75b`,
client SHA-256
`42881cee8e7f6ee8905cb1dff991c7aae62af6750622b882102446e3f3f14d7b`,
manifest SHA-256
`1f86dac708deb62264c04d327629a0efef00ae00100e448dbedbdc1bd44a0145`,
and image ID
`sha256:e287ae72e31e18929bcfebd6863b8073c3a3f451468ef51df1c5633ad1e088ed`.
Independent checks verified identities, transcript and raw blob hashes,
command wire, signal thresholds, status fields and pause ordering. Cleanup
was verified; the timer was restored, inspected PCMs closed, and no owned
container or active intent remained. Earlier and final attempts are retained
in the session workspace at `files/client-step2/evidence.tar` (SHA-256
`a18fbd7c15b953e07a48d86e50d8305565056081ea78b8db725509551fd4b9d0`);
the independent verifier and compact results are alongside it. Single
shared-host runs are not stability, Pi, live Nation2 or release-gate evidence.

Add a deliberately small cross-section of cases, each externally described in
JSON and each with one primary behavior:

1. The existing short streaming/mute smoke case.
2. The same room flow with an unmute or opposite-channel control to prove
   selective command behavior and recovery.
3. A remote-packet interruption or malformed/duplicate/reordered packet case
   with an explicit expected client outcome.
4. A control-plane failure case, such as a held, refused or malformed
   registration/ping response.
5. A WebSocket command/status case that exercises a second supported command
   family and verifies an observable effect.
6. A lifecycle case covering clean stop and one bounded failure/teardown path.

The exact set may be adjusted after reading the existing handoffs. Do not
claim broad command or fault coverage merely because a fixture can send bytes.

**Done when:**

- At least four additional cases beyond the current hold/stream examples run
  through the real external interfaces or are explicitly reported blocked.
- Each case has a JSON descriptor, independent expected criteria, bounded
  deadlines and named evidence.
- The cases expose at least two repeated orchestration patterns and one
  meaningful difference; those observations are recorded before refactoring.
- Harness self-tests include deliberate command, packet, status, ordering,
  missing-evidence and cleanup corruption controls.
- Every case has a reference result and a clear statement of what it does not
  establish.

### 3. Refactor around demonstrated seams

**Purpose:** reduce discovery-mode coupling only where the new cases show it
is real, while keeping the runner simple.

**Status: complete for the demonstrated cases.** The client worker retains one
shared fixture/client acquisition and teardown path. A typed streaming
schedule owns baseline, mute, unmute and interruption progress, while the
worker carries out its explicit actions; the existing stream module remains
the descriptor and signal-oracle owner. Case-specific imported-evidence checks
now live outside the Docker supervisor. No general plugin or hypothetical
scenario framework was added. Metronome and HTTP hold handling remain narrow,
explicit paths rather than being generalized without another case.

Unit tests exercise recovery and interruption scheduling, including
command/status ordering, windows, pause bounds and timeouts, without Docker
or ALSA. One replays the relevant timestamps and status fields projected from
the Step 2 interruption transcript. Existing oracle and failure-path tests
remain in place.
Refactoring also exposed a validation bug: interruption bounds and mutual
exclusion were checked only inside the recovery branch. Standalone
interruptions now validate their bounds and recovery/interruption combinations
are rejected, with negative tests. Invalid descriptors are rejected before
allocation; existing outcome and cleanup classifications otherwise remain
unchanged.

Source event times, worker processing/record-start times, and the supervisor
journal's independent clock are distinguished in the
[current-state specification](../../architecture/client-regression-runner.md#experimental-real-client-streaming-cases).
An exact controller queue-receipt time and persistence-completion time are not
currently recorded; the HTTP hold scheduler samples processing time. This
limitation is not hidden by treating journal time as source time.

The original stream and all four added cases passed on `genie1` using runner
SHA-256 `f729d29323d006a773d1ad64f744bee92ce03ffa35c571873a6487d350816d38`
and the Step 2 client, manifest and image identities. Independent verification
checked the same declared predicates and referenced wire, PCM, UDP, status,
identity and transcript hashes. All cleanup was verified, inspected Loopback
PCMs were closed, the timer was restored, and no owned container or active
intent remained. The 107 runner and 25 peer tests passed. Evidence is retained
in the session workspace at `files/client-step3/evidence.tar` (SHA-256
`197ee05c844d8d4bd547bf77f7d70702f9748632ef2e01f13315ad24f7088ca6`);
the verifier and summaries are in `files/client-step2/verify_final.py` and
`files/client-step3/verification.json`. This single reference pass does not
establish repeatability, dedicated-Pi behavior, live service interoperability
or longevity.

Review the cases from Step 2 and separate, as justified:

- descriptor parsing and capability validation;
- resource acquisition and lifecycle ownership;
- fixture protocol adapters;
- scenario scheduling and event correlation;
- observation collection and timestamp semantics;
- independent case oracles;
- evidence persistence and result assembly;
- Docker/host supervision and recovery.

Prefer small typed interfaces and named execution modes over a large
plugin/strategy system. Keep scenario-specific assertions in a case oracle or
case-owned module rather than embedding every possible command in the
supervisor. Reuse fixture lifecycle and evidence primitives, not assumptions
about one stream shape.

**Done when:**

- The short stream case and the added cases run without duplicated lifecycle
  code or broad mode-flag branching that obscures ownership.
- Source-event, controller-receipt and persistence timestamps have distinct
  documented meanings where they affect assertions.
- Unit tests can exercise scheduling and oracles with recorded observations,
  without Docker or ALSA.
- Failure classification remains stable: behavior mismatch, case timeout,
  harness error, blocked prerequisite and cleanup failure are distinct.
- No new abstraction exists solely for hypothetical future cases.
- The reference stream case is rerun after refactoring and produces equivalent
  predicates and evidence.

### 4. Add targeted, bounded instrumentation

**Purpose:** make failures consumable by an agent without turning the harness
into a diagnostics product.

**Status: complete for the demonstrated functional cases.** The client
records source and receipt times, hashes the bounded audio trace, reports
coalesced/no-progress counts and makes trace overflow or persistence failure a
non-pass. The supervisor emits a compact summary and human-readable failure
summary; the terminal journal remains authoritative. Focused offline tests
cover trace overflow and ordering, malformed trace controls and summary
persistence/cleanup failures.

On `genie1`, each of the five reference cases ran once with tracing enabled
and once disabled, using runner SHA-256
`3d883e3a19fbb598c449144b346be86c42a87ddaf342e84498976ed2ae140cfc`
and the unchanged client, manifest and image identities recorded in Step 3.
All ten passed with verified cleanup; independent checks verified raw hashes,
trace completeness and timestamp ordering, commands, status and the declared
UDP/PCM predicates. The paired descriptors differed only in attempt ID and
trace mode. Enabled traces retained 3,017–5,958 events without overwrites.
The host timer was restored, inspected Loopback PCMs were closed, and no
owned container or active recovery intent remained. The retained archive is
`files/client-step4/evidence.tar` in the session workspace (SHA-256
`a0043d3348ef8df0743fea6712e0aaccbc9cb4e4b19dce70f04a6acf55f9c28d`).

Equivalence here means both modes satisfied the same case-defined functional
limits, including 300 packets/second minimum, at most 5% sequence breaks,
signal, mute and playback thresholds, connection budgets and scenario
deadlines. The status-only case checks the metronome status transition, not
audible output. This single paired observation is not a bound on tracing's
performance overhead or a stability, dedicated-Pi or longevity claim.

Capture only information needed to reconstruct a case:

- case/attempt/artifact/image identities;
- event timelines with source and receipt times;
- fixture requests, responses, commands and raw protocol bytes;
- negotiated PCM parameters and capture windows;
- packet counts, sequence gaps, malformed/overflow counts and peer failures;
- process exit state, bounded stdout/stderr and resource ownership snapshots;
- cleanup actions and recovery intent.

Use bounded in-memory queues or append-only evidence workers where timing is
sensitive. Count dropped events and make incomplete evidence a non-pass.
Provide a compact machine-readable summary and a human-readable failure
summary. Do not add product instrumentation merely to make the harness work.

**Done when:**

- An agent can identify the first failing predicate, relevant timeline,
  artifact/case identity, raw evidence and cleanup state from the output alone.
- Audio-path collection does not synchronously wait on a file or network
  consumer.
- Overflow, dropped records, truncated logs and persistence failures are
  explicit.
- Focused tests cover bounded overflow and timestamp ordering.
- Instrumentation-on versus instrumentation-off behavior is equivalent for the
  functional cases within declared measurement limits.

### 5. Establish the functional reference suite

**Purpose:** turn the demonstrated slice into a useful harness for refactoring
and feature work, without pretending it is already a release gate.

**Status: complete for the five demonstrated functional cases.** The
[suite tool](../../../tools/client-regression/suite/suite.py) pins the
[reference definition](../../../tools/client-regression/suite/reference.json)
and case-template digests, binds only manifest/image/attempt and HTTP version
identity, and independently verifies passing evidence. It writes compact
success summaries and retains failure evidence in a private ignored root.
Explicit pruning retains the newest three completed failures per case;
active or uncertain attempts are never pruned. Offline tests cover identity
binding, changed pins, locking, bounded pruning, symlinks, incomplete cleanup,
summary and failure retention.

On `genie1`, all five unchanged-reference cases passed three consecutive
attempts each without retries. A distinct candidate executable with embedded
version `ebbde4a2e659cd2f824e968c08dcf6f6beda505a` passed all five once with
the same frozen behavior; its executable SHA-256 is
`5fad1ac8d94e5c82772531134fdd2e7cedd09faf2cee0cf141b55a81874f62c2`,
and its build provenance is unverified. A deliberate wrong artifact identity
produced a retained HTTP behavior mismatch, raw request and verified cleanup.
An independently rehashed silent-playback corruption was rejected by the
PCM oracle; runner negative controls also reject corrupted packet, channel,
mute and status observations. All host runs had verified cleanup.

The ignored `runs/step5-genie1/` holds 20 suite pass summaries, an additional
final reference-stream smoke-test summary and the intentional failure. The
main archive retained in the session workspace is
`files/client-step5/results.tar` (SHA-256
`db8ef3d9ae8b6b902e07cf7d3b51d90d25dfb7dd6e68a697fa102a7768210961`).
The pinned image export is in the ignored artifact cache, with its archive
digest in the reference definition; the recipes remain non-reproducible
because their base and packages are mutable. These few shared-host runs are
not proof of stability or release readiness; a dedicated Pi pass remains
Step 6.

Freeze the unchanged reference artifact and case expectations. Resolve
artifact-specific identity fields separately from behavior that must remain
identical. Run enough clean reference repetitions to identify unstable cases,
but do not use retry-until-green as a pass policy.

Store successful results as compact summaries containing case ID, attempt ID,
artifact/image/runner identities, outcome, measured criteria and cleanup
status. Store failures in a dedicated ignored run directory with raw evidence,
logs, manifests and the verifier. Retain the newest three failures per case
by script, with explicit pruning and no deletion of an active run. Keep the
image build recipe and digest durable; do not put large mutable image layers
or raw successes in Git.

The preferred storage arrangement is:

- repository: case JSON, verifier code, schemas and documented provenance;
- CI/artifact storage or a dedicated host cache: pinned image/export and
  reference artifact, addressed by digest;
- ignored local/CI run root: per-attempt outputs and failures;
- summary/check metadata: compact successful result and source/CI identity.

**Done when:**

- The functional cases pass on the unchanged reference from clean environments
  with recorded identities and cleanup.
- A deliberate command-ID, packet, channel, mute, status, file-effect or
  missing-retry corruption is rejected.
- A failed run preserves enough information for an independent agent to
  diagnose it without the original interactive session.
- Failure retention/pruning is bounded and tested.
- A candidate can be run with the same JSON stimuli without candidate code
  generating expected output.

### 6. Run final functional passes on the dedicated Raspberry Pi host

**Purpose:** validate the functional suite on representative hardware timing
after the environment and cases are stable.

Use a Pi dedicated exclusively to Docker test hosting. Record OS, kernel,
Docker, architecture, audio cards, timer configuration, image digest and
artifact identities. Do not mix this work with longevity claims.

**Done when:**

- All required functional cases run on the dedicated host with no unrelated
  hardware users.
- Results distinguish a functional behavior failure from a host/preflight
  failure and include the host manifest.
- Cleanup leaves no owned container, active recovery intent, timer mutation or
  open test PCM.
- Reference behavior is characterized on the Pi before candidate comparison.
- Any x86-versus-Pi difference is recorded as a declared environment boundary,
  not hidden by relaxed assertions.

### 7. Defer the longevity platform

**Purpose:** avoid making the functional harness unnecessarily complex before
it can reliably run useful cases.

After the functional suite is stable, add a separate longevity mode or case
family for multi-minute/hour observations. It may require chunked evidence,
independently paced remote audio, nonrepeating counters, resource/clock
sampling, reconnect scenarios and stronger continuity criteria. Its criteria
belong in its JSON cases; they are not implicit requirements for every
functional case.

**Done when:**

- Longevity cases have explicit duration, continuity, resource and error
  tolerances.
- Startup and steady-state windows are reported separately.
- Evidence remains bounded and incomplete long runs cannot pass.
- Reference stability and host conditions are characterized before candidate
  comparison.
- Longevity failures do not force diagnostic complexity into ordinary
  functional cases.

## Completion boundary

The improvement plan is complete for the initial harness when:

1. failure cleanup and evidence integrity are trustworthy;
2. a handful of broad JSON cases exercise repeated and distinct patterns;
3. refactoring has produced clean, tested separation based on those cases;
4. instrumentation is bounded and agent-consumable;
5. the unchanged reference passes the functional suite with compact summaries
   and durable failure artifacts;
6. the dedicated Pi functional pass is complete or explicitly blocked.

At that point the harness is a viable functional platform and a reasonable
base for candidate/refactoring comparisons. Longevity testing remains a
separate follow-on effort, not an unfinished prerequisite hidden inside the
functional completion claim.

## Related authority

- [Runner current state](../../architecture/client-regression-runner.md)
- [Environment controller](rust-environment-controller.md)
- [Suite implementation plan](client-suite-implementation.md)
- [Coverage map](client-regression-coverage.md)
