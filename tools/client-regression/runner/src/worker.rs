use crate::audio_probe::{self, Phase};
use crate::evidence::write_blob;
use crate::fixture_selftest::{self, Recorder};
use crate::journal::{Cleanup, Outcome};
use crate::{Case, ResultCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Deserialize, Serialize)]
pub struct WorkerResult {
    pub outcome: Outcome,
    pub cleanup: Cleanup,
}

#[derive(Deserialize, Serialize)]
pub struct WorkerEvent {
    pub actor: String,
    pub event_type: String,
    pub details: Value,
    pub worker_monotonic_ns: u128,
}

struct Transcript {
    file: File,
    start: Instant,
}

impl Recorder for Transcript {
    fn record(&mut self, actor: &str, event_type: &str, details: &Value) -> io::Result<()> {
        let event = WorkerEvent {
            actor: actor.to_owned(),
            event_type: event_type.to_owned(),
            details: details.clone(),
            worker_monotonic_ns: self.start.elapsed().as_nanos(),
        };
        serde_json::to_writer(&mut self.file, &event).map_err(io::Error::other)?;
        self.file.write_all(b"\n")?;
        self.file.sync_data()
    }
}

/// Internal worker: its transcript is imported into the supervisor's journal.
pub fn execute(case_path: &Path, output: &Path) -> io::Result<()> {
    let case = Case::from_json(&fs::read(case_path)?).map_err(io::Error::other)?;
    let blockers = case.execution_blockers();
    if !blockers.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            blockers.join("; "),
        ));
    }
    let start = Instant::now();
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output.join("worker-events.jsonl"))?;
    let mut recorder = Transcript { file, start };
    let (outcome, cleanup) = fixture_selftest::execute(&case, output, &mut recorder, start, true)?;
    let mut result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output.join("worker-result.json"))?;
    serde_json::to_writer(&mut result, &WorkerResult { outcome, cleanup })
        .map_err(io::Error::other)?;
    result.write_all(b"\n")?;
    result.sync_all()
}

/// Run a bounded, synthetic virtual-audio proof; never starts the product.
pub fn execute_audio(case_path: &Path, output: &Path, phase: Phase) -> io::Result<()> {
    let case = Case::from_json(&fs::read(case_path)?).map_err(io::Error::other)?;
    let blockers = case.execution_blockers();
    if !blockers.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            blockers.join("; "),
        ));
    }
    let start = Instant::now();
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output.join("worker-events.jsonl"))?;
    let mut recorder = Transcript { file, start };
    let report = audio_probe::run(phase, Duration::from_millis(case.deadlines_ms.scenario));
    for parameters in &report.parameters {
        recorder.record(
            "audio",
            "pcm_parameters",
            &serde_json::to_value(parameters)?,
        )?;
    }
    if phase != Phase::ParametersExact {
        recorder.record(
            "audio",
            "clock_health",
            &serde_json::json!({
                "ready_frames": report.clock_ready_frames,
                "final_frames": report.clock_final_frames,
                "ready_running": report.clock_ready_running,
                "final_running": report.clock_final_running,
            }),
        )?;
    }
    for worker in &report.workers {
        let raw = if worker.capture.is_empty() {
            None
        } else {
            Some(write_blob(
                output,
                &format!("{}.pcm", worker.role),
                &worker.capture,
            )?)
        };
        recorder.record(
            worker.role,
            "audio_worker",
            &serde_json::json!({
                "frames": worker.frames, "first_frame": worker.first_frame,
                "error": worker.error, "trace": worker.trace,
                "dropped_trace_events": worker.dropped_trace_events, "raw": raw,
            }),
        )?;
    }
    let outcome = if report.errors.is_empty() {
        Outcome {
            code: ResultCode::Passed,
            reason: format!(
                "synthetic audio {} probe passed; case schedule and product client were not run",
                phase.name()
            ),
        }
    } else {
        Outcome {
            code: ResultCode::HarnessError,
            reason: report.errors.join("; "),
        }
    };
    let mut result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output.join("worker-result.json"))?;
    serde_json::to_writer(
        &mut result,
        &WorkerResult {
            outcome,
            cleanup: Cleanup::Verified,
        },
    )
    .map_err(io::Error::other)?;
    result.write_all(b"\n")?;
    result.sync_all()
}

/// Internal synthetic process; it never loads or runs the product artifact.
pub fn synthetic(
    address: &str,
    timeout_ms: &str,
    request_path: &Path,
    response_path: &Path,
) -> io::Result<()> {
    let address: SocketAddr = address.parse().map_err(io::Error::other)?;
    if !address.ip().is_loopback() {
        return Err(io::Error::other(
            "synthetic process requires a loopback address",
        ));
    }
    let timeout: u64 = timeout_ms.parse().map_err(io::Error::other)?;
    if timeout == 0 {
        return Err(io::Error::other(
            "synthetic process timeout must be positive",
        ));
    }
    let requests: Vec<Vec<u8>> =
        serde_json::from_slice(&fs::read(request_path)?).map_err(io::Error::other)?;
    if requests.is_empty() || requests.len() > 64 {
        return Err(io::Error::other("invalid synthetic request sequence"));
    }
    let response =
        fixture_selftest::synthetic_sequence(address, &requests, Duration::from_millis(timeout))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(response_path)?;
    serde_json::to_writer(&mut file, &response).map_err(io::Error::other)?;
    file.sync_all()
}
