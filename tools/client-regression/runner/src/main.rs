use rtjam_regression_runner::{fixture_selftest, Case, ResultCode};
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
    let path = args.next().ok_or("missing case path")?;
    let output = args.next();
    if args.next().is_some() {
        return Err("too many arguments".to_owned());
    }
    if !matches!(
        (command.to_str(), &output),
        (Some("validate"), None) | (Some("fixture-self-test"), Some(_))
    ) {
        return Err("usage: rtjam-regression-runner validate <case.json> | fixture-self-test <case.json> <new-output-dir>".to_owned());
    }
    let input = fs::read(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.to_string_lossy()))?;
    let case =
        Case::from_json(&input).map_err(|error| format!("case validation failed: {error}"))?;
    match (command.to_str(), output) {
        (Some("validate"), None) => {
            println!("validated case {} (not executed)", case.case_id());
            let blockers = case.execution_blockers();
            if !blockers.is_empty() {
                println!("execution blocked: {}", blockers.join("; "));
            }
            Ok(ExitCode::SUCCESS)
        }
        (Some("fixture-self-test"), Some(output)) => {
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
        _ => Err("usage: rtjam-regression-runner validate <case.json> | fixture-self-test <case.json> <new-output-dir>".to_owned()),
    }
}
