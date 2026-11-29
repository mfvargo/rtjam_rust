# Client regression suite: local cloud and WebSocket peer cases

## Purpose and status

Specify the independent local HTTP and WebSocket peers used to characterize
the Rust client's C03 registration/service-ping behavior and C04 chat transport.
The client source, not a presumed service contract, is authoritative for the
initial regression fixtures.

**Planning status:** complete for T04. No peer, case, external service, or
WebSocket contract has been executed or verified. The fixtures proposed here
must run entirely inside the dedicated test VM with synthetic tokens and
identity. The separate web/service codebase is unavailable; Rust-client
characterization does not certify external interoperability.

## Scope and dependencies

- **Keep real:** the unmodified `rtjam_sound` process, `JamNationApi`,
  `Room`, `websocket_thread`, incoming/outgoing message handling, and client
  registration/ping orchestration.
- **Fake:** only the HTTP service and WebSocket server at their network
  boundaries. Do not call adapter helpers instead of observing actual requests
  or use `WebsockMessage` Serde output as the expected wire contract.
- **T02:** owns the VM, no-egress policy, process supervisor, readiness
  journal, deadlines, and cleanup. The peers bind only guest-local addresses.
- **T01:** supplies immutable artifact identity and source/build manifest.
- **T03/T05:** consume incoming command envelopes and assert admin or command
  outcomes. C04 transport tests may use a T03/T05 benign command as their
  end-to-end relay probe, but command semantics remain owned there.
- **T10/T11:** T10 uses this peer contract for lifecycle fault schedules; the
  integrated [implementation plan](../../testing/client-suite-implementation.md) keeps one
  shared peer/runner interface. Do not create a second peer framework.

There is no requirement to connect to production, Internet DNS, or the
unavailable external WebSocket codebase. Configure explicit local URLs for
normal cases. For default-URL cases, use the T02 guest-only mapping and prove
egress remains blocked.

## Source-backed wire behavior

### HTTP registration and keepalive

[JamNationApi::jam_unit_register](../../../../src/common/jam_nation_api.rs) issues
`POST <api_url>jamUnit` with JSON containing these fields:

| Field | Current source value |
| --- | --- |
| `token` | Current token; empty at first registration |
| `lanIp` | Literal string `"10.0.0.0"` |
| `macAddress` | VM-derived MAC string |
| `gitHash` | Build hash from the artifact |
| `canTalkOnWebsocket` | String `"true"` |

It stores `jamUnit.token` only if that nested value is a string. Missing,
wrong-shaped, empty, or non-string token data leaves the token empty. The
client's initial [init_api_connection](../../../../src/sound/client.rs) ignores
registration errors and retries without a token after a two-second sleep.

The HTTP helpers build `POST`/`PUT` URLs by appending path text to the
configured base URL. For status >=500 they return an empty JSON object without
parsing the response body. Other status codes are not explicitly rejected:
their response body is parsed as JSON. Thus a 4xx with a valid token-shaped
body may still be treated as registered, while malformed JSON/transport errors
are ignored by the initial retry loop. Characterize these source behaviors;
do not make an HTTP status code alone the success oracle.

After startup, [jam_unit_ping_thread](../../../../src/sound/client.rs) issues an
immediate `PUT <api_url>jamUnit/ping` with `token`, `lanIp`, `macAddress`, and
`gitHash`. A response whose `jamUnit` field is null/missing causes token loss;
an error also clears the token. Successful pings are spaced by ten seconds.
After token loss it attempts registration again and sleeps two seconds.

The refreshed token belongs only to the API object moved into the ping thread.
At initial startup the client has already copied the original token into the
WebSocket thread and the `JamEngine`; this source does not propagate a later
token refresh into either consumer. A service fixture must not imply that
re-registration updates the existing room/engine identity.

The HTTP client has no application-configured request timeout in these call
sites. Record the resolved dependency/toolchain and actual timing; do not
assume an undocumented timeout as a product contract. Harness deadlines and
process termination are owned by T02.

### WebSocket handshake, room actions, and messages

[Room::new](../../../../src/common/room.rs) connects to the configured URL and
upgrades to WebSocket. The client does not use HTTP cookies or a bearer header
in this code path; the token becomes the room name after connection.
`Room::join_room` sends:

1. A text JSON `action` envelope for `createChatRoom` with `params.name` equal
   to the token and `params.action` set to `"createChatRoom"`. The first
   `messageId` is `0`.
2. After a fixed one-second sleep, a text JSON `roomAdd` event with `room`
   equal to the token and `messageId` `1`.

The local state changes to inside after attempting the `roomAdd` write; the
client does not wait for an ACK. These are source-derived initial expectations;
capture actual frames from the frozen reference and compare JSON structurally
(object key order is not meaningful).

Outgoing chat/status is a text `say` envelope with `messageId`, `room`, and
`message`. `message` is itself a string containing serialized JSON. API
messages use `event: "action"` and `params`. The internal
[WebsockMessage](../../../../src/common/websock_message.rs) enum is not the protocol
envelope; construct assertions from [Room::send_message](../../../../src/common/room.rs).

Incoming behavior:

- Primus ping text is detected by substring search for `primus::ping::`;
  matching messages are answered and filtered from application input. Preserve
  the exact observed pong frame: the current construction is a text payload
  formed by prefixing a quote to the remainder after the ping marker.
- Other messages must parse as outer JSON. Only `context == "user"` is
  forwarded. The outer `message` must be a string; it is parsed again as JSON
  before being sent to the client main thread.
- Non-user context and a missing/non-string body are ignored. Invalid outer
  JSON yields a read error; invalid nested JSON is logged/debugged and ignored.
- The room read timeout is 200 ms. `websocket_thread` polls its outgoing
  channel after a read result, including a timeout. It consumes at most one
  queued message per poll.
- A read failure resets local room state; the worker exits that room loop and
  reconnects. Failed writes are not uniformly propagated. Connection failures
  retry after a two-second sleep. No command ACK or room-create ACK is
  generated by the client.

These are current-code observations, not claims about the external server's
intended behavior. Source pointers are
[Room](../../../../src/common/room.rs) and
[websocket_thread](../../../../src/common/websocket.rs).

## Peer fixture design

### One local scripted peer service

Implement a small test-only peer tool in a proposed location
`tools/client-regression/peers/rtjam_peer/`. It may run HTTP and WebSocket
listeners as one guest process, with case-selected ports. Prefer the
repository's Rust ecosystem for the helper; if a WebSocket server dependency
is needed, keep it in test tooling rather than the product dependency graph.
No new product dependency or manifest change is authorized by this plan.

The fixture has two interfaces:

1. **Client-facing HTTP and WS listeners.** They accept only declared routes
   and scenarios; bind to loopback/guest-only interfaces. The WebSocket
   listener records raw text frames after upgrade.
2. **Runner-facing control channel.** A local control socket or case-owned
   scenario file lets the T02 supervisor select a scenario, await observed
   events, queue responses/WS frames, and retrieve the append-only event
   journal. This channel is not visible to the client and is never exposed
   outside the guest.

The concrete serialization/transport of the control channel remains an
implementation choice. It must support ordered, event-anchored steps such as:

- `expect_http(method, path, body_predicate)`;
- `respond_http(status, raw_body)` and `hold_http_until_release`;
- `expect_ws_upgrade(path)`, `expect_ws_text(structural_predicate)`;
- `send_ws_text(raw_frame)`, `send_primus_ping(raw_frame)`;
- `close_ws(direction, close_code_or_transport_drop)`;
- `wait_for_event(event_id, deadline)` and `assert_no_event(window)`.

No automatic success response is allowed. For an undeclared request, record
the raw request as unexpected, return a deterministic non-success/close, and
mark the case `behavior_mismatch`. Fixture parser, bind, or journal failures
are `harness_error`, not client failures. Never retry a client request in the
fixture or infer the expected body using client serializers.

### Raw event journal

Each peer event records `run_id`, `case_id`, monotonic sequence/time and UTC
time, connection ID, direction, protocol, method/path/status or WS opcode,
raw header/frame/body blob reference and SHA-256, structural parse (when
possible), expected scenario step, and result classification. Preserve raw
HTTP request bodies and WS frames before normalization. Store synthetic token
and MAC only; redact them from summaries if the test store is shared.

For JSON comparison, retain raw bytes and compare parsed JSON objects
structurally where property order is irrelevant. Do not normalize endpoint,
method, path, key names, value types, token/identity values, message IDs,
envelope event, nested message serialization type, or event ordering.
Retain transport headers raw; compare application-controlled headers and
upgrade requirements explicitly. Normalize only inherently generated values
such as a per-handshake WebSocket key, and only after recording the raw header.

### Readiness and bounded timing

- HTTP peer readiness is its listener-bound event. Registration readiness is
  an observed valid `POST jamUnit` plus its scripted token response.
- WS readiness is an observed upgrade followed by both room frames. Do not
  call the room connected merely because the TCP port accepted a connection.
- Commands require T02 runner readiness plus the WS peer ready event; send a
  single declared command frame and observe the resulting client response or
  externally visible effect.
- Ping cadence/retry tests anchor times to peer arrival, injected response,
  and observed next request. Use reference-calibrated tolerance for scheduling;
  do not turn source sleeps into a new absolute SLA.
- Every wait uses T02 deadlines. A held HTTP request may block the client
  thread; if the request does not complete before the case deadline, record
  the active state and tear down the supervised process. Do not wait
  indefinitely or call the timeout a client retry.

## Case index

`Source-inferred` expectations require capture on the immutable T01 reference.
Cases are R2 unless otherwise marked. Priority P0 is the first protocol slice;
P1 expands failure/messaging paths; P2 is edge characterization. No case below
has been executed.

| Case ID | Priority | Boundary stimulus and expected external evidence |
| --- | --- | --- |
| C03-REG-01 | P0 | Script valid registration response with a synthetic token; capture `POST` path/JSON values and subsequent WS room token. Require token in both observed flows, matching T01 hash and VM MAC. |
| C03-REG-02 | P1 | Return missing `jamUnit`, missing token, empty token, wrong token type, and wrong outer shape in separate fresh runs. Expect repeated registration, no WS upgrade, and no engine-start readiness until harness deadline (source-inferred). |
| C03-REG-03 | P1 | Return HTTP 5xx with malformed and token-looking bodies. The adapter returns empty JSON for 5xx, so the client must not accept the body token and retries. |
| C03-REG-04 | P2 | Return a 4xx with valid `jamUnit.token` JSON. Characterize whether client accepts token despite status; source currently parses non-5xx status bodies and does not check success status. |
| C03-REG-05 | P1 | Return malformed JSON on a non-5xx response, then valid response. Capture first request, retry timing, and success; no invented error/status semantics. |
| C03-REG-06 | P1 | Refuse connection or hold the response past the harness deadline. Capture attempted request, client process state, absence/presence of later requests, then terminate via T02; never assert an unbounded retry from a blocked synchronous request. |
| C03-REG-07 | P1 | After successful startup, respond to immediate ping with a valid `jamUnit`; observe ping method/path/body and next periodic ping after source interval. Compare timing to repeated reference runs. |
| C03-PING-01 | P1 | Return missing/null `jamUnit` or HTTP 5xx on ping; observe token-loss handling, subsequent registration and the original token still used by existing WS/engine. No refresh propagation is expected absent a source change. |
| C03-PING-02 | P2 | Drop/reset ping connection, then restore scripted registration. Capture request sequence, bounded retries, and WS room continuity; distinguish transport error from a valid JSON response. |
| C03-URL-01 | P2 | If secure URLs are in a supported matrix, characterize HTTPS registration through the resolved HTTP client and WSS connection through the current WebSocket adapter. Do not assert either scheme works based on URL syntax alone; otherwise record secure transport as an explicit unsupported/unverified scope. |
| C04-ROOM-01 | P0 | Successful upgrade: capture `createChatRoom` action (`messageId` 0) and `roomAdd` (`messageId` 1), token room/name, frame types, and ordering. Do not require server ACKs. |
| C04-TX-01 | P0 | Wait for a periodic client chat/status message or trigger a declared harmless response case; verify `say` envelope and that nested `message` is a JSON string. Preserve raw frame and monotonic order. |
| C04-RX-01 | P0 | Inject outer `context:"user"` with a string-encoded valid command/status message. Verify it crosses to the real client behavior and capture the resulting external response/effect owned by T03/T05. |
| C04-RX-02 | P1 | Inject valid outer JSON with non-user context, then user context with missing/non-string `message`; neither reaches the client command boundary. Verify no corresponding effect. |
| C04-RX-03 | P1 | Inject user message with malformed nested JSON. Expect ignored input and an otherwise-live WS room (source-inferred); no command side effect. |
| C04-RX-04 | P1 | Inject malformed outer JSON. Capture the read/connection failure and subsequent reconnect/room recreation; classify any process failure separately. |
| C04-PRIMUS-01 | P1 | Inject `primus::ping::` in a text frame; capture exact raw pong frame and confirm no application command. Also test a non-ping control frame and a benign text containing the substring to characterize substring detection. |
| C04-RECON-01 | P1 | Close/drop the established connection; accept next connection and capture new handshake, room-creation and roomAdd messages. Determine whether IDs restart with the new `Room` instance and whether room name remains the startup token. |
| C04-TX-02 | P2 | Force peer close/write failure while a client message is queued. Capture what is delivered before/after reconnect; record ignored write errors and no assumed delivery/ACK guarantee. |
| C04-FILTER-01 | P2 | Burst multiple valid user messages and client outgoing status requests; record order and bounded drain behavior (one outgoing channel item per read poll). No lost-message guarantee beyond reference observations. |

### Case ownership, oracle, and cleanup

The oracle is the frozen T01 executable's raw protocol trace plus explicit
source-derived structure above. Every mismatch must retain the raw request or
frame, parsed view, scenario step, peer/client timestamps, artifact manifest,
and T02 environment manifest. Case-specific expected source paths are linked
above. Protocol body fixtures are hand-authored from source construction sites,
not produced by `JamNationApi`, `Room`, `WebsockMessage`, or the candidate.

Run each case from a fresh T02 snapshot, isolated port allocation, and
synthetic token/MAC. Process is managed only by the T02 supervisor. The peer
must stop, release ports, seal raw captures, and pass journal integrity before
the VM overlay is discarded. For a held request or stuck client, preserve the
first timeout evidence and do not retry until green. T01/T02 result classes
apply: mismatch -> `behavior_mismatch`, fixture/journal failure ->
`harness_error`, unavailable network isolation -> `blocked`, deadline ->
`case_timeout`, and unproven cleanup -> `cleanup_failure`.

## Implementation work breakdown

The [T11 implementation plan](../../testing/client-suite-implementation.md) consolidates
these proposed paths; none are implemented yet.

| Work item | Proposed path | Prerequisites | Acceptance |
| --- | --- | --- | --- |
| T04-I1: HTTP peer | `tools/client-regression/peers/rtjam_peer/http/` | T02 guest/control channel | Strict route/method/body matcher, scripted raw responses, held/refused connections, unexpected-request failure, raw journal, fixture self-test; no production dependency. |
| T04-I2: WebSocket peer | `tools/client-regression/peers/rtjam_peer/ws/` | T02 guest/control channel; T04-I1 event store | Accept local upgrade, capture text frames, inject raw frames, close/drop connections, observe room reconnect; compare production envelopes independently of Serde enum shape. |
| T04-I3: scenario controller | `tools/client-regression/peers/rtjam_peer/scenarios/` | T02 runner; peer events | Versioned deterministic scenarios with event waits, explicit deadlines, malformed/unexpected request reports, and reproducible reset. |
| T04-I4: registration/ping cases | `tools/client-regression/cases/cloud_ws/registration/` | T01 artifact; T02 supervisor; T04-I1/I3 | Valid, retry, status/body, ping/token-loss cases produce stable raw request traces and distinguish token copies from refresh state. |
| T04-I5: chat/envelope cases | `tools/client-regression/cases/cloud_ws/room/` | T01 artifact; T02 supervisor; T04-I2/I3; T03 or T05 effect oracle for command relay | Room creation/join, outgoing nested messages, incoming filters, Primus, reconnect and bounded failures are captured against the unmodified artifact. |
| T04-I6: interoperability TODO | T04 handoff evidence section | External service code becomes available | Inventory external envelope/ACK/filter/token evidence with provenance; publish differences without replacing Rust reference behavior or adding runtime dependency. |

The smallest validation ladder is peer self-test with synthetic raw HTTP/WS
fixtures, then one reference registration + room join, then one nested-message
round trip, then retries/token loss/reconnect. Before relying on the peer,
prove that an undeclared HTTP request and an unexpected WebSocket envelope
produce a failing report rather than a permissive success response.

## Deferred external-contract TODO

When the other WebSocket codebase is available:

1. Identify the exact server version/commit and where route/action/message
   handling is implemented.
2. Compare create/join actions, user context and nested-message encoding,
   ACK/error behavior, message IDs, Primus ping/pong, room naming, token
   replacement, reconnect, close codes, and status delivery with the raw
   Rust-client characterization.
3. Keep each external observation separate from source-inferred expectations.
   Record disagreements and obtain a product-owner decision before changing
   parity or accepted fixtures.
4. Do not fetch or execute the external service as a prerequisite to the
   hermetic Rust-client suite.

## Open implementation decisions

- Select the peer server/control-channel implementation and pin its test-only
  dependencies in the harness, not the product dependency graph. The
  implementation must use T02's event journal and process API.
- Decide whether HTTPS/WSS belongs in the supported client matrix. The current
  code has distinct HTTP and WebSocket transport setup; no secure transport
  capability has been executed or established here.
- Capture actual request timeout/retry behavior with the selected locked
  `reqwest`/`tungstenite` graph. The product code does not configure a request
  timeout, so T02's deadline remains the only test-run bound until evidence
  says otherwise.
- Compare Primus behavior with the other server codebase only when available;
  preserve raw local characterization and defer any compatibility decision to
  the owner.

## Related docs

- [Suite architecture](../../testing/client-regression.md): no-external-service boundary and
  local peer strategy.
- [Coverage map](../../testing/client-regression-coverage.md): C03/C04 feature inventory.
- [Runner design](client-test-runner.md): peer process ownership, readiness,
  isolation, deadlines, and journal.
- [T03 CLI/config/admin cases](client-config-admin-cases.md): benign external
  command paths that may serve as WebSocket relay probes.
- [T05 command/status cases](client-command-status-cases.md): independently
  authored incoming command fixtures and outgoing status oracles.
- [Control-plane spec](../../../architecture/control-plane.md): transport owner map.
- [Planning tasks](client-regression-planning.md): T04 handoff and T10
  dependencies.
- [Implementation plan](../../testing/client-suite-implementation.md): shared contracts and
  implementation order.
