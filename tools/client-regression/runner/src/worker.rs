use crate::audio_fixture::{ProbeOptions, TRACE_FILE};
use crate::audio_fixture_probe;
use crate::audio_probe::{self, Phase};
use crate::evidence::{write_blob, RawEvidence};
use crate::fixture_selftest::{self, Recorder};
use crate::journal::{Cleanup, Outcome};
use crate::{Case, ResultCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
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
    pub case_id: String,
    pub attempt_id: String,
    pub case_sha256: String,
    pub audio_phase: Option<String>,
    pub transcript: RawEvidence,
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

fn write_result(
    case: &Case,
    output: &Path,
    case_sha256: &str,
    audio_phase: Option<Phase>,
    outcome: Outcome,
    cleanup: Cleanup,
) -> io::Result<()> {
    let transcript = fs::read(output.join("worker-events.jsonl"))?;
    let mut result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output.join("worker-result.json"))?;
    serde_json::to_writer(
        &mut result,
        &WorkerResult {
            outcome,
            cleanup,
            case_id: case.case_id.clone(),
            attempt_id: case.attempt_id.clone(),
            case_sha256: case_sha256.into(),
            audio_phase: audio_phase.map(Phase::name),
            transcript: RawEvidence {
                id: "worker-events.jsonl".into(),
                sha256: format!("{:x}", Sha256::digest(&transcript)),
                byte_count: transcript.len() as u64,
            },
        },
    )
    .map_err(io::Error::other)?;
    result.write_all(b"\n")?;
    result.sync_all()
}

/// Internal worker: its transcript is imported into the supervisor's journal.
pub fn execute(case_path: &Path, output: &Path) -> io::Result<()> {
    let input = fs::read(case_path)?;
    let case = Case::from_json(&input).map_err(io::Error::other)?;
    let case_sha256 = format!("{:x}", Sha256::digest(&input));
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
    write_result(&case, output, &case_sha256, None, outcome, cleanup)
}

/// Internal experimental client worker, launched by the leased supervisor.
pub fn execute_client(case_path: &Path, output: &Path) -> io::Result<()> {
    let input = fs::read(case_path)?;
    let case = Case::from_json(&input).map_err(io::Error::other)?;
    let case_sha256 = format!("{:x}", Sha256::digest(&input));
    let blockers = case.client_probe_blockers();
    if !blockers.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            blockers.join("; "),
        ));
    }
    crate::network_identity::verify(case_path)?;
    let start = Instant::now();
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output.join("worker-events.jsonl"))?;
    let mut recorder = Transcript { file, start };
    let (outcome, cleanup) = crate::client_worker::execute(&case, output, &mut recorder, start)?;
    write_result(&case, output, &case_sha256, None, outcome, cleanup)
}

/// Run a bounded, synthetic virtual-audio proof; never starts the product.
pub fn execute_audio(case_path: &Path, output: &Path, phase: Phase) -> io::Result<()> {
    let input = fs::read(case_path)?;
    let case = Case::from_json(&input).map_err(io::Error::other)?;
    let case_sha256 = format!("{:x}", Sha256::digest(&input));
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
    if matches!(
        phase,
        Phase::CaseFixture
            | Phase::CaseFixturePrefill
            | Phase::CaseFixtureDelay
            | Phase::CaseFixturePrefillDelay
            | Phase::CaseFixtureSetupDelay
            | Phase::CaseFixtureSeparateClock
            | Phase::CaseFixtureSeparateClockDelay
            | Phase::CaseFixtureOpenObservation
            | Phase::CaseStudy { .. }
    ) {
        let report = audio_fixture_probe::run(
            output,
            Duration::from_millis(case.deadlines_ms.scenario),
            ProbeOptions {
                feeder_prefill: matches!(
                    phase,
                    Phase::CaseFixturePrefill
                        | Phase::CaseFixturePrefillDelay
                        | Phase::CaseFixtureSetupDelay
                        | Phase::CaseFixtureSeparateClock
                        | Phase::CaseFixtureSeparateClockDelay
                        | Phase::CaseFixtureOpenObservation
                ),
                delay_after_first_write: matches!(
                    phase,
                    Phase::CaseFixtureDelay | Phase::CaseFixturePrefillDelay
                ),
                separate_clock: matches!(
                    phase,
                    Phase::CaseFixtureSeparateClock
                        | Phase::CaseFixtureSeparateClockDelay
                        | Phase::CaseFixtureOpenObservation
                        | Phase::CaseStudy { .. }
                ),
                delay_during_setup: matches!(
                    phase,
                    Phase::CaseFixtureSetupDelay | Phase::CaseFixtureSeparateClockDelay
                ),
                study: match phase {
                    Phase::CaseStudy {
                        threshold,
                        offset_us,
                        stall_ms,
                        buffered,
                        long,
                    } => Some(crate::audio_fixture::StudyOptions {
                        threshold,
                        offset_us,
                        stall_ms,
                        buffered,
                        long,
                    }),
                    _ => None,
                },
                disable_trace: false,
            },
            phase == Phase::CaseFixtureOpenObservation,
        );
        match fs::read(output.join(TRACE_FILE)) {
            Ok(bytes) => {
                let raw = crate::evidence::RawEvidence {
                    id: TRACE_FILE.into(),
                    byte_count: bytes.len() as u64,
                    sha256: format!("{:x}", Sha256::digest(&bytes)),
                };
                recorder.record(
                    "audio",
                    "case_fixture_trace",
                    &serde_json::json!({"raw": raw, "phase": phase.name()}),
                )?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound && report.is_err() => {
                recorder.record(
                    "audio",
                    "case_fixture_trace_unavailable",
                    &serde_json::json!({"reason": "worker did not produce trace"}),
                )?;
            }
            Err(error) => return Err(error),
        }
        let (outcome, cleanup) = match report {
            Ok(report) => {
                for parameters in &report.parameters {
                    recorder.record(
                        "audio",
                        "pcm_parameters",
                        &serde_json::to_value(parameters)?,
                    )?;
                }
                recorder.record(
                    "audio",
                    "fixture_capture",
                    &serde_json::json!({"raw": report.fixture_capture}),
                )?;
                recorder.record(
                    "audio",
                    "peer_capture",
                    &serde_json::json!({"raw": report.peer_capture}),
                )?;
                recorder.record(
                    "audio",
                    "case_fixture_probe",
                    &serde_json::json!({
                        "clock_ready_frames": report.clock_frames,
                        "peer_first_frame": report.peer_first_frame,
                        "endpoint_availability": report.endpoint_availability,
                        "product_client_executed": false,
                    }),
                )?;
                (
                    Outcome {
                        code: ResultCode::Passed,
                        reason:
                            "synthetic case-audio fixture probe passed; product client was not run"
                                .into(),
                    },
                    Cleanup::Verified,
                )
            }
            Err(failure) => {
                recorder.record(
                    "audio",
                    "case_fixture_probe_failure",
                    &serde_json::json!({"error": failure.error.to_string(), "cleanup_error": failure.cleanup_error}),
                )?;
                let cleanup = match failure.cleanup_error {
                    Some(reason) => Cleanup::Failed { reason },
                    None => Cleanup::Verified,
                };
                (
                    Outcome {
                        code: ResultCode::HarnessError,
                        reason: failure.error.to_string(),
                    },
                    cleanup,
                )
            }
        };
        return write_result(&case, output, &case_sha256, Some(phase), outcome, cleanup);
    }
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
    write_result(
        &case,
        output,
        &case_sha256,
        Some(phase),
        outcome,
        Cleanup::Verified,
    )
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
