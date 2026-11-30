use crate::fixture_selftest::{self, Recorder};
use crate::journal::{Cleanup, Outcome};
use crate::Case;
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
    let response = fixture_selftest::synthetic_client(
        address,
        &fs::read(request_path)?,
        Duration::from_millis(timeout),
    )?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(response_path)?;
    file.write_all(&response)?;
    file.sync_all()
}
