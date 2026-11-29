# Runtime and development

## Purpose and scope

Map executable entrypoints, build/configuration ownership, Pi service launch,
and the existing validation surfaces. Audio behavior, network contracts, and
hardware registers belong to their area specs. This document is the current source of truth for code-backed runtime and
development ownership. It distinguishes inspected implementation from
installation, build, and platform claims that have not been executed.

## Architecture and ownership

The product is one Cargo package, not a workspace of services. The separate
[regression runner package](client-regression-runner.md) is not part of the
product package. The library exposes common, sound, server, hardware, and
utility modules. Product runnable programs are
Cargo examples: `rtjam_sound` and `rtjam_broadcast` are the product entrypoints;
the other examples exercise hardware, WebSocket transport, or recording export.
Module declaration files expose modules; they do not own the runtime behavior.

The manifest includes ALSA, JACK, OpenSSL, and Raspberry Pi dependencies without
per-target feature gates. `pedal-board` is a Git dependency on its `master`
branch, not an in-tree effects implementation. Native prerequisites and actual
supported platforms need validation before treating README portability claims
as guarantees.

## Important flows and contracts

### Build and launch

- `build.rs` uses `vergen`; `utils::get_git_hash` reads `VERGEN_GIT_SHA`.
- `make all` builds release examples, generates Rustdoc without dependency
  docs, and writes a version file. It is not just a two-binary build.
- The sound CLI selects ALSA with `-a`/`--alsa`; otherwise it selects JACK.
  Input/output device arguments are passed to the client, and `--version`
  prints the build hash. The broadcast CLI prints the hash for any extra arg.
- Both product entrypoints initialize `env_logger`. Startup then enters client
  or server orchestration and requires rtjam-nation registration.

### Reference client artifact

The first Linux/ALSA regression reference was built offline from clean commit
`d8c81d1d99d1fbc640a17083be01d3a322ea5757` using the existing ignored
workspace lock. Its release executable has SHA-256
`42881cee8e7f6ee8905cb1dff991c7aae62af6750622b882102446e3f3f14d7b`;
`--version` reports the same commit. A device-free, network-disabled container
on `genie1` independently verified both values and exited successfully. This
was an identity/staging check, not a client behavior or ALSA test.

The [local artifact bundle](../../tools/client-regression/artifacts/reference-d8c81d1d99-eda96be64613/)
is ignored by Git and must be backed up separately. Its `manifest.json`
(SHA-256 `1f86dac708deb62264c04d327629a0efef00ae00100e448dbedbdc1bd44a0145`)
identifies the executable, source bundle, lock, vendored dependencies, build
environment, image used for staging, and evidence. The generated vendor
configuration contains an absolute path; override that path when relocating
the bundle. The existing lock's historical provenance is unknown. A separate
fresh offline vendored build succeeded but produced a different binary digest;
different embedded dependency source paths were observed, but the complete
cause is unproven. The build environment was Debian 12 on WSL, not a pinned
image; the suite runtime image is not yet selected.

### Configuration

Both orchestrators load `settings.json` relative to the process working
directory. Defaults are supplied by the caller, not centrally by `Config`.
The sound defaults cover API/WebSocket URLs and `no_loopback`; server defaults
also include port `7891`, WAN IP, and `room_mode` (`mix` enables mixing).

`Config` validates the filename; missing/unreadable files use defaults with a
warning, and malformed JSON logs a warning. Typed lookup precedence is file
value, explicit getter default, then constructor defaults. A missing typed
value after those choices returns `MissingConfigError`. Do not promise strict
startup rejection of every invalid file based on old function comments.

### Deployment boundary

The Pi services set `/home/pi/rtjam` as the working directory and restart the
launch scripts. `jackrun.bash` handles download/version checks, reads
`soundin.cfg`/`soundout.cfg`, and currently starts the sound binary with ALSA.
Changing device files is not a live backend reconfiguration. Installation,
binary downloads, service changes, and `make deploy` have external side effects;
do not run them for documentation validation.

## Change guidance

- Put CLI changes in the relevant example, orchestration defaults in the
  client/server caller, and generic configuration semantics in `Config`.
- Preserve the distinction between CLI device defaults and launch-script device
  selection. Names alone do not establish which audio backend is running.
- Use the [hardware spec](hardware-control.md) for overlay work and the
  [control-plane spec](control-plane.md) for registration or administrative commands.
- `make debug` names `r2_2_wave`, while the checked-in example is `rt_2_wave`.
  Record this mismatch; this documentation pass does not fix build targets.

## Implementation map

| Task/behavior | Owner or starting surface |
| --- | --- |
| Dependencies/native build boundary | [Cargo.toml](../../Cargo.toml); [rust-toolchain.toml](../../rust-toolchain.toml) |
| Regression case validation | [runner package](../../tools/client-regression/runner), [runner contract](client-regression-runner.md) |
| Build/version generation | [build.rs](../../build.rs) `main`; [utils.rs](../../src/utils.rs) `get_git_hash` |
| Public exports/module discovery | [lib.rs](../../src/lib.rs), [common.rs](../../src/common.rs), [sound.rs](../../src/sound.rs), [server.rs](../../src/server.rs), [hw_control.rs](../../src/hw_control.rs); declaration surfaces, not implementation owners |
| Sound CLI/default devices | [rtjam_sound.rs](../../examples/rtjam_sound.rs) `Args`, `main` |
| Broadcast CLI | [rtjam_broadcast.rs](../../examples/rtjam_broadcast.rs) `main` |
| Caller-specific settings | [client.rs](../../src/sound/client.rs) `init_config`; [broadcast_server.rs](../../src/server/broadcast_server.rs) `run` |
| Generic configuration/file persistence | [config.rs](../../src/common/config.rs) `Config`, `MissingConfigError` |
| Shared thread-compatible errors | [box_error.rs](../../src/common/box_error.rs) `BoxError` |
| Build/install/release operations | [Makefile](../../Makefile); host-specific, not a portable deployment API |
| Sound launch/update/service | [jackrun.bash](../pi-scripts/jackrun.bash), [rtjam-jack.service](../pi-scripts/rtjam-jack.service) |
| Broadcast launch/update/service | [bcastrun.bash](../pi-scripts/bcastrun.bash), [rtjam-broadcast.service](../pi-scripts/rtjam-broadcast.service) |
| Static recording-serving example | [nginx.sites-enabled.default](../pi-scripts/nginx.sites-enabled.default); relationship to runtime catalog paths is not established |

## Validation surfaces

Tests are embedded in source files, with Rustdoc examples in some modules.
Choose the owning test module, not a broad suite by default.

| Area | Test starting point | Constraints |
| --- | --- | --- |
| Regression case schema and validation CLI | `cargo test --manifest-path tools/client-regression/runner/Cargo.toml` | Standalone package; validates descriptors only, no client execution or host setup |
| Settings/parser-only changes | `config_tests` in [config.rs](../../src/common/config.rs); `test_param_message` in [param_message.rs](../../src/sound/param_message.rs); `test_cmd_message` in [cmd_message.rs](../../src/server/cmd_message.rs) | Configuration tests use shared temporary-file state |
| Mixing/buffering | `test_jitter_buffer`, `test_mixer`, `test_fader`, `test_channel_map` in the [sound modules](../../src/sound) | These focused modules do not start audio devices |
| UDP/engine | `test_jam_socket`, `test_jam_engine` in the [sound modules](../../src/sound) | Bind local UDP ports; the socket sending test sends a network datagram |
| Room membership/tempo | `test_playerlist`, `test_metronome` in the [server modules](../../src/server) | Inspect exact tests before choosing selectors |
| Packet files/catalog | `stream_test` in [packet_stream.rs](../../src/common/packet_stream.rs); `recording_test` in [recording.rs](../../src/common/recording.rs) | Require named directories/files; catalog tests remove/recreate `test_catalog` |
| REST/WebSocket/hardware | `test_api`, `test_room`, `test_lights` in the [common](../../src/common) and [hardware](../../src/hw_control) modules | Some contact services or access GPIO; not uniformly hermetic |

For a buffering change, the source-inspected selector is
`cargo test --lib sound::jitter_buffer::test_jitter_buffer -- --test-threads=1`.
This command has not been executed; Cargo can still need native dependencies.
The existing `make test` serializes the full
suite but does not remove its filesystem, network, or hardware requirements.
No tracked documentation linter or CI workflow was found during this pass.

## Deeper analysis

[A01](../work-items/architecture/next-analysis.md#a01-build-configuration-and-launch) completes the
configuration/platform/launch matrix. [A15](../work-items/architecture/next-analysis.md#a15-runtime-packaging-and-distribution-direction)
compares future runtime packaging and distribution options; it is a discussion
task, not an accepted container decision.
[A13](../work-items/architecture/next-analysis.md#a13-validation-and-test-routing) verifies test prerequisites
and safe selectors. Do not mistake source inspection for execution evidence.

## Related docs

- [Client regression strategy](../work-items/testing/client-regression.md): proposed
  ALSA-only hermetic environment, external-behavior coverage, and detailed
  planning handoffs; distinct from the existing test inventory above.
- [Client build baseline](../work-items/archive/testing/client-build-baseline.md): T01 artifact
  provenance and offline build plan; the reference capture above implements
  part of it, not its full reproducibility or parity acceptance.
- [Client CLI/config/admin cases](../work-items/archive/testing/client-config-admin-cases.md):
  T03 behavior cases for the existing client entrypoint and administrative
  effects; plans only, not executed.
- [Sound client](sound-client.md) and [broadcast server](broadcast-server.md):
  runtime orchestration and thread ownership.
- [Hardware control](hardware-control.md): overlay generation and device naming.
- [Archived Pi setup guide](../work-items/archive/deployment/Pi%2064bit%20aarch64%20setup.md): historical
  installation guidance; package versions and support claims need verification.
