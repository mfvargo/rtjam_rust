# Client regression suite: CLI, configuration, and administrative cases

## Purpose and status

Define external-behavior cases for C01 (CLI, settings, and defaults), C02's
configuration-driven startup, and C12 (administrative file/process effects).
This is a test-design handoff, not executable test code or an endorsement of
the current behavior.

**Planning status:** complete for T03. No cases, fixtures, subprocesses, or
service interactions have been run. Preserve the current executable's actual
behavior as the baseline, including ignored failures, no-ops, repeated command
execution, and immediate exits.

## Scope, tiers, and shared contracts

- **R1:** targeted `Config`/argument oracles supplement process tests; they do
  not prove client startup or external effects.
- **R2:** run the unmodified `rtjam_sound` artifact in the T02 isolated VM with
  local API/WebSocket peers. Configuration and admin messages cross the real
  process/transport boundary; the client parser, dispatch, config, filesystem,
  and process behavior remain real.
- **R3 not required here:** Audio parity is covered by T07/T08. For C01/C12
  cases requiring only API/WS/files/process effects, an ALSA open error may be
  captured while the client main loop remains alive; however, no result may be
  called audio-ready without actual PCM evidence. Avoid JACK.
- **External dependencies:** T02 owns guest/process isolation; T04 owns the
  local HTTP/WebSocket fixtures and raw envelope contract; T07 owns usable
  virtual ALSA. This T03 plan is independent of those plans, but end-to-end
  command cases require T04's ability to send actual `ParamMessage` JSON.

Run each case in a fresh case-owned working directory with a controlled
environment and no host mounts. The client always loads the literal
`settings.json` relative to its process CWD; there is no CLI config-path option.
Do not let missing/bad config reach the public endpoints: use T02's local-only
mapping for compiled-in defaults, and fail closed on all other egress. Use
synthetic MAC/token values.

The normal process path uses the client's real `Config`, Clap parser, local
HTTP/WebSocket clients, command dispatch, filesystem calls, and child process
launch. Do not mock `init_config`, `handle_websocket_messages`, or the behavior
under assertion. `Config` unit tests are supplementary only. Do not invoke
production update/shutdown behavior or supply arbitrary remote command strings.

## Source-backed current behavior

### CLI

[The `rtjam_sound` example](../../../../examples/rtjam_sound.rs) initializes logging,
reads the build hash, then parses `Args`. It has a custom `--version`/`-v`
boolean that prints the build hash and exits; Clap's built-in version flag is
disabled. Clap supplies `--help`/`-h`. ALSA is opt-in via `--alsa`/`-a`;
otherwise startup chooses JACK. Input/output options default to
`hw:SigmaI2SCodec,1` and `hw:SigmaI2SCodec,0` and are passed to
[client::run](../../../../src/sound/client.rs). The client has no CLI option to
select a settings filename, API URL, or WebSocket URL.

For this ALSA-only suite, process cases pass `--alsa` and explicit safe device
names when they need to continue into backend startup. Test default device
strings using `--help` output and reference capture rather than opening Pi
hardware. Do not start the JACK default path.

### Settings load and precedence

[client::run](../../../../src/sound/client.rs) calls `init_config(None)`, which uses
`settings.json` in the process working directory and supplies hard-coded
defaults:

| Key | Expected type | Built-in fallback |
| --- | --- | --- |
| `api_url` | string | `http://rtjam-nation.com/api/1/` |
| `ws_url` | string | `ws://rtjam-nation.com/primus` |
| `no_loopback` | boolean | `false` |

`mac_address` is obtained from the OS, not settings. There is no `settings.json`
schema validation at the client boundary. In [Config::build](../../../../src/common/config.rs),
an invalid config filename fails, but the client always supplies a valid fixed
filename. Read errors log a warning and continue with defaults. Invalid JSON
also logs a warning and leaves file settings empty. For a parsed object,
lookups use the file value if it has the expected type; otherwise they fall
back to the caller's default. Extra and missing keys are tolerated. An empty
string is still a string and is not replaced by the built-in URL.

`api_url`, `ws_url`, and `no_loopback` are consumed during client startup. URL
selection must be observed at the local API/WebSocket boundary. The effect of
`no_loopback` on audio is verified by C08/T08, not inferred from a loaded
setting or log line.

### Administrative routes

The client handles these parsed command IDs in
[handle_websocket_messages](../../../../src/sound/client.rs). T03 covers their
external effects, not the general parser/command-ID matrix assigned to T05.

| Command | Current source behavior to characterize |
| --- | --- |
| `SetAudioInput` (1000) | Truncates or creates `soundin.cfg` in the process CWD and writes `sValue`. It does not reconfigure the already-open PCM. Write/sync errors are ignored; create/open failures are logged. |
| `SetAudioOutput` (1001) | Same behavior for `soundout.cfg`; it is not a live PCM reconfiguration. |
| `ListAudioConfig` (1002) | Runs `cat soundin.cfg`, defaulting its `driver` field to `hw:USB` only if spawning `cat` fails; runs `aplay -l`; returns captured stdout values in a chat status. Child exit status and stderr are not checked. |
| `CheckForUpdate` (1003) | Calls `std::process::exit(-1)` immediately. It does not perform an update in this Rust route. |
| `RandomCommand` (1004) | Splits `sValue` on literal spaces, launches the first token via `Command` (not a shell), and returns stdout or `"Error"` if spawning fails. Nonzero child status/stderr are not reported. Source currently calls this helper once for logging and a second time for the response, so a safe fixture should observe two invocations. |
| `RebootDevice` (9998) | Marked deprecated in `JamParam`; no explicit client handler. It is forwarded to the engine, whose default arm logs an unknown command. No OS reboot call is present on this route. |
| `ShutdownDevice` (9999) | Calls `std::process::exit(-1)` immediately. It does not issue an OS shutdown command. |
| `StopAudio` (10000) | Forwarded to the engine, which sets its running flag false. It stops the engine/audio work, not the client process or its independent control threads. |

Confirm numeric values at
[JamParam](../../../../src/sound/param_message.rs); do not duplicate this table as a
complete protocol inventory. The first six client-side special cases above
include commands whose behavior is unusual or potentially unsafe. All
end-to-end administration cases run only in a disposable guest with
synthetic peers, isolated CWD, and a fixture-only command search path.

## Case index

Case priority is the suggested implementation order. `Source-inferred` marks
behavior to confirm against the frozen reference artifact; no outcome below
has been executed.

| Case ID | Tier / priority | Behavior and external oracle |
| --- | --- | --- |
| C01-CLI-01 | R1, P0 | `--help`/`-h`: stdout/stderr, exit, advertised flags/defaults; independent parser output capture. |
| C01-CLI-02 | R1, P0 | `--version`/`-v`: build hash output and exit without cloud/audio startup; compare with T01 manifest. |
| C01-CLI-03 | R1, P1 | Invalid flag/value: parser output and non-success exit; reference capture is authoritative for exact output/status. |
| C01-CLI-04 | R2, P1 | Explicit `--alsa --in-dev ... --out-dev ...` arguments: verify no JACK path and record actual PCM names/open attempt; T07 capability gates any audio assertion. |
| C01-CFG-01 | R2, P0 | Valid complete `settings.json`: API request targets configured local API, WebSocket connects to configured local WS, synthetic MAC is OS-derived, and no-loopback setting is recorded for C08. |
| C01-CFG-02 | R2, P0 | Missing `settings.json`: local mapping intercepts both compiled-in default URLs; assert actual default request/connection behavior and no public egress. |
| C01-CFG-03 | R2, P1 | Malformed JSON: startup proceeds using built-in defaults; local mapping catches requests; preserve warning as observed output but do not assert volatile formatting. |
| C01-CFG-04 | R2, P1 | Partial/empty object: supplied valid field overrides, missing keys use defaults; observe selected API/WS targets independently. |
| C01-CFG-05 | R2, P1 | Wrong-typed URL/bool values: typed lookup falls back per-key to built-ins; observe targets and no-loopback's downstream audio behavior only in C08/T08. |
| C01-CFG-06 | R2, P1 | Empty string URL value, tested separately for API and WS: it is a valid string, not a fallback trigger; record client failure/retry behavior without allowing fallback to an external endpoint. |
| C01-CFG-07 | R2, P2 | Extra key and attempted `mac_address` override: extras do not change known values and identity remains the VM MAC; confirm only fields used by client affect requests. |
| C01-CFG-08 | R2, P2 | Unreadable settings path: use an owned directory named `settings.json` or an unprivileged guest permission fixture; current behavior warns and uses defaults. Avoid relying on chmod under root. |
| C12-FILE-01 | R2, P0 | `SetAudioInput`: create missing `soundin.cfg`; exact bytes, file ownership/path, and later read behavior. |
| C12-FILE-02 | R2, P0 | `SetAudioOutput`: same for `soundout.cfg`. |
| C12-FILE-03 | R2, P1 | Existing files: truncate old tail and replace with exact new bytes. Proving no live device switch requires the T07 PCM path; otherwise report file effects only and leave live-reconfiguration unverified. |
| C12-FILE-04 | R2, P2 | Unwritable target/non-NotFound open error and missing parent: capture logs, process liveness, unchanged external device configuration, and absence of success-shaped report. Actual write/sync failure is ignored and may require a narrow filesystem fault fixture. |
| C12-ADMIN-01 | R2, P1 | `ListAudioConfig`: fixture-only `cat`/`aplay` record exact invocations/args/stdout; validate response fields and behavior for missing input config or spawn errors. If `cat` starts but cannot read a missing file, expected stdout is empty; the `"hw:USB"` fallback is only for failure to spawn `cat`. |
| C12-ADMIN-02 | R2, P0 | `RandomCommand` with a safe fixture executable: controlled PATH, exact argv/stdout response, and two invocation records; additionally test spawn failure returns `"Error"` and never invokes an unapproved tool. |
| C12-ADMIN-03 | R2, P0 | `CheckForUpdate`: process exits immediately; capture status/signal and WebSocket close; assert no updater/tool/file/host side effect. |
| C12-ADMIN-04 | R2, P0 | `ShutdownDevice`: same immediate process exit; assert no OS shutdown/reboot action. |
| C12-ADMIN-05 | R2, P1 | Deprecated `RebootDevice`: with a live T07 audio engine, deliver in VM; client remains up and no reboot command or host action occurs; characterize ignored engine command. Otherwise mark blocked, not passed. |
| C12-ADMIN-06 | R2, P1 | `StopAudio`: with a live T07 audio engine, audio work stops while client process/control path remains; distinguish from process exit and capture observable WS/ping continuity where stable. Otherwise mark blocked, not passed. |

### Case assertion and tolerance rules

For CLI output, preserve raw stdout, stderr, exit status, and artifact identity.
Ignore only volatile environment paths if they are proven not to affect the
assertion; do not strip option names, defaults, help text, build hash, or parser
error type. `--version` must match that artifact's own T01 hash, not the other
artifact's hash.

For settings, assert selected peer address/path and received request bytes,
not only logs or a `Config` helper result. Compare JSON structurally only under
the suite's approved normalization; field names/types and values remain
significant. The no-loopback key's behavior requires C08 signal evidence.
Compiled-default cases must positively record the local route/mapping and
negatively prove no external egress.

For files, compare exact bytes, relative path, whether a file was created or
truncated, and post-case inventory. Do not normalize whitespace/newlines
unless the captured reference proves they vary; current code writes `sValue`
bytes without adding a newline. A request to change a config file is not proof
that the running PCM changed.

For child commands, record executable resolution, argv, invocation count,
stdout/stderr, exit status, and all writes within the case directory. The
expected two invocations for `RandomCommand` are source-inferred and should be
verified on the frozen artifact before making it a parity assertion. Never
assert arbitrary command execution by using a real host utility with
side-effects. For immediate exits, compare the actual Linux process status and
peer close against reference capture; report the exit as expected behavior,
not a harness crash. No wall-clock duration is compared byte-for-byte; each
case uses T02 deadlines and readiness events.

## Fixture and safety design

- Use T02's VM supervisor and append-only journal. Capture the T01 manifest,
  command input, peer event IDs, file digest/inventory, process/child events,
  stdout/stderr, and cleanup proof.
- Use T04's local peer to provide a registration token and send one command at
  a time. Its fixture must expose actual JSON input and command response
  envelopes while recording them independently; T03 does not define or mock a
  replacement WebSocket protocol.
- For settings readiness, require the local API to observe registration and
  return its synthetic token, then require the selected WebSocket endpoint to
  receive the client handshake. For admin stimulation, wait for that ready
  peer and the T02 process scope; deliver one command per case. Engine-routed
  `RebootDevice`/`StopAudio` additionally require T07 proof that the audio
  engine is actively processing.
- For normal settings, point URLs directly to guest-local fixture listeners.
  For missing/malformed/wrong-type URL cases, map the exact built-in hostname
  to a local fixture within the guest or fail closed; record the selected
  mapping. Never rely on DNS forwarding or a fallback to production.
- Launch client in an owned CWD with only synthetic `settings.json`,
  `soundin.cfg`, `soundout.cfg`, and test outputs. Keep the executable
  read-only. For unreadability, run unprivileged; root permissions can make
  chmod-based failures unreliable.
- `ListAudioConfig` and `RandomCommand` use `Command` lookup. Put only
  allowlisted fixture executables in the case PATH (plus the minimum fixed
  system paths needed to start the guest process). Fixture implementations
  record invocation count/argv and emit fixed output. Do not make a shell
  wrapper parse untrusted command strings.
- Run `CheckForUpdate` and `ShutdownDevice` only in a disposable child/VM
  process. They intentionally terminate the process; no live service, restart
  manager, shutdown binary, updater, host filesystem, or production command is
  present. Use a known benign ALSA setup or let registration/WS readiness
  prove the command route before the engine reaches an irrelevant backend
  failure.
- `RebootDevice` is safe to characterize only inside the VM. Verify it does
  not execute a reboot; do not infer safety solely from enum name/comments.
- Cleanup terminates the whole process scope, stops local fixtures, records
  outputs before overlay discard, and proves no fixture child or case file
  escaped. A client timeout/failed readiness is not a pass.

## Implementation work breakdown

The proposed implementation paths are consolidated in the
[T11 implementation plan](../../testing/client-suite-implementation.md); they are not
created test files.

| Work item | Proposed owner/path | Prerequisites | Acceptance |
| --- | --- | --- | --- |
| T03-I1: CLI capture | `tools/client-regression/cases/cli/` | T01 artifact; T02 supervisor | Captures help/version/invalid-arg behavior without cloud, audio, or filesystem side effects; confirms Clap flags/defaults against source and reference. |
| T03-I2: settings matrix | `tools/client-regression/cases/config/` | T02; T04 local peer/mapping interface | Runs valid, absent, malformed, partial, wrong-type, empty-string URL, extra-key, and unreadable cases in fresh CWDs; peer traces establish actual URL choice and VM MAC; fallback egress is blocked. |
| T03-I3: file command cases | `tools/client-regression/cases/admin_files/` | T02; T04 command-injection fixture support | Tests SetAudioInput/Output create/truncate/error effects and ListAudioConfig output with fixture-only `cat`/`aplay`; no host file or real command is touched. |
| T03-I4: process/admin cases | `tools/client-regression/cases/admin_process/` | T02; T04 command injection; T07 for RebootDevice/StopAudio engine behavior | Verifies safe RandomCommand fixture invocation count/argv and update/shutdown exit behavior. Covers RebootDevice/StopAudio only with a live virtual PCM; otherwise marks those cases blocked. All runs are VM-contained and fully reaped. |
| T03-I5: oracle capture | Journal records in the above case folders | T01 manifest; T02 journal; local reference executable | Stores raw reference output/peer/filesystem/process evidence with digests, expected-vs-inferred labels, and no tolerance that hides changed fields/effects. |

The smallest validation sequence is: parser-only CLI commands; then each
settings case against the local peers; then each administrative command in a
fresh process/overlay. Do not run generic `cargo test` as a substitute for
these external behavior assertions. Existing focused tests in
[Config](../../../../src/common/config.rs) and client `init_config` may be reused
after inspecting their fixed temp paths and side effects; they are not the
process oracle and must not run concurrently with cases that use the same
files.

## Blockers and open implementation decisions

| Question | Current status / required resolution |
| --- | --- |
| How will T04 inject `ParamMessage` and expose response bytes? | T04 specifies raw user-frame injection and peer journaling; the integrated plan assigns the shared peer and runner contracts. Concrete controller code remains an implementation task. Use the real client transport, not direct helper calls. |
| How will fallback hostnames be intercepted? | T02 guest-only resolver/route policy must prove local interception and zero egress. |
| Can the minimal runner use an ALSA open-failure path for non-audio admin cases? | Source indicates audio startup runs in a worker and its error is logged there; verify process readiness on the reference. If not, require T07 virtual PCM preflight rather than skip cases. |
| How to induce write/sync failure deterministically? | A case-owned read-only target can test open failure. A partial write/sync failure may need a narrowly scoped filesystem fault fixture; do not add a product seam until justified. |
| What does failure reporting expose? | Current write helper does not return write errors to the command route. Record visible logs/files/process effects; do not invent an error response. |
| Is command invocation count stable? | `RandomCommand` source currently invokes twice; acquire reference traces and retain that surprising behavior unless an explicit parity exception is approved. |

The test architecture remains accurate: C01/C12 are external behavior, service
fallback is contained, and tests are wholly inside the dedicated environment.
No new production behavior or environmental assumption is introduced here.

## Related docs

- [Suite architecture](../../testing/client-regression.md): parity, local service isolation,
  and result gates.
- [Coverage map](../../testing/client-regression-coverage.md): C01/C12 area boundaries.
- [Runner design](client-test-runner.md): process, file, network, and teardown
  ownership.
- [Build baseline](client-build-baseline.md): artifact identity.
- [Planning tasks](client-regression-planning.md): T03 handoff.
- [Implementation plan](../../testing/client-suite-implementation.md): shared peer, runner,
  and command-case implementation order.
- [Runtime/development](../../../architecture/runtime-and-development.md): CLI and
  configuration ownership.
