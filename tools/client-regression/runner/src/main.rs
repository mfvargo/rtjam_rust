use rtjam_regression_runner::audio_probe::Phase;
use rtjam_regression_runner::{
    fixture_selftest, network_identity, peer_selftest, supervisor, worker, Case, ResultCode,
};
use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: rtjam-regression-runner validate <case.json> | fixture-self-test <case.json> <new-output-dir> | peer-self-test <new-output-dir> | run|run-audio|network-probe|client-probe <case.json> <new-output-dir> <manifest.json> <artifact> | audio-probe|network-audio-probe <case.json> <new-output-dir> <manifest.json> <artifact> <phase> | audio-recover <new-output-dir> [--confirm-absent]";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let mut args = env::args_os().skip(1);
    let command = args.next().ok_or("missing command")?;
    if command == "peer-self-test" {
        let output = args.next().ok_or("missing output directory")?;
        if args.next().is_some() {
            return Err("too many peer self-test arguments".into());
        }
        let result = peer_selftest::run(Path::new(&output))
            .map_err(|error| format!("peer self-test failed: {error}"))?;
        println!(
            "{}",
            serde_json::json!({"scope": "synthetic_peer_self_test", "result": result})
        );
        return Ok(if result.outcome.code == ResultCode::Passed {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if command == "internal-audio-probe" {
        let case = args.next().ok_or("missing internal case path")?;
        let output = args.next().ok_or("missing internal output path")?;
        let phase = args.next().ok_or("missing audio phase")?;
        if args.next().is_some() {
            return Err("too many internal audio arguments".into());
        }
        let phase = Phase::parse(phase.to_str().ok_or("invalid audio phase")?)
            .ok_or("unknown audio phase")?;
        return worker::execute_audio(Path::new(&case), Path::new(&output), phase)
            .map(|()| ExitCode::SUCCESS)
            .map_err(|error| format!("internal audio probe failed: {error}"));
    }
    if command == "audio-probe" || command == "network-audio-probe" {
        let network = command == "network-audio-probe";
        let scope = if network {
            "synthetic_network_audio_probe"
        } else {
            "synthetic_audio_probe"
        };
        let case_path = args.next().ok_or("missing case path")?;
        let output = args.next().ok_or("missing output directory")?;
        let manifest = args.next().ok_or("missing manifest")?;
        let artifact = args.next().ok_or("missing artifact")?;
        let phase = args.next().ok_or("missing audio phase")?;
        if args.next().is_some() {
            return Err("too many audio probe arguments".into());
        }
        let phase = Phase::parse(phase.to_str().ok_or("invalid audio phase")?)
            .ok_or("unknown audio phase")?;
        let input = fs::read(&case_path)
            .map_err(|error| format!("cannot read {}: {error}", case_path.to_string_lossy()))?;
        let case =
            Case::from_json(&input).map_err(|error| format!("case validation failed: {error}"))?;
        let blockers = case.execution_blockers();
        if !blockers.is_empty() {
            println!(
                "{}",
                serde_json::json!({
                    "scope": scope,
                    "result": {
                        "outcome": {"code": "blocked", "reason": blockers.join("; ")},
                        "prior_outcome": null,
                        "cleanup": {"status": "not_allocated"}
                    }
                })
            );
            return Ok(ExitCode::from(2));
        }
        let _signals = supervisor::SignalGuard::install()
            .map_err(|error| format!("install cancellation handlers: {error}"))?;
        let run = if network {
            supervisor::run_network_audio_probe
        } else {
            supervisor::run_audio_probe
        };
        let result = run(
            &input,
            Path::new(&output),
            Path::new(&manifest),
            Path::new(&artifact),
            phase,
        )
        .map_err(|error| format!("audio probe failed: {error}"))?;
        println!("{}", serde_json::json!({"scope": scope, "result": result}));
        return Ok(match result.outcome.code {
            ResultCode::Passed => ExitCode::SUCCESS,
            ResultCode::Blocked => ExitCode::from(2),
            _ => ExitCode::FAILURE,
        });
    }
    if command == "audio-recover" {
        let output = args.next().ok_or("missing recovery output directory")?;
        let option = args.next();
        if args.next().is_some()
            || option
                .as_ref()
                .is_some_and(|value| value != "--confirm-absent")
        {
            return Err(
                "usage: rtjam-regression-runner audio-recover <new-output-dir> [--confirm-absent]"
                    .into(),
            );
        }
        let _signals = supervisor::SignalGuard::install()
            .map_err(|error| format!("install cancellation handlers: {error}"))?;
        let result = supervisor::recover_audio(Path::new(&output), option.is_some())
            .map_err(|error| format!("audio recovery failed: {error}"))?;
        println!(
            "{}",
            serde_json::json!({"scope": "host_audio_recovery", "result": result})
        );
        return Ok(if result.outcome.code == ResultCode::Passed {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if command == "internal-worker" {
        let case = args.next().ok_or("missing internal case path")?;
        let output = args.next().ok_or("missing internal output path")?;
        if args.next().is_some() {
            return Err("too many internal worker arguments".into());
        }
        worker::execute(Path::new(&case), Path::new(&output))
            .map_err(|error| format!("internal worker failed: {error}"))?;
        return Ok(ExitCode::SUCCESS);
    }
    if command == "internal-client-worker" {
        let case = args.next().ok_or("missing internal case path")?;
        let output = args.next().ok_or("missing internal output path")?;
        if args.next().is_some() {
            return Err("too many internal worker arguments".into());
        }
        worker::execute_client(Path::new(&case), Path::new(&output))
            .map_err(|error| format!("internal client worker failed: {error}"))?;
        return Ok(ExitCode::SUCCESS);
    }
    if command == "internal-verify-mac" {
        let case = args.next().ok_or("missing internal case path")?;
        if args.next().is_some() {
            return Err("too many internal MAC verification arguments".into());
        }
        let mac = network_identity::verify(Path::new(&case))
            .map_err(|error| format!("network identity verification failed: {error}"))?;
        println!("{}", serde_json::json!({"reference_selected_mac": mac}));
        return Ok(ExitCode::SUCCESS);
    }
    if command == "internal-synthetic-client" {
        let address = args.next().ok_or("missing synthetic address")?;
        let timeout = args.next().ok_or("missing synthetic timeout")?;
        let request = args.next().ok_or("missing synthetic request")?;
        let response = args.next().ok_or("missing synthetic response")?;
        if args.next().is_some() {
            return Err("too many synthetic process arguments".into());
        }
        worker::synthetic(
            address.to_str().ok_or("invalid synthetic address")?,
            timeout.to_str().ok_or("invalid synthetic timeout")?,
            Path::new(&request),
            Path::new(&response),
        )
        .map_err(|error| format!("synthetic process failed: {error}"))?;
        return Ok(ExitCode::SUCCESS);
    }
    let path = args.next().ok_or("missing case path")?;
    let output = args.next();
    let manifest = args.next();
    let artifact = args.next();
    if args.next().is_some() {
        return Err("too many arguments".to_owned());
    }
    if !matches!(
        (command.to_str(), &output, &manifest, &artifact),
        (Some("validate"), None, None, None)
            | (Some("fixture-self-test"), Some(_), None, None)
            | (Some("run"), Some(_), Some(_), Some(_))
            | (Some("run-audio"), Some(_), Some(_), Some(_))
            | (Some("network-probe"), Some(_), Some(_), Some(_))
            | (Some("client-probe"), Some(_), Some(_), Some(_))
    ) {
        return Err(USAGE.to_owned());
    }
    let input = fs::read(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.to_string_lossy()))?;
    let case =
        Case::from_json(&input).map_err(|error| format!("case validation failed: {error}"))?;
    match (command.to_str(), output, manifest, artifact) {
        (Some("validate"), None, None, None) => {
            println!("validated case {} (not executed)", case.case_id());
            let blockers = case.execution_blockers();
            if !blockers.is_empty() {
                println!("execution blocked: {}", blockers.join("; "));
            }
            Ok(ExitCode::SUCCESS)
        }
        (Some("fixture-self-test"), Some(output), None, None) => {
            let blockers = case.execution_blockers();
            if !blockers.is_empty() {
                println!(
                    "{}",
                    serde_json::json!({
                        "scope": "fixture_self_test",
                        "result": {
                            "outcome": {"code": "blocked", "reason": blockers.join("; ")},
                            "prior_outcome": null,
                            "cleanup": {"status": "not_allocated"}
                        }
                    })
                );
                return Ok(ExitCode::from(2));
            }
            let result = fixture_selftest::run(&case, Path::new(&output))
                .map_err(|error| format!("fixture self-test failed: {error}"))?;
            println!(
                "{}",
                serde_json::json!({"scope": "fixture_self_test", "result": result})
            );
            Ok(if result.outcome.code == ResultCode::Passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        (
            Some(mode @ ("run" | "run-audio" | "network-probe" | "client-probe")),
            Some(output),
            Some(manifest),
            Some(artifact),
        ) => {
            let scope = match mode {
                "run-audio" => "audio_suite_fixture_only",
                "network-probe" => "network_identity_probe",
                "client-probe" => "experimental_real_client",
                _ => "fixture_only",
            };
            let blockers = if mode == "client-probe" {
                case.client_probe_blockers()
            } else {
                case.execution_blockers()
            };
            if !blockers.is_empty() {
                println!(
                    "{}",
                    serde_json::json!({
                        "scope": scope,
                        "result": {
                            "outcome": {"code": "blocked", "reason": blockers.join("; ")},
                            "prior_outcome": null,
                            "cleanup": {"status": "not_allocated"}
                        }
                    })
                );
                return Ok(ExitCode::from(2));
            }
            let _signals = supervisor::SignalGuard::install()
                .map_err(|error| format!("install cancellation handlers: {error}"))?;
            let run = match mode {
                "run-audio" => supervisor::run_audio,
                "network-probe" => supervisor::run_network_probe,
                "client-probe" => supervisor::run_client_probe,
                _ => supervisor::run,
            };
            let result = run(
                &input,
                Path::new(&output),
                Path::new(&manifest),
                Path::new(&artifact),
            )
            .map_err(|error| format!("runner failed: {error}"))?;
            println!("{}", serde_json::json!({"scope": scope, "result": result}));
            Ok(match result.outcome.code {
                ResultCode::Passed => ExitCode::SUCCESS,
                ResultCode::Blocked => ExitCode::from(2),
                _ => ExitCode::FAILURE,
            })
        }
        _ => Err(USAGE.to_owned()),
    }
}
