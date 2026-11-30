use rtjam_regression_runner::{fixture_selftest, supervisor, worker, Case, ResultCode};
use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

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
    ) {
        return Err("usage: rtjam-regression-runner validate <case.json> | fixture-self-test <case.json> <new-output-dir> | run <case.json> <new-output-dir> <manifest.json> <artifact>".to_owned());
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
                println!("{}", serde_json::json!({
                    "scope": "fixture_self_test",
                    "result": {
                        "outcome": {"code": "blocked", "reason": blockers.join("; ")},
                        "prior_outcome": null,
                        "cleanup": {"status": "not_allocated"}
                    }
                }));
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
        (Some("run"), Some(output), Some(manifest), Some(artifact)) => {
            let blockers = case.execution_blockers();
            if !blockers.is_empty() {
                println!("{}", serde_json::json!({
                    "scope": "fixture_only",
                    "result": {
                        "outcome": {"code": "blocked", "reason": blockers.join("; ")},
                        "prior_outcome": null,
                        "cleanup": {"status": "not_allocated"}
                    }
                }));
                return Ok(ExitCode::from(2));
            }
            let _signals = supervisor::SignalGuard::install()
                .map_err(|error| format!("install cancellation handlers: {error}"))?;
            let result = supervisor::run(&input, Path::new(&output), Path::new(&manifest), Path::new(&artifact))
                .map_err(|error| format!("runner failed: {error}"))?;
            println!("{}", serde_json::json!({"scope": "fixture_only", "result": result}));
            Ok(match result.outcome.code {
                ResultCode::Passed => ExitCode::SUCCESS,
                ResultCode::Blocked => ExitCode::from(2),
                _ => ExitCode::FAILURE,
            })
        }
        _ => Err("usage: rtjam-regression-runner validate <case.json> | fixture-self-test <case.json> <new-output-dir> | run <case.json> <new-output-dir> <manifest.json> <artifact>".to_owned()),
    }
}
