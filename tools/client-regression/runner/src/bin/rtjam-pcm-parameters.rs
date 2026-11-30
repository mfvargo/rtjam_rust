use alsa::pcm::Access;
use alsa::Direction;
use rtjam_regression_runner::audio_pcm::{configure, Endpoint};
use std::env;
use std::process::ExitCode;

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
            device: "hw:Loopback,0,0",
            direction: Direction::Playback,
            access: Access::RWInterleaved,
            buffer: 512,
        },
        Endpoint {
            role: "client_capture",
            device: "hw:Loopback,1,0",
            direction: Direction::Capture,
            access: Access::RWInterleaved,
            buffer: 256,
        },
        Endpoint {
            role: "client_playback",
            device: "hw:Loopback,1,1",
            direction: Direction::Playback,
            access: Access::MMapInterleaved,
            buffer: 512,
        },
        Endpoint {
            role: "recorder",
            device: "hw:Loopback,0,1",
            direction: Direction::Capture,
            access: Access::RWInterleaved,
            buffer: 256,
        },
    ];
    let mut handles = Vec::new();
    for endpoint in &endpoints {
        let (pcm, parameters) = configure(endpoint, near, near)?;
        println!(
            "{}",
            serde_json::to_string(&parameters).map_err(|e| e.to_string())?
        );
        handles.push(pcm);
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
