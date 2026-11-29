# Client regression runner: current state

The standalone [runner package](../../tools/client-regression/runner) currently
validates a narrow version 1 JSON case descriptor. It is separate from the
product Cargo package and does not depend on product code. Its CLI supports
only `validate`:

```sh
cargo run --manifest-path tools/client-regression/runner/Cargo.toml -- \
  validate tools/client-regression/runner/examples/duration-hold.json
cargo test --manifest-path tools/client-regression/runner/Cargo.toml
```

Successful validation means **only** that the descriptor parses and satisfies
the current static checks. It does not check the actual artifact/image
contents, establish isolation, run a case, or establish parity. The example
hashes are placeholders, not available artifacts. Unknown commands, including
`run`, fail; the validator does not create containers, spawn the client, touch
ALSA, start network peers, or mutate host state. Cargo itself may build and
resolve dependencies as usual.

## Contract and ownership

[lib.rs](../../tools/client-regression/runner/src/lib.rs) owns the descriptor,
validation, and the planned T02 terminal-result codes.
[main.rs](../../tools/client-regression/runner/src/main.rs) owns the CLI.
The [duration](../../tools/client-regression/runner/examples/duration-hold.json)
and [event](../../tools/client-regression/runner/examples/event-hold.json)
examples are complete inputs for the current validator, not runnable test
cases. They describe a fixture-level observation, not an external client
assertion.

The initial descriptor requires case/attempt identifiers, area/tier/priority,
reference/candidate role and artifact manifest digest, image digest, loopback-only
network, case-owned filesystem, locally administered unicast synthetic MAC,
capabilities, fixtures, fixture readiness, one HTTP hold and release,
expectations, evidence, cleanup owner/policy, and independent positive
startup/scenario/observation/teardown budgets in milliseconds. SHA-256 fields
are lowercase 64-character hexadecimal strings. The fixture-side `request_id`
is a scripted exchange label, not a requirement that the client sends it.
HTTP port `0` denotes a dynamically allocated port; nonzero ports are
declarations only.

The `elapsed` release declares a hold duration and allowed tolerance; the
`observed_event` release declares an exact actor/event/correlation match,
bounded wait and missing-event classification. It can name a driver event or
an HTTP request observed by a peer. Event-release semantics (including early
and duplicate events), monotonic timing and actual fixture behavior are not
implemented. An eventual scheduler must arm the hold before the request can
complete, measure from the confirmed held event, and listen for release events
from the arm point as specified in the
[controller plan](../work-items/testing/rust-environment-controller.md).

The validator rejects unsupported versions, unknown fields and variants,
malformed identifiers/digests/MACs, missing or duplicate fixture references,
type-incompatible events, missing capabilities/readiness/evidence,
impossible deadlines, and release triggers that depend on the response already
being released. It validates oracle identifiers syntactically; no oracle
catalogue exists yet. The descriptor currently supports only the initial HTTP
hold/driver vocabulary, not ALSA, UDP, client readiness, complete resource
allocation, or all suite cases.

## Next boundaries

The [controller work item](../work-items/testing/rust-environment-controller.md)
owns the remaining schema work, journal and scheduler, shared-host isolation,
fixture integration, and client vertical slice. Neither the presence of
`ResultCode` nor a structurally valid descriptor is a terminal test result.
Keep future fixture adapters and oracles independent of product implementation
and retain T02 as the single lifecycle and journal owner.
