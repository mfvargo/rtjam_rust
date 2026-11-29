# Client regression suite: simulated Pi and OS boundaries

## Purpose and status

Specify coverage C11 and the OS-control prerequisites used by C12. The plan
separates the real non-Pi client path from hardware-present component tests.
The hardware-present plan preserves the status-light, scan, ADC, pot, codec
decision, and command-routing logic while simulating only GPIO/I2C operations.

**Planning status:** complete for T09. No Pi image, GPIO/I2C simulator, fake
backend, or client case has been run. Current behavior below is source-derived;
register decisions and externally observed outcomes still require an
independently recorded reference or simulated-I/O journal.

ALSA virtual devices do not exercise direct `rppal` GPIO and I2C calls. The
functional suite uses ALSA for audio, has a no-hardware process tier, and must
separately fake or emulate these non-ALSA boundaries. Do not access physical
pins, codec registers, ADC devices, or host files in this work.

## Boundaries and dependencies

- T09 owns C11 no-hardware and simulated-hardware coverage, the lowest
  practical hardware-I/O boundary, scan-mode/ADC/pot/light decisions, and the
  proof that test support does not change production defaults.
- T02 owns the disposable VM, unprivileged process scope, environment and
  filesystem isolation, synthetic MAC, and evidence journal. T01 supplies the
  reference artifact and exact dependency/build provenance. T03 owns file,
  subprocess, update, and shutdown fixtures; T04 delivers real commands and
  captures status; T05 owns command/status schemas; T07 supplies ALSA startup
  for full-client cases.
- Keep the client command parser, `JamEngine` routing, hardware-message
  construction, `StatusLight` policy, `CodecControl` register/scan logic,
  `AdcValue`, and `PotValue` real in the simulated-hardware component path.
  Fake raw GPIO/I2C calls, not the algorithms that decide them.
- No-hardware process cases run the unmodified artifact in a non-Pi VM and
  assert its real GPIO-probe failure path. Simulated-hardware component cases
  are instrumented; they do not prove that an unchanged binary can run against
  physical Pi equipment.
- Tests use local peers and synthetic identity only. Never invoke real
  shutdown, updater, reboot, device-tree, overlay-installation, or hardware
  diagnostic examples.

## Source-backed current behavior

### Hardware availability and startup

`client::init_hardware_control` calls `has_lights()`, which calls
`rppal::gpio::Gpio::new()`. If that probe fails, the client gets no hardware
message sender and starts no hardware worker. The engine's `InputGain` and
`HeadphoneGain` commands then do nothing. ALSA startup remains independent.
The client still performs its fixed one-second pre-audio sleep after the
hardware initialization call; use observable readiness, not that sleep, as
proof that a worker or codec initialized.

If the GPIO probe succeeds, the client creates a channel and spawns
`hw_control_thread` using `ScanMode::new(in_dev)`. The worker first constructs
three status lights; a GPIO pin/open error returns from the worker. It then
attempts `CodecControl::new`. Codec initialization failure is logged and the
worker continues with no codec. The client discards the worker's result, so a
failed worker is not necessarily a client-process failure.

`CodecControl::new` opens I2C, resets GPIO 17, waits 200 ms high and 200 ms
after driving it low, then writes initialization values to codec address
`0x18` across pages 0 and 1. The ADC scan uses address `0x29`. These waits and
register operations are current implementation behavior, not proof of a
particular physical codec's electrical timing.

### Scan selection, remote gain, and physical control

`ScanMode::new` performs case-sensitive substring checks, in this order:

| Input device string contains | Mode | Current scan behavior |
| --- | --- | --- |
| `SigmaI2S` | `AllPots` | Read ADCs and update input-one, input-two, and headphone gain. |
| `3knob` | `AllPots` | Same as above. |
| `1knob` | `Headphone` | Read ADCs and update headphone gain only. |
| None of the above | `NoScan` | `update_volumes` returns without ADC reads or pot updates. |

`NoScan` does not prevent codec construction or remote gain commands. The
worker polls one queued `HardwareMessage`, applies it, calls
`update_volumes(scan_mode)`, then sleeps 5 ms. Thus a scanned physical value
may write after a remote gain update in the same worker iteration or a later
poll; the code does not define a lasting precedence rule. `Headphone` mode
still performs the ADC scan, but only applies the headphone control.

The engine turns `InputGain` into a `GainMessage` for input index 0 or 1 and
uses `-1.0` for the other unchanged inputs/headphone. `HeadphoneGain` uses
`-1.0` for both inputs. If no hardware sender exists, both commands are
no-ops. The worker applies only gain values in inclusive range 0..1; negative
sentinels and out-of-range values are ignored.

### ADC, pot, and codec decisions

`adc_scan_inputs` selects address `0x29`, writes `[0xf0]`, waits 10
microseconds, then reads four two-byte values. It decodes the ADC channel from
bits 4..5 of the first byte and the 12-bit value from its low nibble plus the
second byte. `AdcValue` divides by 4096 and passes the normalized value through
the dependency's `SmoothingFilter`; the fourth channel is documented as
unconnected noise. Exact filter response needs the T01-pinned `pedal-board`
source.

Three `PotValue`s are initialized to 0 with range 0..1 and step 0.02. A new
value is clamped; it is considered changed only when the absolute difference
from the previous value is strictly greater than 0.02. The codec writes only
when the pot reports a change.

| Control | Codec target | Source-derived value decision |
| --- | --- | --- |
| Input one | Address `0x18`, register 15 | `(normalized * 255 / 5).clamp(0, 255) as u8` |
| Input two | Address `0x18`, register 16 | `(normalized * 255 / 4).clamp(0, 255) as u8` |
| Headphone | Address `0x18`, registers 47 and 64 | `255 - (normalized * 255 / 2).clamp(0, 255) as u8`, then OR with `0x80`; same value is written to both registers. |

These are source-derived register-byte formulas, not acoustic gain assertions.
The component fake should record address selection, write/read bytes, order,
and failures; do not infer physical dB or sound quality from register values.

### Lights and messages

The three `StatusLight` instances map to `(red, green)` pins `(6,5)`, `(8,7)`,
and `(23,24)` for input one, input two, and status. `Black` drives both low,
`Green` red-low/green-high, `Orange` both high, and `Red` red-high/green-low.
`power()` selects color using strict thresholds:

| Input power | Color |
| --- | --- |
| `< -59.9` | Black |
| `>= -59.9` and `< -35.5` | Green |
| `>= -35.5` and `< -20.0` | Orange |
| `>= -20.0` | Red |

`set(color, blink)` toggles its internal light state only when called with
`blink=true` and the one-second `MicroTimer` has expired; when the state is
off, the selected color is replaced by Black. It is not a free-running
background blink thread. The engine sends periodic `LightMessage`s with
post-effect room meters, Green status, and a blink flag based on UDP room
connection state. The worker consumes messages and calls the three light
operations; exact message cadence belongs to T05/T10 timing plans.

## Test-boundary design

### Unmodified no-hardware path

First run the unmodified client in T02's non-Pi VM with no GPIO/I2C devices
exposed. The actual `Gpio::new()` probe should fail closed and produce no
hardware worker. No `rppal` call may reach a host device. Use a disposable
filesystem/network/process environment, local T04 peers, and a T07 virtual
ALSA pair for audio-ready cases. Assert process/service/audio behavior only at
the surfaces each case actually exercises. A command no-op is not evidence
that a hardware-present branch works.

The VM must not inherit host `/dev/gpiochip*`, `/dev/i2c-*`, device-tree,
overlay, shutdown, or updater access. Record attempted device opens if the
supervisor supports it; otherwise omit those devices so any accidental access
fails inside the guest. Keep the synthetic MAC stable and verify the identity
sent to T04's local registration peer against the guest manifest.

### Simulated hardware-present path

Before adding an application seam, perform a guest-only feasibility check for
kernel GPIO/I2C emulation (for example GPIO simulator and an I2C stub). Confirm
that `rppal` can discover the simulated GPIO controller on the selected guest
architecture, that the required lines and I2C bus are private to the VM, and
that read/write effects can be observed deterministically. This path is
preferred if it exercises the existing raw `rppal` calls; it is not assumed to
work on a generic x86 Linux image.

If kernel emulation cannot exercise the path, the smallest proposed product
seam is a private raw-I/O adapter around:

- GPIO probe, pin acquisition, output mode, and high/low writes;
- I2C open, slave-address selection, byte writes, and reads.

The real adapter must remain the production default. Inject the fake only into
component tests. Keep `StatusLight`, `CodecControl`, `ScanMode`, ADC/pot
processing, hardware-message routing, and worker ordering unchanged and real.
Do not replace the worker with a fake that simply reports the expected final
gain or color. Do not add a clock seam unless measured blink behavior cannot be
tested with bounded VM time.

Any seam is a separate implementation proposal, not approved by this plan.
Before accepting it, compare the pre-seam reference artifact with the
post-seam candidate on the unchanged no-hardware client path, and prove that
the production adapter still performs the same GPIO/I2C request sequence
where an appropriate isolated real/simulated backend is available. If neither
kernel emulation nor a safe raw adapter seam can be made trustworthy, retain
hardware-present cases as blocked rather than mocking the algorithm.

## Case index

R1 denotes focused logic/component observation; R2 denotes the unmodified
client with local peers; R3 adds the T07 ALSA path when audio activity is
relevant. Hardware-present R1 cases use a kernel simulator or the reviewed
raw-I/O fake, never physical hardware. Outcomes are source-inferred until
reference/component execution.

| Case ID | Tier / priority | Stimulus and required observation |
| --- | --- | --- |
| C11-EMU-01 | R1, P0 | In the dedicated guest, test whether GPIO/I2C kernel emulation is discoverable by the installed `rppal` and exposes private, journaled devices. Record supported pins, I2C address behavior, architecture, and limitations. If unavailable, report the exact missing capability and route to the raw-I/O seam decision; do not install/load modules on a shared host. |
| C11-NOHW-01 | R2, P0 | Run the unmodified client without GPIO/I2C devices, deliver `InputGain` and `HeadphoneGain` through T04, and observe registration/process/audio continuity plus absence of hardware side effects. Confirm that no hardware worker/codec action is claimed; run an R3 variant only with T07 PCM ready. |
| C11-SCAN-01 | R1, P0 | Exercise `ScanMode::new` with exact/substrings, case changes, unrelated names, and a string containing multiple markers. Verify the source's case-sensitive matching and branch order (`SigmaI2S`, `3knob`, `1knob`, otherwise `NoScan`). |
| C11-INIT-01 | R1, P1 | With a simulated raw-I/O backend, construct the worker/codec path and journal GPIO17 reset high/low, wait ordering, I2C address selection, page/register initialization writes, and three light pin acquisitions. Compare to a separately transcribed source-backed fixture; no real codec is touched. |
| C11-INIT-FAIL-01 | R1/R2, P1 | Separate GPIO-probe failure, light-pin acquisition failure after a successful probe, I2C open failure, and codec register-write failure. Observe whether no worker starts, worker returns, or worker continues without codec; record client liveness and logs without expecting startup synchronization that the code does not provide. |
| C11-ADC-01 | R1, P1 | Script ADC response bytes in varying channel order and at 0, near-full-scale, and boundary values. Verify `[0xf0]` start write to `0x29`, four reads, channel-bit extraction, 12-bit reconstruction, `/4096` normalization, and dependency-filter output from the pinned revision. |
| C11-POT-01 | R1, P0 | Feed values below, exactly at, and just above the 0.02 change threshold plus below/above 0..1. Verify clamp and strict `>` update decision; compare register writes only when changed. Include initial-value behavior and independent expectations for the three source formulas. |
| C11-GAIN-CMD-01 | R1/R2, P0 | Deliver `InputGain` for indices 0/1 and `HeadphoneGain`; inspect the actual `HardwareMessage`/fake-I/O effects and unchanged-field sentinels. Verify invalid input index creates no changed gain, and no-hardware path remains a no-op. T04 owns wire injection. |
| C11-GAIN-RANGE-01 | R1, P1 | Send gain values at 0, 1, just outside each bound, and the `-1` sentinel. Verify worker accepts only inclusive 0..1 and ignores others. Record I2C writes/register values and prove a no-op input does not accidentally overwrite another channel. |
| C11-POTS-SCAN-01 | R1, P1 | Run `AllPots`, `Headphone`, and `NoScan` against scripted ADC results. Verify scan count and which gain registers can change: AllPots updates all three, Headphone scans but updates headphone only, NoScan performs no scan/update. Codec initialization remains separate from scan mode. |
| C11-PHYS-REMOTE-01 | R1, P2 | In `AllPots`/`Headphone` modes, schedule a remote gain message adjacent to a scripted ADC change. Record exact message/poll/scan/register-write order and final value. Characterize physical scan overwrite behavior; do not assert undocumented remote-wins or physical-wins precedence. |
| C11-LIGHT-MAP-01 | R1, P0 | Send each `Color` to each `StatusFunction` through the real `StatusLight` logic and fake pins. Assert pin mapping and red/green output truth table, including Black/off. |
| C11-LIGHT-POWER-01 | R1, P0 | Apply values immediately below, exactly at, and above -59.9, -35.5, and -20.0. Assert exact strict-threshold color choice and emitted pin states. Use source-level numeric fixtures; no meter interpretation is inferred. |
| C11-LIGHT-BLINK-01 | R1, P2 | Send blink-on messages before and after the one-second timer boundary, with color updates. Record transitions and timer-driven state only when `set` is called; use bounded real VM time unless a reviewed clock seam is required. |
| C11-WORKER-FAIL-01 | R1, P1 | Inject I2C read/write errors during command application and ADC scan. Record errors that propagate out of the worker versus `update_volumes` errors that are logged and retried on later loops; verify no harness-success fallback or uncontrolled loop escape. |
| C12-IDENTITY-01 | R2, P1 | In the isolated VM, verify client registration identity matches the synthetic guest MAC selected by T02 and is not overridden by settings. Preserve raw request evidence. T03/T04 own the request oracle; this case does not mock MAC selection. |
| C12-OS-SAFE-01 | R2, P1 | Reuse T03's fixture-only PATH/filesystem/admin cases and prove no updater, shutdown, reboot, overlay, or host tool can execute or escape the VM. T09 adds no duplicate command assertions or real OS side effects. |

## Comparison, cleanup, and failure classification

For raw fake I/O, compare ordered operation records (GPIO line/direction/
level, I2C address, bytes, reads, result/error) to independently authored
expected traces. Ignore only non-contractual timestamps; preserve operation
order, byte values, device identity, and error behavior. ADC filter assertions
must use the exact T01-pinned dependency and an independently captured
response; do not invent its smoothing curve.

For no-hardware process comparisons, use the same T01 artifact identity,
synthetic MAC, T02 guest image, local peers, ALSA configuration, and command
sequence. Compare request identity, process status/liveness, local peer and
audio observations as applicable. Never compare a no-hardware run as proof of
GPIO/I2C behavior.

Every injected failure runs in a fresh supervised case. Stop/reap client,
worker harness, and fake bus; prove no guest-owned device handles or processes
remain; preserve the I/O journal and process/log status before resetting the
overlay. Cases requiring missing kernel emulation/seam, unavailable
`rppal`-compatible guest, or T07 audio are explicitly `blocked`. A fake
journal/fixture failure is `harness_error`; stable source/reference divergence
is `behavior_mismatch`; inconsistent unchanged reference behavior is
`reference_instability`.

## Implementation work breakdown

The [T11 implementation plan](../../testing/client-suite-implementation.md) consolidates
these proposed paths; they do not exist yet.

| Work item | Proposed path | Dependencies | Acceptance |
| --- | --- | --- | --- |
| T09-I1: no-hardware process cases | `tools/client-regression/cases/pi_os/no_hardware/` | T01 artifact; T02 VM; T04 peers; T07 for audio variant | Unmodified client runs with no host hardware devices, processes commands safely, and shows no hardware-present claim or escaped device/file/process effect. |
| T09-I2: emulator feasibility | `tools/client-regression/pi_os/emulator_probe/` | T02 guest image and permissions | Documents whether `rppal` can use guest GPIO/I2C simulators and captures a harmless observed line/I2C transaction; otherwise records exact blocker and seam requirement. |
| T09-I3: raw-I/O backend decision | `src/hw_control/` proposed private adapter plus `tools/client-regression/cases/pi_os/` | T09-I2; explicit product-owner approval if code seam needed | Either keep original calls and use a proven kernel simulator, or isolate only low-level raw calls with production-real defaults. Must not move/mask command, scan, register, ADC, pot, or light behavior. |
| T09-I4: hardware decision cases | `tools/client-regression/cases/pi_os/codec_lights/` | T09-I2 or approved T09-I3; T01 dependency revision | Captures initialization, ADC, pot, register mapping, scan modes, gain messages, light thresholds/blink, and failures with ordered raw-I/O journals. |
| T09-I5: seam/default parity proof | `tools/client-regression/cases/pi_os/default_parity/` | T01 pre-seam reference; T02; approved raw-I/O backend | Re-runs the unchanged non-Pi process slice before/after seam extraction and verifies production mode uses real `rppal`; no regression in default startup, ALSA, identity, or messages. |
| T09-I6: T03/T11 OS integration | T03-owned safe fixtures and [T11 implementation plan](../../testing/client-suite-implementation.md) | T03 handoff; T09 identity/environment report; T01-T10 integration | Reuses allowlisted process/file fixtures and synthetic identity; final C11/C12 owner map has no duplicate or unsafe host operation. |

## Open evidence and limits

- `rppal` support for kernel GPIO simulation on the chosen guest architecture,
  and `i2c-stub` compatibility with its direct bus operations, are unknown and
  require the bounded T09-I2 VM experiment.
- Exact ADC smoothing requires the pinned `pedal-board` source; exact intended
  hardware register/electrical meaning is not established by code comments or
  captured register writes.
- `has_lights` tests GPIO availability, not board/codec identity. A successful
  probe does not establish that pin layout or codec is correct for a device.
- Codec initialization is asynchronous relative to client startup; fixed
  sleeps and thread creation are not completion signals.
- Non-Pi ALSA runs validate only the no-hardware branch. No case claims
  physical GPIO, I2C, ADC accuracy, analog gain, Pi overlay correctness, or
  electrical behavior.
- T03 owns safe admin fixtures, T05 command fields, and T07 ALSA. T11 parent
  index/integration changes are complete. No product seam is authorized by
  this planning handoff.

## Implementation map

| Behavior | Primary source |
| --- | --- |
| GPIO availability and client hardware-thread gate | [client](../../../../src/sound/client.rs) `init_hardware_control`; [status light](../../../../src/hw_control/status_light.rs) `has_lights` |
| Engine commands and light-message production | [JamEngine](../../../../src/sound/jam_engine.rs) `InputGain`, `HeadphoneGain`, `send_status`, `process_param_command` |
| Worker, message handling, and scan loop | [hardware worker](../../../../src/hw_control/hw_control_thread.rs) `hw_control_thread` |
| Pin mapping, colors, blink, and power thresholds | [StatusLight](../../../../src/hw_control/status_light.rs) `StatusLight::new`, `set`, `power`, `HardwareMessage` |
| Device-name scan selection, I2C reset/register/ADC/gain operations | [CodecControl](../../../../src/hw_control/codec_control.rs) `ScanMode::new`, `CodecControl::new`, `update_volumes`, `adc_scan_inputs`, `update_input_one_gain`, `update_input_two_gain`, `update_headphone_gain` |
| ADC normalization/filter and pot thresholds | [AdcValue](../../../../src/hw_control/adc_value.rs) `set_value`; [PotValue](../../../../src/hw_control/pot_value.rs) `set_value`, `get_norm_value` |
| OS MAC identity and fixture-owned commands | [MAC helper](../../../../src/utils.rs) `get_my_mac_address`; [T03 cases](client-config-admin-cases.md) |
| Hardware installation boundary, not a test oracle | [Hardware architecture](../../../architecture/hardware-control.md); overlay build files are not changed by this plan |

## Related docs

- [Suite architecture](../../testing/client-regression.md): fake boundaries and isolation.
- [Coverage map](../../testing/client-regression-coverage.md): C11 and C12 ownership.
- [Planning tasks](client-regression-planning.md): T09 scope.
- [Implementation plan](../../testing/client-suite-implementation.md): integrated C11/C12
  ownership and seam-approval requirements.
- [Hardware control](../../../architecture/hardware-control.md): source map and
  current GPIO/I2C ownership.
- [CLI/config/admin cases](client-config-admin-cases.md): safe process, file,
  and synthetic-identity controls.
- [Command/status cases](client-command-status-cases.md): hardware command
  IDs and client-visible status routes.
- [ALSA cases](client-alsa-cases.md): distinct audio-device simulation path;
  it does not simulate GPIO or I2C.
