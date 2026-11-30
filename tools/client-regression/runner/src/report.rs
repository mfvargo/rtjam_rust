use crate::evidence::write_blob;
use crate::journal::{Cleanup, Outcome};
use crate::{Case, ResultCode};
use serde_json::{json, Value};
use std::io;
use std::path::Path;

pub(crate) fn write(
    output: &Path,
    case: &Case,
    case_sha256: &str,
    primary: &Outcome,
    cleanup: &Cleanup,
    staged_identity: Option<&Value>,
    image_verified: bool,
) -> io::Result<()> {
    let failed = primary.code != ResultCode::Passed || matches!(cleanup, Cleanup::Failed { .. });
    let summary = json!({
        "case_id": case.case_id,
        "attempt_id": case.attempt_id,
        "case_sha256": case_sha256,
        "artifact_manifest_sha256": case.artifact.manifest_sha256,
        "image_sha256": case.environment.image_sha256,
        "image_verified": image_verified,
        "staged_identity": staged_identity,
        "primary_outcome": primary,
        "cleanup": cleanup,
        "result_authority": "journal.jsonl terminal_result",
        "evidence": {
            "journal": "journal.jsonl",
            "worker_directory": if output.join("worker").is_dir() { Some("worker") } else { None }
        }
    });
    if failed {
        let text = format!(
            "Case: {} / {}\nOutcome: {:?}: {}\nCleanup: {}\nCase SHA-256: {}\nManifest SHA-256: {}\nImage SHA-256: {}\nEvidence: journal.jsonl{}\n",
            case.case_id,
            case.attempt_id,
            primary.code,
            primary.reason,
            serde_json::to_string(cleanup).map_err(io::Error::other)?,
            case_sha256,
            case.artifact.manifest_sha256,
            case.environment.image_sha256,
            if output.join("worker").is_dir() { ", worker/" } else { "" },
        );
        write_blob(output, "failure.txt", text.as_bytes())?;
    }
    let mut bytes = serde_json::to_vec(&summary).map_err(io::Error::other)?;
    bytes.push(b'\n');
    write_blob(output, "summary.json", &bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn failure_summary_contains_identity_reason_and_cleanup() {
        let output = std::env::temp_dir().join(format!(
            "runner-summary-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&output).unwrap();
        let case = Case::from_json(include_bytes!("../examples/client-stream.json")).unwrap();
        let primary = Outcome {
            code: ResultCode::BehaviorMismatch,
            reason: "mute leaked".into(),
        };
        let cleanup = Cleanup::Failed {
            reason: "container remains".into(),
        };
        write(
            &output,
            &case,
            "case-digest",
            &primary,
            &cleanup,
            None,
            false,
        )
        .unwrap();
        let data: Value =
            serde_json::from_slice(&fs::read(output.join("summary.json")).unwrap()).unwrap();
        assert_eq!(data["case_id"], "client-stream");
        assert_eq!(data["primary_outcome"]["reason"], "mute leaked");
        assert_eq!(data["cleanup"]["reason"], "container remains");
        assert_eq!(data["result_authority"], "journal.jsonl terminal_result");
        let text = fs::read_to_string(output.join("failure.txt")).unwrap();
        assert!(text.contains("mute leaked") && text.contains("container remains"));
        assert!(write(
            &output,
            &case,
            "case-digest",
            &primary,
            &cleanup,
            None,
            false
        )
        .is_err());
        fs::remove_dir_all(output).unwrap();
    }
}
