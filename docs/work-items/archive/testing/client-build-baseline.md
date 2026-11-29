# Client regression suite: reference artifacts and reproducible builds

## Purpose and scope

Define how to select, build, freeze, identify, and replay the reference and
candidate `rtjam_sound` executables for the
[client regression suite](../../testing/client-regression.md). This is a build-artifact
plan, not a recorded successful build. It covers the Linux/ALSA baseline first;
JACK runtime coverage and claims about other targets are explicitly out of
scope.

**Planning status:** complete for T01. The actual dependency lock, VM image,
reference executable, offline build, and candidate comparison remain
uncreated/unverified implementation prerequisites.

**Implementation update:** A reference executable, lock, vendored sources and
offline build evidence have since been captured; see
[reference client artifact](../../../architecture/runtime-and-development.md#reference-client-artifact).
The older status and blocker descriptions below record the planning snapshot;
they are not the current implementation status. A pinned build image and
candidate comparison remain unverified.

This plan defines a Linux executable build for behavior comparison, not the
production release package. Whether to test only the executable or also a
container image is an open decision tracked by
[A15](../../architecture/next-analysis.md#a15-runtime-packaging-and-distribution-direction);
do not treat the T01 build recipe as selecting native distribution.

## Source-backed constraints

- The reference source anchor is commit
  `d8c81d1d99d1fbc640a17083be01d3a322ea5757` (`origin/main` at the first-pass
  documentation commit). The `v2` documentation commit adds docs only; build
  the initial reference from this source commit so `VERGEN_GIT_SHA` identifies
  the same code baseline recorded by the architecture docs. Reconfirm the
  source tree at capture time.
- [Cargo.toml](../../../../Cargo.toml) has wildcard versions for `json`,
  `byteorder`, and `reqwest`, plus `pedal-board` from a moving Git `master`
  branch. The tracked [.gitignore](../../../../.gitignore) excludes `/Cargo.lock`.
  A source commit alone therefore does not identify the resolved Rust graph.
- [rust-toolchain.toml](../../../../rust-toolchain.toml) selects the floating
  `stable` channel; it does not identify an exact `rustc`/Cargo release.
- [build.rs](../../../../build.rs) runs `vergen(Config::default())`, and
  [utils.rs](../../../../src/utils.rs) reads the build-time `VERGEN_GIT_SHA`.
  [rtjam_sound](../../../../examples/rtjam_sound.rs) exposes that value through its
  `--version` option. Build identity is observable and must be checked, not
  normalized away.
- The package's dependencies include ALSA, JACK, OpenSSL, and `rppal`, without
  platform-specific dependency gates. The ALSA-only runtime test plan still
  needs native build/link inputs for the current package graph. JACK runtime
  need not be started.

## Build identity and artifact manifest

Create one immutable manifest alongside each reference/candidate executable.
Keep sensitive values out of the manifest; the isolated test network needs no
production credentials.

| Manifest field | Record and verify |
| --- | --- |
| `artifact_role` | `reference` or `candidate`; never overwrite the reference |
| `repository` | Canonical repository identity and source checkout provenance |
| `git_commit` | Full commit SHA; `git rev-parse HEAD` from the exact build checkout |
| `git_branch` | Informational branch name; commit SHA remains the source identity |
| `source_tree_digest` | Git tree object ID from `git rev-parse <commit>^{tree}` |
| `source_patch_digest` | `none` for a clean committed build; otherwise SHA-256 of the preserved binary patch plus a path/sha256 manifest for untracked build inputs |
| `dirty_state` | Full porcelain status at build time, with ignored/generated files reported separately |
| `toolchain` | Rust channel, exact `rustc -Vv`, exact `cargo -V`, host/target triple |
| `dependency_lock_digest` | SHA-256 of the frozen `Cargo.lock` used by the build |
| `dependency_sources` | Registry source bundle identity and exact `pedal-board` Git URL/revision |
| `native_environment` | Immutable Linux VM image digest and versions of compiler/linker, `pkg-config`, ALSA, JACK, OpenSSL headers/runtime libraries |
| `build_command` | Exact argument vector, profile, target, features, environment, and network mode |
| `build_metadata` | Observed `rtjam_sound --version` output and expected `VERGEN_GIT_SHA` |
| `binary_digest` | SHA-256 of the final executable, plus file format/architecture |
| `created_at` | UTC capture time, for provenance only; not a parity assertion |

Build artifacts from a clean immutable checkout of the recorded commit where
possible. Do not copy a source archive without `.git` into the build step:
`vergen` needs repository metadata to produce the build hash. Do not rely on
the embedded hash alone to identify source: an uncommitted patch may leave
`HEAD` unchanged. The tree and patch digests disambiguate such builds.

Prefer a final committed candidate build for parity decisions. During iterative
development, an uncommitted candidate may be evaluated only when its exact
patch and dirty status are preserved in the manifest; a shared commit hash does
not make it the reference artifact.

## Dependency and toolchain freeze

1. Reconfirm the reference commit and its source tree before resolving
   dependencies. Preserve the current source; do not modify
   `Cargo.toml`, `.gitignore`, or `rust-toolchain.toml` as part of this plan.
2. In an approved provisioning environment with controlled access to the
   dependency sources, run `cargo generate-lockfile` once using the intended
   toolchain. Preserve the resulting `Cargo.lock`, including the exact Git
   commit selected for `pedal-board`. Record the file digest.
   Review that resolution for buildability and source provenance; wildcard
   versions mean it is not automatically a previously known-good graph.
3. If an authoritative historical lockfile or already validated dependency
   graph is available later, compare it before adopting a newly resolved lock.
   If the current source cannot build with an approved resolution, record that
   as a baseline blocker and obtain a dependency decision; do not silently
   upgrade code or regenerate the reference after a candidate change.
4. Preserve all registry and Git dependency sources needed by that lock in an
   immutable vendor/source bundle or a private offline Cargo cache. Include
   Cargo source-replacement configuration with the bundle if vendored sources
   are used. Verify the isolated image can resolve all sources with external
   network disabled.
5. Pin the exact Rust/Cargo binaries, target standard library, C compiler,
   linker, `pkg-config`, and native development/runtime packages in the VM
   image. The `stable` channel label is not an adequate pin.
6. Preserve build-time Git metadata or document an explicit equivalent
   mechanism and prove that the emitted `VERGEN_GIT_SHA` matches the recorded
   source `HEAD`. Keep the same metadata rules for baseline and candidate.

Updating the lockfile/dependency policy in the product repository is a
separate approved change. A lock stored only in an artifact bundle can make
the test build reproducible but does not make ordinary repository builds
reproducible; report this distinction clearly.

For the planned artifact build, stage the frozen `Cargo.lock` at the package
root and verify its recorded digest before invoking Cargo. It is ignored by the
current `.gitignore`; keep the authoritative copy in the immutable artifact
bundle and use that exact copy for reference and candidate. The isolated build
image may use an external Cargo source cache or a separately stored vendor
bundle/config; record its identity and prevent Cargo from reaching the public
network.

## Native build image

Provision a digest-addressed Linux VM image with, at minimum:

- exact Rust/Cargo toolchain and target standard library;
- C compiler/linker, Git metadata, and `pkg-config`;
- ALSA, JACK, and OpenSSL development and runtime libraries required by the
  manifest and current lock;
- the frozen Rust registry/Git dependency sources and offline Cargo config;
- the virtual audio kernel/userspace and peer tools required by
  [the environment strategy](../../testing/client-regression.md#recommended-dedicated-environment).

Keep package-version inventory and image digest with the artifact. Package
names alone are insufficient to recreate a native ABI. Use the same image
digest for reference and candidate unless native environment itself is an
explicit matrix dimension. This is the build environment; record the
T02 [runtime test VM](client-test-runner.md) image and kernel separately, even
if implementation chooses to reuse one image for both roles.

The minimum native list above is source-derived, not a verified list of
successful distributions or package versions. The VM provisioning task must
prove that the package graph compiles and the executable links/starts under
offline conditions.

## Proposed build and identity procedure

Perform these commands only inside the dedicated image/checkout, after the
lock/source bundle is frozen. They are proposed procedures; none ran during
T01.

Use a clean checkout at the full reference commit for the reference artifact.
Use a separate checkout and artifact destination for each candidate. Stage the
same lockfile and dependency-source configuration in each checkout. Record
source and toolchain identity first:

```sh
git rev-parse HEAD
git status --porcelain=v1 --untracked-files=all
rustc -Vv
cargo -V
```

Build only the product client example, first optimized and then debug if the
declared matrix includes debug-profile behavior:

```sh
cargo build --offline --locked --package rtjam_rust --example rtjam_sound --release
cargo build --offline --locked --package rtjam_rust --example rtjam_sound
```

Run the release artifact's read-only identity command and hash the artifact:

```sh
./target/release/examples/rtjam_sound --version
sha256sum target/release/examples/rtjam_sound
```

For each build, require:

- `--offline --locked` succeeds without changing the frozen lock and without
  network access;
- the build checkout and dependency/native manifests are recorded;
- the embedded hash equals `git rev-parse HEAD` for that checkout, with any
  tool-specific discrepancy investigated rather than ignored;
- binary digest and architecture match the manifest;
- the reference's release/debug outputs are preserved read-only and candidate
  artifacts use separate paths.

If Git metadata is intentionally overridden for an uncommitted candidate,
record both the actual embedded value and override source. Do not weaken the
reference check to accommodate an untraceable build.

## Comparison policy

### Same-behavior refactor

Hold target triple, profile, Rust/Cargo versions, Cargo lock and Git dependency
revision, source mirror/vendor bundle, native VM image, features, build flags,
environment, and external stimuli constant. Compare reference and candidate
from fresh VM snapshots. The reference binary digest remains fixed throughout
the exercise.

Separate deterministic build identity from behavior identity:

- Source/commit/tree/patch/build hash/binary digest must match each artifact's
  own manifest.
- Hashes and binary digests between reference and candidate are expected to
  differ when source changes.
- Their externally observed behavior is compared using the suite's independent
  request/packet/audio/file/process oracles. Never canonicalize away a changed
  protocol field or audio path because a binary hash changed.

### Build-matrix expansion

Start with Linux/ALSA release as the required reference/candidate gate. Add
debug only for profile-sensitive behavior or an agreed required artifact.
ARM64 is a separate build matrix row: specify compiler/target linker, libc and
native library images, ALSA loopback availability, emulator versus native
execution, and capture portability before claiming parity. A cross-compiled
binary that cannot execute in its declared environment is not a functional
parity result.

Likewise, upgrading Rust, a registry dependency, the `pedal-board` Git revision,
or native libraries is a separate comparison dimension. First characterize the
dependency update against the frozen baseline; do not combine it silently with
a source refactor.

## Implementation acceptance checklist

- [ ] Full reference commit and clean/source-patch state captured.
- [ ] Baseline and candidate manifests follow the schema and reference source is immutable.
- [ ] Exact Rust/Cargo versions and native VM image digest are recorded.
- [ ] Frozen lock identifies all registry packages and the precise `pedal-board` revision.
- [ ] Offline source bundle/cache and Cargo source configuration are versioned and digest-checked.
- [ ] Release build command works offline with `--locked`; debug is built if required by the matrix.
- [ ] `VERGEN_GIT_SHA`, CLI `--version`, source identity, binary architecture, and digests are cross-checked.
- [ ] Reference is replayed unchanged in the test harness before candidate comparison.
- [ ] Dependency/toolchain/target upgrades are labeled as separate matrix rows with separately captured baselines.
- [ ] Actual build failures, unavailable native prerequisites, and parity limitations remain visible; no build is claimed from this plan alone.

## Known blockers and decisions

| Item | Status | Needed before |
| --- | --- | --- |
| Rust/Cargo/toolchain availability on authoring host | Not available in the observed workspace PATH | Any local compile check |
| Current resolved dependency graph and historical successful lock | No tracked `Cargo.lock`; exact prior graph not established | Reference build capture |
| `pedal-board` resolved commit and source bundle | Moving branch in manifest; revision not frozen | Offline build and signal comparison |
| Native package versions/image digest | Not provisioned or verified | Native build acceptance |
| `vergen` behavior under clean checkout and candidate patch | Build script uses default config; actual environment output not executed | Embedded hash acceptance |
| `snd-aloop` and 2-cable virtual PCM feasibility | Not installed/tested in dedicated VM | ALSA end-to-end gate |
| ARM64 target scope | Not selected for initial ALSA baseline | Cross-target claim |

## Related docs

- [Suite architecture](../../testing/client-regression.md): environment, parity rules, and
  build-input requirements.
- [Coverage map](../../testing/client-regression-coverage.md): C02 identity/startup cases.
- [Planning tasks](client-regression-planning.md): T01 provenance handoff.
- [Implementation plan](../../testing/client-suite-implementation.md): integrated suite
  sequence and artifact gate.
- [Runner design](client-test-runner.md): T02 runtime isolation and per-case
  execution environment.
- [Runtime and development](../../../architecture/runtime-and-development.md):
  Cargo target ownership, native dependency boundary, and current build claims.
