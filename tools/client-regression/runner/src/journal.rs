use crate::{validate_id, ResultCode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Outcome {
    pub code: ResultCode,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Cleanup {
    Verified,
    NotAllocated,
    Failed { reason: String },
}

#[derive(Debug, Serialize)]
pub struct TerminalResult {
    pub outcome: Outcome,
    pub prior_outcome: Option<Outcome>,
    pub cleanup: Cleanup,
}

#[derive(Serialize)]
struct Record<'a> {
    run_id: &'a str,
    case_id: &'a str,
    attempt_id: &'a str,
    event_seq: u64,
    monotonic_ns: u64,
    utc_unix_ms: u64,
    actor: &'a str,
    event_type: &'a str,
    details: &'a Value,
}

/// One new, append-only journal owned by the runner for a single attempt.
pub struct Journal {
    file: File,
    run_id: String,
    case_id: String,
    attempt_id: String,
    start: Instant,
    sequence: u64,
    terminal: bool,
    poisoned: bool,
}

impl Journal {
    #[cfg(test)]
    pub(crate) fn poison_for_test(&mut self) {
        self.poisoned = true;
    }

    pub fn create(path: &Path, run_id: &str, case_id: &str, attempt_id: &str) -> io::Result<Self> {
        for (label, value) in [
            ("run_id", run_id),
            ("case_id", case_id),
            ("attempt_id", attempt_id),
        ] {
            validate_id(label, value).map_err(|error| io::Error::other(error.to_string()))?;
        }
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        Ok(Self {
            file,
            run_id: run_id.to_owned(),
            case_id: case_id.to_owned(),
            attempt_id: attempt_id.to_owned(),
            start: Instant::now(),
            sequence: 0,
            terminal: false,
            poisoned: false,
        })
    }

    pub fn record(&mut self, actor: &str, event_type: &str, details: &Value) -> io::Result<()> {
        if self.terminal || self.poisoned {
            return Err(io::Error::other("journal is terminal or unavailable"));
        }
        if event_type == "terminal_result" {
            return Err(io::Error::other("terminal_result is reserved for finish"));
        }
        self.write_record(actor, event_type, details)
    }

    pub fn finish(&mut self, primary: Outcome, cleanup: Cleanup) -> io::Result<TerminalResult> {
        if self.terminal || self.poisoned {
            return Err(io::Error::other("journal is terminal or unavailable"));
        }
        if primary.reason.is_empty() {
            return Err(io::Error::other("terminal outcome requires a reason"));
        }
        if primary.code == ResultCode::CleanupFailure {
            return Err(io::Error::other(
                "cleanup failure must be supplied as cleanup",
            ));
        }
        if matches!(cleanup, Cleanup::NotAllocated) && primary.code == ResultCode::Passed {
            return Err(io::Error::other("a passed run requires verified cleanup"));
        }
        let (outcome, prior_outcome) = match &cleanup {
            Cleanup::Failed { reason } if reason.is_empty() => {
                return Err(io::Error::other("cleanup failure requires a reason"));
            }
            Cleanup::Failed { reason } => (
                Outcome {
                    code: ResultCode::CleanupFailure,
                    reason: reason.clone(),
                },
                Some(primary),
            ),
            _ => (primary, None),
        };
        let result = TerminalResult {
            outcome,
            prior_outcome,
            cleanup,
        };
        let details = serde_json::to_value(&result).map_err(io::Error::other)?;
        self.write_record("runner", "terminal_result", &details)?;
        self.terminal = true;
        Ok(result)
    }

    fn write_record(&mut self, actor: &str, event_type: &str, details: &Value) -> io::Result<()> {
        validate_id("actor", actor).map_err(|error| io::Error::other(error.to_string()))?;
        validate_id("event_type", event_type)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let next = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("journal sequence overflow"))?;
        let monotonic_ns = u64::try_from(self.start.elapsed().as_nanos())
            .map_err(|_| io::Error::other("journal monotonic timestamp overflow"))?;
        let utc_unix_ms = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis(),
        )
        .map_err(|_| io::Error::other("journal UTC timestamp overflow"))?;
        let record = Record {
            run_id: &self.run_id,
            case_id: &self.case_id,
            attempt_id: &self.attempt_id,
            event_seq: next,
            monotonic_ns,
            utc_unix_ms,
            actor,
            event_type,
            details,
        };
        let mut bytes = serde_json::to_vec(&record).map_err(io::Error::other)?;
        bytes.push(b'\n');
        if let Err(error) = self
            .file
            .write_all(&bytes)
            .and_then(|_| self.file.sync_data())
        {
            self.poisoned = true;
            return Err(error);
        }
        self.sequence = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "rtjam-journal-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn preserves_primary_failure_and_cleanup_failure_in_one_terminal_record() {
        let path = path();
        let mut journal = Journal::create(&path, "run-1", "case-1", "attempt-1").unwrap();
        journal
            .record("peer", "held", &json!({"request_id": "one"}))
            .unwrap();
        let terminal = journal
            .finish(
                Outcome {
                    code: ResultCode::CaseTimeout,
                    reason: "peer did not respond".into(),
                },
                Cleanup::Failed {
                    reason: "fixture still running".into(),
                },
            )
            .unwrap();
        assert_eq!(terminal.outcome.code, ResultCode::CleanupFailure);
        assert_eq!(
            terminal.prior_outcome.unwrap().code,
            ResultCode::CaseTimeout
        );
        assert!(journal.record("peer", "later", &json!({})).is_err());
        let data = fs::read_to_string(&path).unwrap();
        let records: Vec<Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["event_seq"], 1);
        assert_eq!(records[1]["event_seq"], 2);
        assert_eq!(
            records[1]["details"]["prior_outcome"]["code"],
            "case_timeout"
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn does_not_overwrite_or_report_pass_without_cleanup() {
        let path = path();
        let mut journal = Journal::create(&path, "run-1", "case-1", "attempt-1").unwrap();
        assert!(Journal::create(&path, "run-2", "case-1", "attempt-1").is_err());
        assert!(journal
            .finish(
                Outcome {
                    code: ResultCode::Passed,
                    reason: "all observations matched".into(),
                },
                Cleanup::NotAllocated,
            )
            .is_err());
        fs::remove_file(path).unwrap();
    }
}
