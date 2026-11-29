use rtjam_regression_runner::Case;
use std::env;
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    let command = args.next();
    let path = args.next();
    if command.as_deref() != Some(std::ffi::OsStr::new("validate"))
        || path.is_none()
        || args.next().is_some()
    {
        return Err("usage: rtjam-regression-runner validate <case.json>".to_owned());
    }
    let path = path.ok_or("missing case path")?;
    let input = fs::read(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.to_string_lossy()))?;
    let case =
        Case::from_json(&input).map_err(|error| format!("case validation failed: {error}"))?;
    println!("validated case {} (not executed)", case.case_id());
    Ok(())
}
