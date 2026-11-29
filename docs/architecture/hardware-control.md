# Hardware control

## Purpose and scope

Cover optional Pi GPIO status lights, codec control, knobs/ADC, and the
checked-in I2S overlay build boundary. Audio PCM/JACK handling lives in the
sound-client spec. Register tables and hardware compatibility are not yet a
fully validated hardware specification.

## Architecture and ownership

Client startup calls `has_lights`, which probes GPIO availability. If it
succeeds, the client starts a hardware worker and supplies its sender to the
engine. GPIO availability is the observed gate, not identification of a
specific carrier/codec board.

The hardware worker owns three `StatusLight` objects and an optional
`CodecControl`. The codec owns I2C access, three `PotValue` controls, and four
`AdcValue` channels. Engine messages request light/gain changes; knob scanning
can also change codec gains.

Device-tree sources configure kernel sound-card/I2S wiring. They do not
replace the Rust codec initialization/register writes.

## Important flows and contracts

### Initialization and control

The worker constructs lights, attempts codec initialization, and continues
without a codec if that attempt fails. `CodecControl::new` resets GPIO 17,
waits, and writes codec pages/registers including filter configuration.
The coordinator's fixed pre-audio sleep is not explicit completion signaling.

`HardwareMessage` carries light levels/color/blink or three gain values.
The worker only applies requested gains in 0..1; the engine uses negative
sentinels for unchanged controls. These normalized hardware gains are different
from mixer dB/linear units.

`ScanMode::new` chooses all pots for names containing `SigmaI2S` or `3knob`,
headphone-only for `1knob`, and no scanning otherwise. NoScan does not mean no
codec initialization or no remote gain commands.

The worker polls messages and scans controls on a loop with a 5 ms sleep,
plus I/O and initialization delays. ADC reads select channel IDs and normalize/
smooth values; pot updates clamp and require a change greater than their step.
Remote versus physical-control precedence follows those call paths, not a
documented arbitration policy.

### Lights and overlays

`StatusLight` maps the three functions to GPIO pairs and applies color,
power-threshold, and timed-blink behavior. Engine light messages use
post-effect room meters; the field name alone does not establish a raw-input meter.

The overlay Makefile substitutes driver name and clock configuration into
`source_file.dts`, then builds Pi 4/5 variants with zero/one/three-knob names.
Those names affect scan-mode selection. Other checked-in Sigma overlay sources
also exist; which variant is deployed on a given device is not established.

The setup prose uses differing boot-path conventions. Treat it as installation
history, not verified guidance for every Pi OS image.

## Change guidance

- Put pin/color behavior in `StatusLight`, register/gain/scan behavior in
  `CodecControl`, ADC smoothing in `AdcValue`, and update thresholds in `PotValue`.
- Preserve device-name-to-scan-mode coupling when changing overlay names.
- Do not treat successful GPIO probing as successful codec initialization or
  a promise that hardware gain controls are operational.
- Keep hardware writes out of documentation validation. The `hw_test` example
  drives real lights/gains indefinitely; the RTC example writes device time.
- Scope kernel/OS installation changes separately from application code.

## Implementation map

| Task/behavior | Primary owner or starting surface |
| --- | --- |
| Hardware gate/thread/channel construction | [client.rs](../../src/sound/client.rs) `init_hardware_control` |
| Worker initialization/polling/gain dispatch | [hw_control_thread.rs](../../src/hw_control/hw_control_thread.rs) `hw_control_thread` |
| GPIO capability/pins/colors/blink/power | [status_light.rs](../../src/hw_control/status_light.rs) `has_lights`, `StatusLight`, `HardwareMessage`, `StatusFunction`, `Color` |
| Scan-mode/device-name selection | [codec_control.rs](../../src/hw_control/codec_control.rs) `ScanMode::new` |
| Codec reset/register/gain/ADC reads | [codec_control.rs](../../src/hw_control/codec_control.rs) `CodecControl`, `update_volumes`, `adc_scan_inputs` |
| ADC normalization/smoothing | [adc_value.rs](../../src/hw_control/adc_value.rs) `AdcValue` |
| Pot clamping/change threshold | [pot_value.rs](../../src/hw_control/pot_value.rs) `PotValue` |
| Engine light/gain producer | [jam_engine.rs](../../src/sound/jam_engine.rs) `send_status`, `process_param_command` |
| Generated overlay source and build naming | [source_file.dts](../RPi_Sigma_I2S_Codec_Files/source_file.dts), [overlay Makefile](../RPi_Sigma_I2S_Codec_Files/Makefile) |
| Other checked-in overlay definitions | [sigma-i2s-codec.dts](../RPi_Sigma_I2S_Codec_Files/sigma-i2s-codec.dts), [Pi 4 definition](../RPi_Sigma_I2S_Codec_Files/sigma-i2s-codec_RPi4.dts), [Pi 5 definition](../RPi_Sigma_I2S_Codec_Files/sigma-i2s-codec_RPi5.dts); deployment choice unverified |
| Hardware bring-up guides | [Driver Setup.txt](../RPi_Sigma_I2S_Codec_Files/Driver%20Setup.txt), [standalone unit setup](../RPi_Sigma_I2S_Codec_Files/setup-standalon-unit.md) |
| Diagnostics, not product runtime owners | [hw_test.rs](../../examples/hw_test.rs), [i2c_ds3231.rs](../../examples/i2c_ds3231.rs) |

## Deeper analysis

[A12](../work-items/architecture/next-analysis.md#a12-hardware-controls-and-overlay-contracts) completes
the pin/register/control/device-name matrices and reconciles guide variants.
[A02](../work-items/architecture/next-analysis.md#a02-client-lifecycle-and-audio-backends) owns audio-startup
coordination; [A01](../work-items/architecture/next-analysis.md#a01-build-configuration-and-launch) owns
application deployment.

## Related docs

- [Sound client](sound-client.md): hardware initialization timing and audio backends.
- [Control plane](control-plane.md): external commands before hardware dispatch.
- [Runtime and development](runtime-and-development.md): Pi services and build boundary.
