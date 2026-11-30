use crate::evidence::{verify_blob, write_blob, RawEvidence};
use crate::journal::{Cleanup, Journal, Outcome, TerminalResult};
use crate::worker::{WorkerEvent, WorkerResult};
use crate::{ArtifactRole, Case, ResultCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static CANCELLED: AtomicBool = AtomicBool::new(false);

extern "C" fn cancel_handler(_: libc::c_int) {
    CANCELLED.store(true, Ordering::SeqCst);
}

pub struct SignalGuard {
    previous_int: libc::sighandler_t,
    previous_term: libc::sighandler_t,
}

impl SignalGuard {
    pub fn install() -> io::Result<Self> {
        CANCELLED.store(false, Ordering::SeqCst);
        unsafe {
            let previous_int = libc::signal(
                libc::SIGINT,
                cancel_handler as *const () as libc::sighandler_t,
            );
            if previous_int == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            let previous_term = libc::signal(
                libc::SIGTERM,
                cancel_handler as *const () as libc::sighandler_t,
            );
            if previous_term == libc::SIG_ERR {
                libc::signal(libc::SIGINT, previous_int);
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                previous_int,
                previous_term,
            })
        }
    }
}

impl Drop for SignalGuard {
    fn drop(&mut self) {
        unsafe {
            libc::signal(libc::SIGINT, self.previous_int);
            libc::signal(libc::SIGTERM, self.previous_term);
        }
    }
}

struct Failure {
    code: ResultCode,
    reason: String,
}

impl Failure {
    fn blocked(reason: impl Into<String>) -> Self {
        Self {
            code: ResultCode::Blocked,
            reason: reason.into(),
        }
    }

    fn harness(reason: impl Into<String>) -> Self {
        Self {
            code: ResultCode::HarnessError,
            reason: reason.into(),
        }
    }

    fn outcome(self) -> Outcome {
        Outcome {
            code: self.code,
            reason: self.reason,
        }
    }
}

struct Docker<'a> {
    output: &'a Path,
    journal: &'a mut Journal,
    sequence: usize,
    cleaning_up: bool,
    context: Option<String>,
}

impl Docker<'_> {
    fn command(&mut self, args: &[&str], deadline: Instant) -> Result<String, Failure> {
        if Instant::now() >= deadline {
            return Err(Failure {
                code: ResultCode::CaseTimeout,
                reason: "Docker command deadline expired before launch".into(),
            });
        }
        if !self.cleaning_up && CANCELLED.load(Ordering::SeqCst) {
            return Err(Failure::harness("run cancelled"));
        }
        self.sequence += 1;
        let label = format!("docker-{:02}", self.sequence);
        let stdout = self.output.join(format!("{label}-stdout"));
        let stderr = self.output.join(format!("{label}-stderr"));
        let file = |path: &Path| OpenOptions::new().write(true).create_new(true).open(path);
        let mut command = Command::new("docker");
        command.args(args);
        if let Some(context) = &self.context {
            command.env("DOCKER_CONTEXT", context);
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                file(&stdout).map_err(|e| Failure::harness(e.to_string()))?,
            ))
            .stderr(Stdio::from(
                file(&stderr).map_err(|e| Failure::harness(e.to_string()))?,
            ))
            .spawn()
            .map_err(|e| Failure::harness(format!("start Docker command: {e}")))?;
        let status = loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| Failure::harness(e.to_string()))?
            {
                break status;
            }
            if Instant::now() >= deadline || (!self.cleaning_up && CANCELLED.load(Ordering::SeqCst))
            {
                child
                    .kill()
                    .map_err(|e| Failure::harness(format!("kill timed-out Docker command: {e}")))?;
                child
                    .wait()
                    .map_err(|e| Failure::harness(format!("reap timed-out Docker command: {e}")))?;
                return Err(if CANCELLED.load(Ordering::SeqCst) && !self.cleaning_up {
                    Failure::harness(format!("run cancelled during Docker {label}"))
                } else {
                    Failure {
                        code: ResultCode::CaseTimeout,
                        reason: format!("Docker {label} deadline expired"),
                    }
                });
            }
            thread::sleep(
                Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())),
            );
        };
        let out = fs::read_to_string(&stdout).map_err(|e| Failure::harness(e.to_string()))?;
        let err = fs::read_to_string(&stderr).map_err(|e| Failure::harness(e.to_string()))?;
        self.journal
            .record(
                "runner",
                "docker_command",
                &json!({
                    "args": args, "status": status.code(), "stdout": label.clone() + "-stdout",
                    "stderr": label + "-stderr"
                }),
            )
            .map_err(|e| Failure::harness(format!("journal Docker command: {e}")))?;
        if !status.success() {
            return Err(Failure::harness(format!(
                "Docker command failed ({status}): {}",
                err.trim()
            )));
        }
        Ok(out)
    }
}

fn deadline(duration_ms: u64) -> Result<Instant, Failure> {
    Instant::now()
        .checked_add(Duration::from_millis(duration_ms))
        .ok_or_else(|| Failure::harness("deadline overflows monotonic clock"))
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn stage(output: &Path, id: &str, data: &[u8], expected: &str) -> Result<RawEvidence, Failure> {
    if digest(data) != expected {
        return Err(Failure::blocked(format!(
            "{id} SHA-256 does not match the case or manifest"
        )));
    }
    write_blob(output, id, data).map_err(|e| Failure::harness(format!("stage {id}: {e}")))
}

fn identity(
    case: &Case,
    output: &Path,
    input: &[u8],
    manifest_path: &Path,
    artifact_path: &Path,
) -> Result<(RawEvidence, RawEvidence, RawEvidence, RawEvidence), Failure> {
    let manifest =
        fs::read(manifest_path).map_err(|e| Failure::blocked(format!("read manifest: {e}")))?;
    let manifest_blob = stage(
        output,
        "manifest.json",
        &manifest,
        &case.artifact.manifest_sha256,
    )?;
    let value: Value = serde_json::from_slice(&manifest)
        .map_err(|e| Failure::blocked(format!("invalid artifact manifest: {e}")))?;
    let role = match case.artifact.role {
        ArtifactRole::Reference => "reference",
        ArtifactRole::Candidate => "candidate",
    };
    if value["artifact_role"].as_str() != Some(role) {
        return Err(Failure::blocked("artifact manifest role differs from case"));
    }
    let expected = value["artifact"]["sha256"]
        .as_str()
        .ok_or_else(|| Failure::blocked("artifact manifest lacks artifact.sha256"))?;
    let name = value["artifact"]["path"]
        .as_str()
        .ok_or_else(|| Failure::blocked("artifact manifest lacks artifact.path"))?;
    if Path::new(name).components().count() != 1
        || artifact_path.file_name().and_then(|v| v.to_str()) != Some(name)
    {
        return Err(Failure::blocked(
            "artifact path does not match manifest filename",
        ));
    }
    let artifact =
        fs::read(artifact_path).map_err(|e| Failure::blocked(format!("read artifact: {e}")))?;
    let artifact_blob = stage(output, "artifact.bin", &artifact, expected)?;
    let case_blob =
        write_blob(output, "case.json", input).map_err(|e| Failure::harness(e.to_string()))?;
    let executable = std::env::current_exe().map_err(|e| Failure::harness(e.to_string()))?;
    let runner = fs::read(executable).map_err(|e| Failure::harness(e.to_string()))?;
    let runner_blob =
        write_blob(output, "runner.bin", &runner).map_err(|e| Failure::harness(e.to_string()))?;
    for (name, mode) in [
        ("case.json", 0o644),
        ("manifest.json", 0o644),
        ("artifact.bin", 0o644),
        ("runner.bin", 0o755),
    ] {
        fs::set_permissions(output.join(name), fs::Permissions::from_mode(mode))
            .map_err(|e| Failure::harness(e.to_string()))?;
    }
    Ok((case_blob, manifest_blob, artifact_blob, runner_blob))
}

fn inspect_isolation(value: &Value, image: &str) -> Result<(), Failure> {
    let container = value
        .as_array()
        .and_then(|v| v.first())
        .ok_or_else(|| Failure::harness("invalid container inspection"))?;
    let host = &container["HostConfig"];
    if container["Image"].as_str() != Some(image)
        || host["NetworkMode"].as_str() != Some("none")
        || host["Privileged"].as_bool() != Some(false)
        || !container["Mounts"].as_array().is_some_and(Vec::is_empty)
        || !(host["Devices"].is_null() || host["Devices"].as_array().is_some_and(Vec::is_empty))
        || !host["CapDrop"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|cap| cap == "ALL"))
    {
        return Err(Failure::blocked(
            "container inspection did not establish the requested isolation",
        ));
    }
    Ok(())
}

/// Run a fixture-only case in a disposable, device-free Docker container.
pub fn run(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
) -> io::Result<TerminalResult> {
    let case = Case::from_json(input).map_err(io::Error::other)?;
    let blockers = case.execution_blockers();
    if !blockers.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            blockers.join("; "),
        ));
    }
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let mut journal = Journal::create(
        &output.join("journal.jsonl"),
        "container-run",
        &case.case_id,
        &case.attempt_id,
    )?;
    let mut docker = Docker {
        output,
        journal: &mut journal,
        sequence: 0,
        cleaning_up: false,
        context: None,
    };
    let mut container: Option<String> = None;
    let mut worker_started = false;
    let mut pending_container: Option<(String, String)> = None;
    let active = (|| -> Result<Outcome, Failure> {
        let startup = deadline(case.deadlines_ms.startup)?;
        let context = docker.command(&["context", "show"], startup)?;
        let context = context.trim();
        if context.is_empty() || context.contains('\n') {
            return Err(Failure::harness("Docker returned an invalid context name"));
        }
        if context != "default" || std::env::var_os("DOCKER_HOST").is_none() {
            docker.context = Some(context.to_owned());
        }
        docker
            .journal
            .record(
                "runner",
                "docker_context",
                &json!({
                    "context": context,
                    "docker_host_override": std::env::var_os("DOCKER_HOST").is_some()
                }),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        let (case_blob, manifest_blob, artifact_blob, runner_blob) =
            identity(&case, output, input, manifest, artifact)?;
        docker
            .journal
            .record(
                "runner",
                "staged_identity",
                &json!({
                    "case": case_blob, "manifest": manifest_blob, "artifact": artifact_blob,
                    "runner": runner_blob, "synthetic_process_only": true
                }),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        let image = format!("sha256:{}", case.environment.image_sha256);
        let image_info = docker
            .command(&["image", "inspect", &image], startup)
            .map_err(|e| {
                if e.code == ResultCode::CaseTimeout || CANCELLED.load(Ordering::SeqCst) {
                    e
                } else {
                    Failure::blocked(format!(
                        "image unavailable or cannot be inspected: {}",
                        e.reason
                    ))
                }
            })?;
        let image_data: Value =
            serde_json::from_str(&image_info).map_err(|e| Failure::harness(e.to_string()))?;
        if image_data[0]["Id"].as_str() != Some(image.as_str()) {
            return Err(Failure::blocked("Docker image identity mismatch"));
        }
        docker.journal.record("runner", "image_verified", &json!({"image": image, "os": image_data[0]["Os"], "architecture": image_data[0]["Architecture"]}))
            .map_err(|e| Failure::harness(e.to_string()))?;
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| Failure::harness(e.to_string()))?
            .as_nanos();
        let name = format!("rtjam-regression-{}-{suffix}", std::process::id());
        let token = format!("{}-{suffix}", std::process::id());
        docker
            .journal
            .record(
                "runner",
                "container_create_intent",
                &json!({"name": name, "owner": token}),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        pending_container = Some((name.clone(), token.clone()));
        let created = docker.command(
            &[
                "create",
                "--name",
                &name,
                "--label",
                &format!("rtjam.regression.owner={token}"),
                "--network",
                "none",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--entrypoint",
                "/bin/sleep",
                &image,
                "infinity",
            ],
            startup,
        )?;
        let id = created.trim().to_owned();
        if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(Failure::harness("Docker returned an invalid container ID"));
        }
        container = Some(id.clone());
        pending_container = None;
        let inspected = docker.command(&["container", "inspect", &id], startup)?;
        let value: Value =
            serde_json::from_str(&inspected).map_err(|e| Failure::harness(e.to_string()))?;
        inspect_isolation(&value, &image)?;
        docker
            .journal
            .record(
                "runner",
                "isolation_verified",
                &json!({"container_id": id, "network": "none", "mounts": [], "devices": []}),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        for file in ["case.json", "manifest.json", "artifact.bin", "runner.bin"] {
            let source = output.join(file);
            let source = source
                .to_str()
                .ok_or_else(|| Failure::harness("output path is not UTF-8"))?;
            docker.command(&["cp", source, &format!("{id}:/tmp/{file}")], startup)?;
        }
        docker.command(&["start", &id], startup)?;
        for blob in [&case_blob, &manifest_blob, &artifact_blob, &runner_blob] {
            let check = docker.command(
                &[
                    "exec",
                    &id,
                    "/usr/bin/sha256sum",
                    &format!("/tmp/{}", blob.id),
                ],
                startup,
            )?;
            if check.split_whitespace().next() != Some(blob.sha256.as_str()) {
                return Err(Failure::blocked(format!(
                    "staged {} digest mismatch",
                    blob.id
                )));
            }
        }
        docker
            .journal
            .record(
                "runner",
                "container_staging_verified",
                &json!({"container_id": id}),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        let total = case
            .deadlines_ms
            .startup
            .checked_add(case.deadlines_ms.scenario)
            .and_then(|v| v.checked_add(case.deadlines_ms.observation))
            .and_then(|v| v.checked_add(case.deadlines_ms.teardown))
            .ok_or_else(|| Failure::harness("worker deadline overflow"))?;
        worker_started = true;
        docker.command(
            &[
                "exec",
                &id,
                "/tmp/runner.bin",
                "internal-worker",
                "/tmp/case.json",
                "/tmp/worker",
            ],
            deadline(total)?,
        )?;
        Ok(Outcome {
            code: ResultCode::Passed,
            reason: "worker completed; awaiting evidence and cleanup".into(),
        })
    })();
    let mut primary = active.unwrap_or_else(Failure::outcome);
    if primary.code == ResultCode::Passed && CANCELLED.load(Ordering::SeqCst) {
        primary = Failure::harness("run cancelled").outcome();
    }
    docker.cleaning_up = true;
    let mut cleanup_errors = Vec::new();
    let mut allocated = container.is_some();
    let mut teardown = None;
    if let Some((name, token)) = pending_container {
        teardown = Some(deadline(case.deadlines_ms.teardown));
        cleanup_errors.push(format!("container creation was not confirmed; inspect Docker for name {name} and owner label {token}"));
        if let Some(Ok(end)) = &teardown {
            if let Ok(raw) = docker.command(&["container", "inspect", &name], *end) {
                if let Ok(info) = serde_json::from_str::<Value>(&raw) {
                    if info[0]["Config"]["Labels"]["rtjam.regression.owner"].as_str()
                        == Some(&token)
                    {
                        container = Some(name);
                        allocated = true;
                    }
                }
            }
        }
    }
    if let Some(id) = container {
        let worker_may_be_running = primary.code != ResultCode::Passed;
        if worker_started {
            if worker_may_be_running {
                teardown = Some(deadline(case.deadlines_ms.teardown));
                if let Some(Ok(end)) = &teardown {
                    if let Err(e) = docker.command(&["stop", "--time", "1", &id], *end) {
                        cleanup_errors.push(format!("stop container {id}: {}", e.reason));
                    }
                }
            }
            let collected =
                collect_worker(&mut docker, &id, deadline(case.deadlines_ms.observation));
            match collected {
                Ok(result) => {
                    if primary.code == ResultCode::Passed {
                        primary = result.outcome;
                    }
                    if let Cleanup::Failed { reason } = result.cleanup {
                        cleanup_errors.push(format!("worker cleanup: {reason}"));
                    }
                }
                Err(e) => {
                    docker.journal.record(
                        "runner",
                        "evidence_collection_failed",
                        &json!({"reason": e.reason, "prior_outcome": primary}),
                    )?;
                    if primary.code == ResultCode::Passed {
                        primary = e.outcome();
                    }
                }
            }
        }
        let teardown = teardown.unwrap_or_else(|| deadline(case.deadlines_ms.teardown));
        if worker_started && !worker_may_be_running {
            if let Ok(end) = &teardown {
                if let Err(e) = docker.command(&["stop", "--time", "1", &id], *end) {
                    cleanup_errors.push(format!("stop container {id}: {}", e.reason));
                }
            }
        }
        match teardown {
            Ok(end) => match docker.command(&["rm", "--force", &id], end) {
                Ok(_) => match docker.command(
                    &[
                        "container",
                        "ls",
                        "--all",
                        "--filter",
                        &format!("id={id}"),
                        "--format",
                        "{{.ID}}",
                    ],
                    end,
                ) {
                    Ok(list) if list.trim().is_empty() => docker.journal.record(
                        "runner",
                        "container_removed",
                        &json!({"container_id": id}),
                    )?,
                    Ok(_) => cleanup_errors.push(format!("container {id} remains after removal")),
                    Err(e) => {
                        cleanup_errors.push(format!("verify container removal: {}", e.reason))
                    }
                },
                Err(e) => cleanup_errors.push(format!("remove container {id}: {}", e.reason)),
            },
            Err(e) => cleanup_errors.push(e.reason),
        };
    }
    let cleanup = if !cleanup_errors.is_empty() {
        Cleanup::Failed {
            reason: cleanup_errors.join("; "),
        }
    } else if allocated {
        Cleanup::Verified
    } else {
        Cleanup::NotAllocated
    };
    docker.journal.finish(primary, cleanup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolation_requires_the_declared_image_and_no_host_resources() {
        let image = format!("sha256:{}", "a".repeat(64));
        let mut info = json!([{
            "Image": image,
            "HostConfig": {"NetworkMode": "none", "Privileged": false, "Devices": null, "CapDrop": ["ALL"]},
            "Mounts": []
        }]);
        assert!(inspect_isolation(&info, &image).is_ok());
        info[0]["HostConfig"]["NetworkMode"] = json!("host");
        assert!(inspect_isolation(&info, &image).is_err());
        info[0]["HostConfig"]["NetworkMode"] = json!("none");
        info[0]["Mounts"] = json!([{"Source": "/host"}]);
        assert!(inspect_isolation(&info, &image).is_err());
        info[0]["Mounts"] = json!([]);
        info[0]["Image"] = json!("sha256:different");
        assert!(inspect_isolation(&info, &image).is_err());
    }
}

fn collect_worker(
    docker: &mut Docker<'_>,
    id: &str,
    end: Result<Instant, Failure>,
) -> Result<WorkerResult, Failure> {
    let worker_dir = docker.output.join("worker");
    fs::create_dir(&worker_dir).map_err(|e| Failure::harness(e.to_string()))?;
    docker.command(
        &[
            "cp",
            &format!("{id}:/tmp/worker/."),
            worker_dir
                .to_str()
                .ok_or_else(|| Failure::harness("output path is not UTF-8"))?,
        ],
        end?,
    )?;
    let transcript = File::open(worker_dir.join("worker-events.jsonl"))
        .map_err(|e| Failure::harness(format!("read worker events: {e}")))?;
    for line in BufReader::new(transcript).lines() {
        let event: WorkerEvent =
            serde_json::from_str(&line.map_err(|e| Failure::harness(e.to_string()))?)
                .map_err(|e| Failure::harness(format!("invalid worker event: {e}")))?;
        if let Some(raw) = event.details.get("raw").filter(|v| !v.is_null()) {
            let blob: RawEvidence =
                serde_json::from_value(raw.clone()).map_err(|e| Failure::harness(e.to_string()))?;
            verify_blob(&worker_dir, &blob)
                .map_err(|e| Failure::harness(format!("verify worker evidence: {e}")))?;
        }
        docker
            .journal
            .record(
                &event.actor,
                &event.event_type,
                &json!({
                    "worker_monotonic_ns": event.worker_monotonic_ns,
                    "worker_evidence_directory": "worker",
                    "observation": event.details
                }),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
    }
    serde_json::from_slice(
        &fs::read(worker_dir.join("worker-result.json"))
            .map_err(|e| Failure::harness(format!("read worker result: {e}")))?,
    )
    .map_err(|e| Failure::harness(format!("invalid worker result: {e}")))
}
