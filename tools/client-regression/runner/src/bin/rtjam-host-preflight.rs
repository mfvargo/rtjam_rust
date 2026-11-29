use rtjam_regression_runner::audio_host::inspect_virtual_audio;
use serde_json::json;
use std::process::ExitCode;

fn main() -> ExitCode {
    match inspect_virtual_audio() {
        Ok(observation) => {
            println!(
                "{}",
                json!({
                    "result": "blocked",
                    "reason": "host lease, containment and recovery are not implemented",
                    "observation": observation
                })
            );
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("virtual audio inspection failed: {error}");
            ExitCode::FAILURE
        }
    }
}
