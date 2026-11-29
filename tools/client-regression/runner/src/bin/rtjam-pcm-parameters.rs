use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use serde_json::json;
use std::env;
use std::process::ExitCode;

struct Endpoint<'a> {
    role: &'a str,
    device: &'a str,
    direction: Direction,
    access: Access,
    buffer: i64,
}

macro_rules! stage {
    ($endpoint:expr, $operation:expr, $result:expr) => {
        $result.map_err(|error| {
            format!(
                "{} ({}): {}: {}",
                $endpoint.role, $endpoint.device, $operation, error
            )
        })?
    };
}

fn configure(endpoint: &Endpoint<'_>, near: bool) -> Result<PCM, String> {
    let pcm = stage!(
        endpoint,
        "open",
        PCM::new(endpoint.device, endpoint.direction, near)
    );
    {
        let hw = stage!(endpoint, "hw_params_any", HwParams::any(&pcm));
        stage!(endpoint, "set_channels", hw.set_channels(2));
        if near {
            stage!(
                endpoint,
                "set_rate_near",
                hw.set_rate_near(48_000, ValueOr::Nearest)
            );
        } else {
            stage!(endpoint, "set_rate", hw.set_rate(48_000, ValueOr::Nearest));
        }
        stage!(endpoint, "set_format", hw.set_format(Format::s16()));
        stage!(endpoint, "set_access", hw.set_access(endpoint.access));
        stage!(
            endpoint,
            "set_buffer_size",
            hw.set_buffer_size(endpoint.buffer)
        );
        if near {
            stage!(
                endpoint,
                "set_period_size_near",
                hw.set_period_size_near(128, ValueOr::Nearest)
            );
        } else {
            stage!(
                endpoint,
                "set_period_size",
                hw.set_period_size(128, ValueOr::Nearest)
            );
        }
        stage!(endpoint, "install_hw_params", pcm.hw_params(&hw));
    }
    {
        let hw = stage!(endpoint, "current_hw_params", pcm.hw_params_current());
        let sw = stage!(endpoint, "current_sw_params", pcm.sw_params_current());
        let buffer = stage!(endpoint, "get_buffer_size", hw.get_buffer_size());
        let period = stage!(endpoint, "get_period_size", hw.get_period_size());
        if endpoint.access == Access::MMapInterleaved {
            if buffer < period {
                return Err(format!("{}: buffer is smaller than period", endpoint.role));
            }
            stage!(
                endpoint,
                "set_start_threshold",
                sw.set_start_threshold(buffer - period)
            );
            stage!(endpoint, "set_avail_min", sw.set_avail_min(period));
            stage!(endpoint, "install_sw_params", pcm.sw_params(&sw));
        }
        let sw = stage!(endpoint, "current_sw_params", pcm.sw_params_current());
        println!(
            "{}",
            json!({
                "role": endpoint.role,
                "device": endpoint.device,
                "setter_mode": if near { "near" } else { "exact" },
                "nonblocking_open": near,
                "requested": {
                    "rate": 48000, "period": 128, "buffer": endpoint.buffer,
                    "channels": 2, "format": format!("{:?}", Format::s16()),
                    "access": format!("{:?}", endpoint.access)
                },
                "actual": {
                    "rate": stage!(endpoint, "get_rate", hw.get_rate()),
                    "period": period, "buffer": buffer,
                    "channels": stage!(endpoint, "get_channels", hw.get_channels()),
                    "format": format!("{:?}", stage!(endpoint, "get_format", hw.get_format())),
                    "access": format!("{:?}", stage!(endpoint, "get_access", hw.get_access())),
                    "start_threshold": stage!(endpoint, "get_start_threshold", sw.get_start_threshold()),
                    "avail_min": stage!(endpoint, "get_avail_min", sw.get_avail_min())
                }
            })
        );
    }
    Ok(pcm)
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.len() != 5 || !matches!(args[0].as_str(), "near" | "exact") {
        return Err(
            "usage: rtjam-pcm-parameters near|exact FEEDER CLIENT_CAPTURE CLIENT_PLAYBACK RECORDER"
                .to_owned(),
        );
    }
    if args[1..]
        != [
            "hw:Loopback,0,0",
            "hw:Loopback,1,0",
            "hw:Loopback,1,1",
            "hw:Loopback,0,1",
        ]
    {
        return Err("only the declared test-only Loopback endpoints are permitted".to_owned());
    }
    let near = args[0] == "near";
    let endpoints = [
        Endpoint {
            role: "feeder",
            device: &args[1],
            direction: Direction::Playback,
            access: Access::RWInterleaved,
            buffer: 512,
        },
        Endpoint {
            role: "client_capture",
            device: &args[2],
            direction: Direction::Capture,
            access: Access::RWInterleaved,
            buffer: 256,
        },
        Endpoint {
            role: "client_playback",
            device: &args[3],
            direction: Direction::Playback,
            access: Access::MMapInterleaved,
            buffer: 512,
        },
        Endpoint {
            role: "recorder",
            device: &args[4],
            direction: Direction::Capture,
            access: Access::RWInterleaved,
            buffer: 256,
        },
    ];
    let mut handles = Vec::new();
    for endpoint in &endpoints {
        handles.push(configure(endpoint, near)?);
    }
    drop(handles);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
