use crate::audio_host::VirtualAudioObservation;
use crate::audio_probe::Phase;
use crate::evidence::{verify_blob, write_blob, RawEvidence};
use crate::host_audio::{self, HostAudioSession};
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
    local_host: bool,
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
        if self.local_host {
            command.args(["--host", "unix:///var/run/docker.sock"]);
            command
                .env_remove("DOCKER_CONTEXT")
                .env_remove("DOCKER_HOST");
        }
        command.args(args);
        if !self.local_host {
            if let Some(context) = &self.context {
                command.env("DOCKER_CONTEXT", context);
            }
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

fn inspect_isolation(
    value: &Value,
    image: &str,
    audio: Option<&VirtualAudioObservation>,
) -> Result<(), Failure> {
    let container = value
        .as_array()
        .and_then(|v| v.first())
        .ok_or_else(|| Failure::harness("invalid container inspection"))?;
    let host = &container["HostConfig"];
    if container["Image"].as_str() != Some(image)
        || host["NetworkMode"].as_str() != Some("none")
        || host["Privileged"].as_bool() != Some(false)
        || !container["Mounts"].as_array().is_some_and(Vec::is_empty)
        || !host["CapDrop"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|cap| cap == "ALL"))
    {
        return Err(Failure::blocked(
            "container inspection did not establish the requested isolation",
        ));
    }
    let devices = host["Devices"].as_array();
    match audio {
        None if !(host["Devices"].is_null() || devices.is_some_and(Vec::is_empty)) => {
            return Err(Failure::blocked(
                "device-free case container has attached devices",
            ));
        }
        Some(audio) => {
            let actual =
                devices.ok_or_else(|| Failure::blocked("container has no audio devices"))?;
            if actual.len() != audio.devices.len()
                || !audio.devices.iter().all(|device| {
                    actual.iter().any(|entry| {
                        entry["PathOnHost"].as_str() == Some(device.path.as_str())
                            && entry["PathInContainer"].as_str() == Some(device.path.as_str())
                            && entry["CgroupPermissions"].as_str() == Some("rwm")
                    })
                })
                || !host["GroupAdd"].as_array().is_some_and(|groups| {
                    groups
                        .iter()
                        .any(|group| group.as_str() == Some(&audio.devices[0].group.to_string()))
                })
            {
                return Err(Failure::blocked(
                    "container devices or audio group do not match the host lease",
                ));
            }
        }
        _ => {}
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
    run_mode(input, output, manifest, artifact, false, None)
}

/// Run a fixture-only, single-case audio suite on the local Docker host.
pub fn run_audio(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
) -> io::Result<TerminalResult> {
    host_audio::require_root()?;
    run_mode(input, output, manifest, artifact, true, None)
}

/// Exercise synthetic audio workers inside the same leased host lifecycle.
pub fn run_audio_probe(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
    phase: Phase,
) -> io::Result<TerminalResult> {
    host_audio::require_root()?;
    run_mode(input, output, manifest, artifact, true, Some(phase))
}

/// Recover a stale local audio suite described by the durable host intent.
pub fn recover_audio(output: &Path, confirm_absent: bool) -> io::Result<TerminalResult> {
    host_audio::require_root()?;
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let mut journal = Journal::create(
        &output.join("journal.jsonl"),
        "audio-recovery",
        "audio-recovery",
        "recovery-1",
    )?;
    let mut docker = Docker {
        output,
        journal: &mut journal,
        sequence: 0,
        cleaning_up: true,
        context: None,
        local_host: true,
    };
    let (lease, intent) = match host_audio::acquire_recovery() {
        Ok(value) => value,
        Err(error) => {
            return docker.journal.finish(
                Failure::harness(format!("cannot acquire recovery intent: {error}")).outcome(),
                Cleanup::NotAllocated,
            )
        }
    };
    docker.journal.record(
        "runner",
        "recovery_intent",
        &json!({"intent": intent, "confirm_absent": confirm_absent}),
    )?;
    let recovery = (|| -> Result<(), Failure> {
        let end = deadline(30_000)?;
        let filter = format!("name=^/{}$", intent.container_name);
        let list = docker.command(
            &[
                "container",
                "ls",
                "--all",
                "--filter",
                &filter,
                "--format",
                "{{.ID}}",
            ],
            end,
        )?;
        let ids: Vec<_> = list.lines().filter(|line| !line.is_empty()).collect();
        if ids.len() > 1 {
            return Err(Failure::harness(
                "multiple containers match the recovery name",
            ));
        }
        if let Some(id) = ids.first() {
            if id.len() < 12 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(Failure::harness("invalid recovery container ID"));
            }
            let raw = docker.command(&["container", "inspect", id], end)?;
            let info: Value =
                serde_json::from_str(&raw).map_err(|e| Failure::harness(e.to_string()))?;
            verify_recovery_container(&info, &intent)?;
            docker.command(&["rm", "--force", id], end)?;
            let remaining = docker.command(
                &[
                    "container",
                    "ls",
                    "--all",
                    "--filter",
                    &filter,
                    "--format",
                    "{{.ID}}",
                ],
                end,
            )?;
            if !remaining.trim().is_empty() {
                return Err(Failure::harness("recovery container remains after removal"));
            }
            docker
                .journal
                .record(
                    "runner",
                    "recovery_container_removed",
                    &json!({"container_id": id}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
        } else if host_audio::current_timer().map_err(|e| Failure::harness(e.to_string()))?
            == intent.target_timer
            && !confirm_absent
        {
            return Err(Failure::harness("container is absent while the timer is active; confirm no Docker create is in flight before using --confirm-absent"));
        }
        host_audio::complete_recovery(lease, &intent)
            .map_err(|e| Failure::harness(format!("restore audio state: {e}")))?;
        docker
            .journal
            .record(
                "runner",
                "host_audio_restored",
                &json!({"timer_source": intent.previous_timer}),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        Ok(())
    })();
    match recovery {
        Ok(()) => docker.journal.finish(
            Outcome {
                code: ResultCode::Passed,
                reason: "host audio recovery verified".into(),
            },
            Cleanup::Verified,
        ),
        Err(failure) => docker.journal.finish(
            Failure::harness("host audio recovery did not complete").outcome(),
            Cleanup::Failed {
                reason: format!(
                    "{}; recovery intent retained unless restoration completed",
                    failure.reason
                ),
            },
        ),
    }
}

fn verify_recovery_container(info: &Value, intent: &crate::lease::Intent) -> Result<(), Failure> {
    if info[0]["Name"].as_str() != Some(&format!("/{}", intent.container_name))
        || info[0]["Image"].as_str() != Some(&format!("sha256:{}", intent.image_sha256))
        || info[0]["Config"]["Labels"]["rtjam.regression.owner"].as_str() != Some(&intent.run_id)
    {
        return Err(Failure::harness(
            "recovery container identity does not match intent",
        ));
    }
    Ok(())
}

fn run_mode(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
    audio_enabled: bool,
    audio_phase: Option<Phase>,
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
        if audio_phase.is_some() {
            "audio-probe"
        } else {
            "container-run"
        },
        &case.case_id,
        &case.attempt_id,
    )?;
    let mut docker = Docker {
        output,
        journal: &mut journal,
        sequence: 0,
        cleaning_up: false,
        context: None,
        local_host: audio_enabled,
    };
    let mut container: Option<String> = None;
    let mut worker_started = false;
    let mut pending_container: Option<(String, String)> = None;
    let mut audio_session: Option<HostAudioSession> = None;
    let mut uncertain_audio_intent = false;
    let active = (|| -> Result<Outcome, Failure> {
        if let Some(phase) = audio_phase {
            docker
                .journal
                .record(
                    "runner",
                    "synthetic_audio_probe_scope",
                    &json!({
                        "phase": phase.name(),
                        "case_schedule_and_expectations_executed": false,
                        "product_client_executed": false
                    }),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
        }
        let startup = deadline(case.deadlines_ms.startup)?;
        let context = docker.command(&["context", "show"], startup)?;
        let context = context.trim();
        if context.is_empty() || context.contains('\n') {
            return Err(Failure::harness("Docker returned an invalid context name"));
        }
        if !audio_enabled && (context != "default" || std::env::var_os("DOCKER_HOST").is_none()) {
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
        let token = format!("{}-{suffix}", std::process::id());
        if audio_enabled {
            let session = match HostAudioSession::acquire(&token, &case.environment.image_sha256) {
                Ok(session) => session,
                Err(host_audio::AcquireFailure::Preflight(error)) => {
                    return Err(Failure::blocked(format!("host audio preflight: {error}")));
                }
                Err(host_audio::AcquireFailure::Intent(error)) => {
                    uncertain_audio_intent = true;
                    return Err(Failure::harness(format!(
                        "persist host audio intent: {error}"
                    )));
                }
            };
            audio_session = Some(session);
            let session = audio_session
                .as_ref()
                .expect("audio session was just acquired");
            docker
                .journal
                .record(
                    "runner",
                    "host_audio_intent",
                    &json!({
                        "intent": session.intent, "observation": session.observation
                    }),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
            session
                .activate()
                .map_err(|e| Failure::harness(format!("set loopback timer: {e}")))?;
            docker
                .journal
                .record(
                    "runner",
                    "host_audio_timer_set",
                    &json!({"timer_source": session.intent.target_timer}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
        }
        let name = audio_session.as_ref().map_or_else(
            || format!("rtjam-regression-{token}"),
            |session| session.intent.container_name.clone(),
        );
        docker
            .journal
            .record(
                "runner",
                "container_create_intent",
                &json!({"name": name, "owner": token}),
            )
            .map_err(|e| Failure::harness(e.to_string()))?;
        pending_container = Some((name.clone(), token.clone()));
        let mut create = vec![
            "create".to_owned(),
            "--pull".into(),
            "never".into(),
            "--name".into(),
            name.clone(),
            "--label".into(),
            format!("rtjam.regression.owner={token}"),
            "--network".into(),
            "none".into(),
            "--cap-drop".into(),
            "ALL".into(),
            "--security-opt".into(),
            "no-new-privileges".into(),
        ];
        if let Some(session) = &audio_session {
            create.extend([
                "--group-add".into(),
                session.observation.devices[0].group.to_string(),
            ]);
            for device in &session.observation.devices {
                create.extend(["--device".into(), device.path.clone()]);
            }
        }
        create.extend([
            "--entrypoint".into(),
            "/bin/sleep".into(),
            image.clone(),
            "infinity".into(),
        ]);
        let create_args: Vec<&str> = create.iter().map(String::as_str).collect();
        let created = docker.command(&create_args, startup)?;
        let id = created.trim().to_owned();
        if id.len() != 64 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(Failure::harness("Docker returned an invalid container ID"));
        }
        container = Some(id.clone());
        pending_container = None;
        let inspected = docker.command(&["container", "inspect", &id], startup)?;
        let value: Value =
            serde_json::from_str(&inspected).map_err(|e| Failure::harness(e.to_string()))?;
        inspect_isolation(
            &value,
            &image,
            audio_session.as_ref().map(|session| &session.observation),
        )?;
        docker
            .journal
            .record(
                "runner",
                "isolation_verified",
                &json!({"container_id": id, "network": "none", "mounts": [], "devices": audio_session.as_ref().map(|session| &session.observation.devices)}),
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
        if let Some(session) = &audio_session {
            for device in &session.observation.devices {
                docker.command(
                    &[
                        "exec",
                        &id,
                        "/usr/bin/test",
                        "-c",
                        &device.path,
                        "-a",
                        "-r",
                        &device.path,
                        "-a",
                        "-w",
                        &device.path,
                    ],
                    startup,
                )?;
            }
            docker
                .journal
                .record(
                    "runner",
                    "host_audio_devices_visible",
                    &json!({"count": session.observation.devices.len()}),
                )
                .map_err(|e| Failure::harness(e.to_string()))?;
        }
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
        let mut args = vec!["exec", &id, "/tmp/runner.bin"];
        if let Some(phase) = audio_phase {
            args.extend([
                "internal-audio-probe",
                "/tmp/case.json",
                "/tmp/worker",
                phase.name(),
            ]);
        } else {
            args.extend(["internal-worker", "/tmp/case.json", "/tmp/worker"]);
        }
        docker.command(&args, deadline(total)?)?;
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
    if uncertain_audio_intent {
        cleanup_errors.push("host audio intent persistence failed; inspect the recovery directory before another suite".into());
    }
    let uncertain_create = pending_container.is_some();
    let mut container_clear = container.is_none() && !uncertain_create;
    let mut allocated = container.is_some();
    let mut teardown = None;
    let mut audio_teardown_deadline = None;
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
        audio_teardown_deadline = teardown.as_ref().ok().copied();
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
                    Ok(list) if list.trim().is_empty() => {
                        container_clear = !uncertain_create;
                        docker.journal.record(
                            "runner",
                            "container_removed",
                            &json!({"container_id": id}),
                        )?
                    }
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
    if let Some(session) = audio_session {
        if container_clear {
            let end = match audio_teardown_deadline {
                Some(end) => Some(end),
                None => match deadline(case.deadlines_ms.teardown) {
                    Ok(end) => Some(end),
                    Err(error) => {
                        cleanup_errors.push(error.reason);
                        None
                    }
                },
            };
            match session.restore() {
                Ok(()) => docker.journal.record(
                    "runner",
                    "host_audio_restored",
                    &json!({"timer_source": ""}),
                )?,
                Err(error) => cleanup_errors.push(format!(
                    "host audio restoration: {error}; inspect recovery state"
                )),
            }
            if end.is_some_and(|end| Instant::now() >= end) {
                cleanup_errors.push("host audio teardown exceeded its deadline".into());
            }
        } else {
            cleanup_errors.push(
                "suite container absence was not established; host audio recovery intent retained"
                    .into(),
            );
        }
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
        assert!(inspect_isolation(&info, &image, None).is_ok());
        info[0]["HostConfig"]["NetworkMode"] = json!("host");
        assert!(inspect_isolation(&info, &image, None).is_err());
        info[0]["HostConfig"]["NetworkMode"] = json!("none");
        info[0]["Mounts"] = json!([{"Source": "/host"}]);
        assert!(inspect_isolation(&info, &image, None).is_err());
        info[0]["Mounts"] = json!([]);
        info[0]["Image"] = json!("sha256:different");
        assert!(inspect_isolation(&info, &image, None).is_err());
    }

    #[test]
    fn audio_isolation_requires_exact_devices_and_group() {
        let image = format!("sha256:{}", "a".repeat(64));
        let audio = VirtualAudioObservation {
            loopback_card: 1,
            dummy_card: 2,
            timer_source: String::new(),
            dummy_hrtimer: true,
            devices: vec![crate::audio_host::Device {
                path: "/dev/snd/controlC1".into(),
                major: 116,
                minor: 32,
                group: 29,
            }],
            pcm_owner_check: "test".into(),
        };
        let mut info = json!([{
            "Image": image,
            "HostConfig": {
                "NetworkMode": "none", "Privileged": false, "CapDrop": ["ALL"],
                "Devices": [{"PathOnHost": "/dev/snd/controlC1", "PathInContainer": "/dev/snd/controlC1", "CgroupPermissions": "rwm"}],
                "GroupAdd": ["29"]
            },
            "Mounts": []
        }]);
        assert!(inspect_isolation(&info, &image, Some(&audio)).is_ok());
        info[0]["HostConfig"]["Devices"][0]["PathOnHost"] = json!("/dev/snd/controlC0");
        assert!(inspect_isolation(&info, &image, Some(&audio)).is_err());
        info[0]["HostConfig"]["Devices"][0]["PathOnHost"] = json!("/dev/snd/controlC1");
        info[0]["HostConfig"]["GroupAdd"] = json!(["30"]);
        assert!(inspect_isolation(&info, &image, Some(&audio)).is_err());
    }

    #[test]
    fn recovery_never_removes_an_unrelated_container() {
        let intent = crate::lease::Intent::new("run-1", &"a".repeat(64), "").unwrap();
        let mut info = json!([{
            "Name": "/rtjam-regression-run-1",
            "Image": format!("sha256:{}", "a".repeat(64)),
            "Config": {"Labels": {"rtjam.regression.owner": "run-1"}}
        }]);
        assert!(verify_recovery_container(&info, &intent).is_ok());
        info[0]["Config"]["Labels"]["rtjam.regression.owner"] = json!("another-run");
        assert!(verify_recovery_container(&info, &intent).is_err());
        info[0]["Config"]["Labels"]["rtjam.regression.owner"] = json!("run-1");
        info[0]["Name"] = json!("/other");
        assert!(verify_recovery_container(&info, &intent).is_err());
        info[0]["Name"] = json!("/rtjam-regression-run-1");
        info[0]["Image"] = json!("sha256:other");
        assert!(verify_recovery_container(&info, &intent).is_err());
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
