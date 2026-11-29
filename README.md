# RTJam

Real Time Music Jam is a Rust project for two-channel audio collaboration
over UDP. This repository contains the audio client, broadcast server,
recording/playback tools, and Raspberry Pi hardware-control code. The web UI
and service are maintained separately.

For code ownership, task routing, and current architecture, start with the
[agent router](docs/agent-start-here.md). For prerequisites, build targets,
configuration, and safe validation commands, see
[runtime and development](docs/architecture/runtime-and-development.md).

The source includes both JACK and ALSA client backends. Platform support,
installation requirements, and latency are not guaranteed by the presence of
those code paths; consult the runtime and backend documentation and validate on
the target hardware.

The [Pi setup guide](<docs/work-items/archive/deployment/Pi 64bit aarch64 setup.md>)
is archived historical material, not current installation guidance. Recording
and playback code also exists; its behavior and limitations are documented in
[recording and playback](docs/architecture/recording-and-playback.md).

![RTJam system architecture](docs/system_diagram.png)
