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
use std::io::{self, BufRead, BufReader, Read};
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
    reporting_errors: Vec<String>,
}

impl Docker<'_> {
    fn command(&mut self, args: &[&str], deadline: Instant) -> Result<String, Failure> {
        if self.cleaning_up {
            return self.cleanup_command(args, deadline);
        }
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

    fn record_cleanup(&mut self, event: &str, details: &Value) {
        if let Err(error) = self.journal.record("runner", event, details) {
            self.reporting_errors.push(format!("{event}: {error}"));
        }
    }

    fn cleanup_command(&mut self, args: &[&str], deadline: Instant) -> Result<String, Failure> {
        if Instant::now() >= deadline {
            return Err(Failure::harness(
                "cleanup command deadline expired before launch",
            ));
        }
        self.sequence += 1;
        let label = format!("docker-{:02}", self.sequence);
        let mut command = Command::new("docker");
        if self.local_host {
            command.args(["--host", "unix:///var/run/docker.sock"]);
            command
                .env_remove("DOCKER_CONTEXT")
                .env_remove("DOCKER_HOST");
        } else if let Some(context) = &self.context {
            command.env("DOCKER_CONTEXT", context);
        }
        let mut child = command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Failure::harness(format!("start cleanup Docker command: {e}")))?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let out_reader = thread::spawn(move || read_cleanup_output(stdout));
        let err_reader = thread::spawn(move || read_cleanup_output(stderr));
        let status = loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| Failure::harness(e.to_string()))?
            {
                break status;
            }
            if Instant::now() >= deadline {
                child
                    .kill()
                    .map_err(|e| Failure::harness(format!("kill cleanup command: {e}")))?;
                child
                    .wait()
                    .map_err(|e| Failure::harness(format!("reap cleanup command: {e}")))?;
                return Err(Failure::harness(format!(
                    "Docker {label} cleanup deadline expired"
                )));
            }
            thread::sleep(
                Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())),
            );
        };
        let out = finish_cleanup_output(out_reader, deadline, "stdout")?;
        let err = finish_cleanup_output(err_reader, deadline, "stderr")?;
        for (suffix, bytes) in [("stdout", &out), ("stderr", &err)] {
            let path = self.output.join(format!("{label}-{suffix}"));
            if let Err(error) = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .and_then(|mut file| std::io::Write::write_all(&mut file, bytes))
            {
                self.reporting_errors
                    .push(format!("{label} {suffix}: {error}"));
            }
        }
        self.record_cleanup(
            "docker_command",
            &json!({
                "args": args, "status": status.code(),
                "stdout": format!("{label}-stdout"), "stderr": format!("{label}-stderr")
            }),
        );
        let out = String::from_utf8(out).map_err(|e| Failure::harness(e.to_string()))?;
        let err = String::from_utf8(err).map_err(|e| Failure::harness(e.to_string()))?;
        if !status.success() {
            return Err(Failure::harness(format!(
                "Docker command failed ({status}): {}",
                err.trim()
            )));
        }
        Ok(out)
    }
}

fn read_cleanup_output(mut reader: impl Read) -> io::Result<Vec<u8>> {
    const LIMIT: usize = 1024 * 1024;
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    let mut overflow = false;
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        let keep = n.min(LIMIT.saturating_sub(output.len()));
        output.extend_from_slice(&buffer[..keep]);
        overflow |= keep != n;
    }
    if overflow {
        return Err(io::Error::other("cleanup command output exceeds limit"));
    }
    Ok(output)
}

fn finish_cleanup_output(
    reader: thread::JoinHandle<io::Result<Vec<u8>>>,
    deadline: Instant,
    stream: &str,
) -> Result<Vec<u8>, Failure> {
    while !reader.is_finished() {
        if Instant::now() >= deadline {
            return Err(Failure::harness(format!(
                "cleanup {stream} reader deadline expired"
            )));
        }
        thread::sleep(
            Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    reader
        .join()
        .map_err(|_| Failure::harness(format!("cleanup {stream} reader panicked")))?
        .map_err(|e| Failure::harness(format!("read cleanup {stream}: {e}")))
}

fn restore_audio_if_safe(
    container_clear: bool,
    restore: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    if !container_clear {
        return Err(io::Error::other(
            "suite container absence was not established; host audio recovery intent retained",
        ));
    }
    restore()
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
        ("artifact.bin", 0o755),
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
    network_probe: bool,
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
    let additions = host["CapAdd"].as_array();
    if network_probe {
        if container["Config"]["User"].as_str() != Some("65534:65534")
            || !additions.is_some_and(|caps| {
                caps.len() == 1 && matches!(caps[0].as_str(), Some("NET_ADMIN" | "CAP_NET_ADMIN"))
            })
            || !host["SecurityOpt"].as_array().is_some_and(|options| {
                options.iter().any(|option| {
                    matches!(
                        option.as_str(),
                        Some("no-new-privileges" | "no-new-privileges:true")
                    )
                })
            })
        {
            return Err(Failure::blocked(
                "network probe capabilities or user differ from the requested isolation",
            ));
        }
    } else if !(host["CapAdd"].is_null() || additions.is_some_and(Vec::is_empty)) {
        return Err(Failure::blocked("unexpected container capabilities"));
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

fn validate_network_topology(
    links: &Value,
    ipv4_routes: &Value,
    ipv6_routes: &Value,
    mac: &str,
) -> Result<(), Failure> {
    let links = links
        .as_array()
        .ok_or_else(|| Failure::blocked("invalid network address inspection"))?;
    if links.len() != 3 {
        return Err(Failure::blocked(
            "network namespace has unexpected interfaces",
        ));
    }
    let find = |name: &str| {
        links
            .iter()
            .find(|link| link["ifname"].as_str() == Some(name))
    };
    let loopback = find("lo").ok_or_else(|| Failure::blocked("loopback interface is missing"))?;
    let loopback_addresses = loopback["addr_info"]
        .as_array()
        .ok_or_else(|| Failure::blocked("loopback addresses are unavailable"))?;
    if loopback["link_type"] != "loopback"
        || loopback["address"] != "00:00:00:00:00:00"
        || !loopback["flags"]
            .as_array()
            .is_some_and(|flags| flags.iter().any(|flag| flag == "UP"))
        || !loopback_addresses.iter().any(|address| {
            address["family"] == "inet"
                && address["local"] == "127.0.0.1"
                && address["prefixlen"] == 8
        })
        || loopback_addresses.iter().any(|address| {
            !matches!(
                (
                    address["family"].as_str(),
                    address["local"].as_str(),
                    address["prefixlen"].as_u64()
                ),
                (Some("inet"), Some("127.0.0.1"), Some(8))
                    | (Some("inet6"), Some("::1"), Some(128))
            )
        })
    {
        return Err(Failure::blocked(
            "loopback interface has unexpected addresses",
        ));
    }
    for (name, peer) in [("rtjam0", "rtjam1"), ("rtjam1", "rtjam0")] {
        let link = find(name).ok_or_else(|| Failure::blocked("test interface is missing"))?;
        let peer_link =
            find(peer).ok_or_else(|| Failure::blocked("test interface peer is missing"))?;
        let peer_matches = link["link"].as_str() == Some(peer)
            || (link["link_index"].as_u64().is_some()
                && link["link_index"] == peer_link["ifindex"]);
        if !peer_matches
            || link["linkinfo"]["info_kind"] != "veth"
            || link["link_type"] != "ether"
            || link["address"].as_str() != Some(mac)
            || !link["link_netnsid"].is_null()
            || !link["master"].is_null()
            || !link["flags"]
                .as_array()
                .is_some_and(|flags| !flags.iter().any(|flag| flag == "UP"))
            || !link["addr_info"].as_array().is_some_and(Vec::is_empty)
        {
            return Err(Failure::blocked(
                "test interfaces are not an inactive local pair",
            ));
        }
    }
    for (routes, ipv6) in [(ipv4_routes, false), (ipv6_routes, true)] {
        let routes = routes
            .as_array()
            .ok_or_else(|| Failure::blocked("invalid network route inspection"))?;
        if routes.iter().any(|route| {
            route["dev"] != "lo"
                || !route["gateway"].is_null()
                || !route["via"].is_null()
                || if ipv6 {
                    route["type"] != "local" || route["dst"] != "::1"
                } else {
                    !matches!(route["type"].as_str(), Some("local" | "broadcast"))
                        || !matches!(
                            route["dst"].as_str(),
                            Some("127.0.0.0/8" | "127.0.0.1" | "127.255.255.255")
                        )
                }
        }) {
            return Err(Failure::blocked(
                "network namespace has a non-loopback route",
            ));
        }
    }
    Ok(())
}

fn provision_network(
    docker: &mut Docker<'_>,
    container: &str,
    mac: &str,
    startup: Instant,
) -> Result<(), Failure> {
    docker
        .command(
            &["exec", container, "/usr/bin/test", "-d", "/sys/module/veth"],
            startup,
        )
        .map_err(|error| {
            if error.code == ResultCode::CaseTimeout || CANCELLED.load(Ordering::SeqCst) {
                error
            } else {
                Failure::blocked(format!(
                    "veth driver not observed; refusing host module autoload: {}",
                    error.reason
                ))
            }
        })?;
    docker.command(
        &[
            "exec",
            "--user",
            "0:0",
            container,
            "/usr/sbin/ip",
            "link",
            "add",
            "name",
            "rtjam0",
            "address",
            mac,
            "type",
            "veth",
            "peer",
            "name",
            "rtjam1",
            "address",
            mac,
        ],
        startup,
    )?;
    let inspect = |docker: &mut Docker<'_>, args: &[&str]| -> Result<Value, Failure> {
        let mut command = vec!["exec", container, "/usr/sbin/ip", "-j"];
        command.extend_from_slice(args);
        let output = docker.command(&command, startup)?;
        serde_json::from_str(&output)
            .map_err(|error| Failure::harness(format!("invalid ip JSON: {error}")))
    };
    let links = inspect(docker, &["-details", "address", "show"])?;
    let ipv4 = inspect(docker, &["-4", "route", "show", "table", "all"])?;
    let ipv6 = inspect(docker, &["-6", "route", "show", "table", "all"])?;
    validate_network_topology(&links, &ipv4, &ipv6, mac)?;
    let result = docker.command(
        &[
            "exec",
            container,
            "/tmp/runner.bin",
            "internal-verify-mac",
            "/tmp/case.json",
        ],
        startup,
    )?;
    let result: Value = serde_json::from_str(&result)
        .map_err(|error| Failure::harness(format!("invalid MAC verification result: {error}")))?;
    if result["reference_selected_mac"].as_str() != Some(mac) {
        return Err(Failure::blocked(
            "reference MAC selection differs from the case",
        ));
    }
    docker
        .journal
        .record(
            "runner",
            "network_identity_verified",
            &json!({"selected_mac": mac, "links": links, "ipv4_routes": ipv4, "ipv6_routes": ipv6,
            "client_executed": false}),
        )
        .map_err(|error| Failure::harness(format!("journal network identity: {error}")))?;
    Ok(())
}

/// Run a fixture-only case in a disposable, device-free Docker container.
pub fn run(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
) -> io::Result<TerminalResult> {
    run_mode(input, output, manifest, artifact, false, None, false, false)
}

/// Prove a synthetic MAC and loopback-only topology without running the product.
pub fn run_network_probe(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
) -> io::Result<TerminalResult> {
    run_mode(input, output, manifest, artifact, false, None, true, false)
}

/// Run a fixture-only, single-case audio suite on the local Docker host.
pub fn run_audio(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
) -> io::Result<TerminalResult> {
    host_audio::require_root()?;
    run_mode(input, output, manifest, artifact, true, None, false, false)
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
    run_mode(
        input,
        output,
        manifest,
        artifact,
        true,
        Some(phase),
        false,
        false,
    )
}

/// Exercise the audio probe with the isolated synthetic network identity.
pub fn run_network_audio_probe(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
    phase: Phase,
) -> io::Result<TerminalResult> {
    host_audio::require_root()?;
    run_mode(
        input,
        output,
        manifest,
        artifact,
        true,
        Some(phase),
        true,
        false,
    )
}

/// Run the narrowly scoped experimental real-client duration case.
pub fn run_client_probe(
    input: &[u8],
    output: &Path,
    manifest: &Path,
    artifact: &Path,
) -> io::Result<TerminalResult> {
    host_audio::require_root()?;
    run_mode(input, output, manifest, artifact, true, None, true, true)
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
        reporting_errors: Vec::new(),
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
    docker.record_cleanup(
        "recovery_intent",
        &json!({"intent": intent, "confirm_absent": confirm_absent}),
    );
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
            docker.record_cleanup("recovery_container_removed", &json!({"container_id": id}));
        } else if host_audio::current_timer().map_err(|e| Failure::harness(e.to_string()))?
            == intent.target_timer
            && !confirm_absent
        {
            return Err(Failure::harness("container is absent while the timer is active; confirm no Docker create is in flight before using --confirm-absent"));
        }
        host_audio::complete_recovery(lease, &intent)
            .map_err(|e| Failure::harness(format!("restore audio state: {e}")))?;
        docker.record_cleanup(
            "host_audio_restored",
            &json!({"timer_source": intent.previous_timer}),
        );
        Ok(())
    })();
    if !docker.reporting_errors.is_empty() {
        return Err(io::Error::other(format!(
            "recovery reporting failed: {}; recovery outcome: {}",
            docker.reporting_errors.join("; "),
            recovery
                .as_ref()
                .map(|_| "completed".to_owned())
                .unwrap_or_else(|e| e.reason.clone())
        )));
    }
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
    network_probe: bool,
    client_probe: bool,
) -> io::Result<TerminalResult> {
    let case = Case::from_json(input).map_err(io::Error::other)?;
    let blockers = if client_probe {
        case.client_probe_blockers()
    } else {
        case.execution_blockers()
    };
    if !blockers.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            blockers.join("; "),
        ));
    }
    fs::DirBuilder::new().mode(0o700).create(output)?;
    let mut journal = Journal::create(
        &output.join("journal.jsonl"),
        if client_probe {
            "client-probe"
        } else if audio_phase.is_some() {
            "audio-probe"
        } else if network_probe {
            "network-probe"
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
        reporting_errors: Vec::new(),
    };
    let mut container: Option<String> = None;
    let mut worker_started = false;
    let mut pending_container: Option<(String, String)> = None;
    let mut audio_session: Option<HostAudioSession> = None;
    let mut uncertain_audio_intent = false;
    let active = (|| -> Result<Outcome, Failure> {
        if network_probe && !client_probe {
            docker
                .journal
                .record(
                    "runner",
                    "network_identity_probe_scope",
                    &json!({"product_client_executed": false, "synthetic_process_only": true}),
                )
                .map_err(|error| Failure::harness(error.to_string()))?;
        }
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
                    "runner": runner_blob, "synthetic_process_only": !client_probe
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
        if network_probe {
            create.extend([
                "--cap-add".into(),
                "NET_ADMIN".into(),
                "--user".into(),
                "65534:65534".into(),
            ]);
        }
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
            network_probe,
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
        if network_probe {
            provision_network(&mut docker, &id, &case.environment.synthetic_mac, startup)?;
        }
        let total = case
            .deadlines_ms
            .startup
            .checked_add(case.deadlines_ms.scenario)
            .and_then(|v| v.checked_add(case.deadlines_ms.observation))
            .and_then(|v| v.checked_add(case.deadlines_ms.teardown))
            .ok_or_else(|| Failure::harness("worker deadline overflow"))?;
        worker_started = true;
        let phase_name = audio_phase.map(Phase::name);
        let mut args = vec!["exec", &id, "/tmp/runner.bin"];
        if let Some(phase) = &phase_name {
            args.extend([
                "internal-audio-probe",
                "/tmp/case.json",
                "/tmp/worker",
                phase.as_str(),
            ]);
        } else if client_probe {
            args.extend(["internal-client-worker", "/tmp/case.json", "/tmp/worker"]);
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
            let collected = collect_worker(
                &mut docker,
                &id,
                deadline(case.deadlines_ms.observation),
                &case,
                &digest(input),
                client_probe,
                audio_phase,
            );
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
                    docker.record_cleanup(
                        "evidence_collection_failed",
                        &json!({"reason": e.reason, "prior_outcome": primary}),
                    );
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
                        docker.record_cleanup("container_removed", &json!({"container_id": id}));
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
            match restore_audio_if_safe(container_clear, || session.restore()) {
                Ok(()) => {
                    docker.record_cleanup("host_audio_restored", &json!({"timer_source": ""}))
                }
                Err(error) => cleanup_errors.push(format!(
                    "host audio restoration: {error}; inspect recovery state"
                )),
            }
            if end.is_some_and(|end| Instant::now() >= end) {
                cleanup_errors.push("host audio teardown exceeded its deadline".into());
            }
        } else {
            let error = restore_audio_if_safe(container_clear, || session.restore())
                .expect_err("container absence was not established");
            cleanup_errors.push(error.to_string());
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
    if !docker.reporting_errors.is_empty() {
        return Err(io::Error::other(format!(
            "cleanup reporting failed: {}; primary outcome: {}; cleanup: {}",
            docker.reporting_errors.join("; "),
            serde_json::to_string(&primary)?,
            serde_json::to_string(&cleanup)?
        )));
    }
    let summary = format!(
        "primary outcome: {}; cleanup: {}",
        serde_json::to_string(&primary)?,
        serde_json::to_string(&cleanup)?
    );
    docker.journal.finish(primary, cleanup).map_err(|error| {
        io::Error::other(format!("terminal journal write failed: {error}; {summary}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_restoration_requires_confirmed_container_absence() {
        let mut restored = false;
        let error = restore_audio_if_safe(false, || {
            restored = true;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("recovery intent retained"));
        assert!(!restored);
        restore_audio_if_safe(true, || {
            restored = true;
            Ok(())
        })
        .unwrap();
        assert!(restored);
    }

    #[test]
    fn poisoned_journal_does_not_prevent_cleanup_command() {
        const CHILD: &str = "RTJAM_CLEANUP_JOURNAL_TEST";
        if let Some(root) = std::env::var_os(CHILD) {
            let root = Path::new(&root);
            let mut journal =
                Journal::create(&root.join("journal.jsonl"), "test", "test", "test").unwrap();
            journal.poison_for_test();
            let mut docker = Docker {
                output: root,
                journal: &mut journal,
                sequence: 0,
                cleaning_up: true,
                context: None,
                local_host: false,
                reporting_errors: Vec::new(),
            };
            docker.record_cleanup("cleanup_started", &json!({}));
            assert!(docker
                .command(
                    &["rm", "--force", "owned-id"],
                    Instant::now() + Duration::from_secs(2)
                )
                .is_ok());
            assert!(!docker.reporting_errors.is_empty());
            assert!(root.join("removed").exists());
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "rtjam-journal-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let docker = root.join("docker");
        fs::write(
            &docker,
            format!(
                "#!/bin/sh\nprintf removed > '{}'\n",
                root.join("removed").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o700)).unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "supervisor::tests::poisoned_journal_does_not_prevent_cleanup_command",
            ])
            .env(CHILD, &root)
            .env("PATH", &root)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn imported_pass_requires_bound_transcript_and_case_evidence() {
        let root = std::env::temp_dir().join(format!(
            "rtjam-import-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let mut descriptor: Value =
            serde_json::from_slice(include_bytes!("../examples/duration-hold.json")).unwrap();
        descriptor["schedule"]["release"]["milliseconds"] = json!(30);
        descriptor["schedule"]["release"]["tolerance_ms"] = json!(1000);
        let bytes = serde_json::to_vec(&descriptor).unwrap();
        let case = Case::from_json(&bytes).unwrap();
        let worker_dir = root.join("worker");
        fs::create_dir(&worker_dir).unwrap();
        struct TestTranscript(Vec<WorkerEvent>);
        impl crate::fixture_selftest::Recorder for TestTranscript {
            fn record(&mut self, actor: &str, event_type: &str, details: &Value) -> io::Result<()> {
                self.0.push(WorkerEvent {
                    actor: actor.into(),
                    event_type: event_type.into(),
                    details: details.clone(),
                    worker_monotonic_ns: 0,
                });
                Ok(())
            }
        }
        let mut recorder = TestTranscript(Vec::new());
        let (outcome, cleanup) = crate::fixture_selftest::execute(
            &case,
            &worker_dir,
            &mut recorder,
            Instant::now(),
            false,
        )
        .unwrap();
        let original: Vec<u8> = recorder
            .0
            .iter()
            .flat_map(|event| {
                let mut line = serde_json::to_vec(event).unwrap();
                line.push(b'\n');
                line
            })
            .collect();
        fs::write(worker_dir.join("worker-events.jsonl"), &original).unwrap();
        let mut result = WorkerResult {
            outcome,
            cleanup,
            case_id: case.case_id.clone(),
            attempt_id: case.attempt_id.clone(),
            case_sha256: digest(&bytes),
            audio_phase: None,
            transcript: RawEvidence {
                id: "worker-events.jsonl".into(),
                sha256: digest(&original),
                byte_count: original.len() as u64,
            },
        };
        assert_eq!(result.outcome.code, ResultCode::Passed);
        assert!(validate_worker_evidence(
            &worker_dir,
            &result,
            &case,
            &digest(&bytes),
            false,
            None
        )
        .is_ok());
        result.audio_phase = Some(Phase::Sequence.name());
        assert!(validate_worker_evidence(
            &worker_dir,
            &result,
            &case,
            &digest(&bytes),
            false,
            Some(Phase::Sequence)
        )
        .is_err());
        result.audio_phase = None;

        let transcript_path = worker_dir.join("worker-events.jsonl");
        fs::write(&transcript_path, b"").unwrap();
        assert!(validate_worker_evidence(
            &worker_dir,
            &result,
            &case,
            &digest(&bytes),
            false,
            None
        )
        .is_err());
        fs::write(&transcript_path, &original).unwrap();
        result.attempt_id = "wrong-attempt".into();
        assert!(validate_worker_evidence(
            &worker_dir,
            &result,
            &case,
            &digest(&bytes),
            false,
            None
        )
        .is_err());
        result.attempt_id = case.attempt_id.clone();
        assert!(validate_worker_evidence(
            &worker_dir,
            &result,
            &case,
            &digest(b"different case"),
            false,
            None
        )
        .is_err());
        let raw_path = worker_dir.join("response.bin");
        let raw = fs::read(&raw_path).unwrap();
        fs::remove_file(&raw_path).unwrap();
        assert!(validate_worker_evidence(
            &worker_dir,
            &result,
            &case,
            &digest(&bytes),
            false,
            None
        )
        .is_err());
        fs::write(&raw_path, raw).unwrap();
        let filtered: Vec<_> = String::from_utf8(original)
            .unwrap()
            .lines()
            .filter(|line| !line.contains("\"http_response_released\""))
            .map(|line| format!("{line}\n"))
            .collect();
        let altered = filtered.concat().into_bytes();
        fs::write(&transcript_path, &altered).unwrap();
        result.transcript.sha256 = digest(&altered);
        result.transcript.byte_count = altered.len() as u64;
        assert!(validate_worker_evidence(
            &worker_dir,
            &result,
            &case,
            &digest(&bytes),
            false,
            None
        )
        .is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn client_case_evidence_rejects_missing_or_reordered_status_and_faults() {
        let event = |event_type: &str, details: Value| WorkerEvent {
            actor: "ws".into(),
            event_type: event_type.into(),
            details,
            worker_monotonic_ns: 0,
        };
        let status =
            Case::from_json(include_bytes!("../examples/client-metronome-status.json")).unwrap();
        let mut events = vec![
            event(
                "telemetry",
                json!({
                    "source_monotonic_ns": 10,
                    "message": {"speaker": "UnitChatRobot", "levelEvent": {"metronomeMute": true}}
                }),
            ),
            event(
                "fixture_event",
                json!({
                    "source_monotonic_ns": 20,
                    "event": {"kind": "websocket_message_sent", "correlation_id": "metronome-unmute"}
                }),
            ),
            event(
                "telemetry",
                json!({
                    "source_monotonic_ns": 30,
                    "message": {"speaker": "UnitChatRobot", "levelEvent": {"metronomeMute": false}}
                }),
            ),
            event(
                "status_verified",
                json!({
                    "baseline_source_monotonic_ns": 10,
                    "command_source_monotonic_ns": 20,
                    "status_source_monotonic_ns": 30
                }),
            ),
        ];
        assert!(validate_client_case_events(&status, &events).is_ok());
        events[2].details["source_monotonic_ns"] = json!(15);
        assert!(validate_client_case_events(&status, &events).is_err());
        events[2].details["source_monotonic_ns"] = json!(30);
        events.remove(0);
        assert!(validate_client_case_events(&status, &events).is_err());

        let interruption = Case::from_json(include_bytes!(
            "../examples/client-stream-interruption.json"
        ))
        .unwrap();
        let names = [
            "mute_status",
            "replies_paused",
            "remote_absent",
            "replies_resumed",
            "remote_returned",
            "stream_verified",
        ];
        let mut events: Vec<_> = names.iter().map(|name| event(name, json!({}))).collect();
        assert!(validate_client_case_events(&interruption, &events).is_ok());
        events.swap(2, 3);
        assert!(validate_client_case_events(&interruption, &events).is_err());
        events.swap(2, 3);
        events.remove(1);
        assert!(validate_client_case_events(&interruption, &events).is_err());
    }

    #[test]
    fn identity_stages_verified_artifact_as_executable() {
        let root = std::env::temp_dir().join(format!(
            "rtjam-identity-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let output = root.join("output");
        fs::create_dir(&output).unwrap();
        let artifact = b"reference executable";
        fs::write(root.join("reference"), artifact).unwrap();
        let manifest = serde_json::to_vec(&json!({
            "artifact_role": "reference",
            "artifact": {"path": "reference", "sha256": digest(artifact)}
        }))
        .unwrap();
        fs::write(root.join("manifest.json"), &manifest).unwrap();
        let mut descriptor: Value =
            serde_json::from_slice(include_bytes!("../examples/duration-hold.json")).unwrap();
        descriptor["artifact"]["manifest_sha256"] = json!(digest(&manifest));
        let input = serde_json::to_vec(&descriptor).unwrap();
        let case = Case::from_json(&input).unwrap();
        let (_, _, staged, _) = identity(
            &case,
            &output,
            &input,
            &root.join("manifest.json"),
            &root.join("reference"),
        )
        .unwrap_or_else(|failure| panic!("{}", failure.reason));
        verify_blob(&output, &staged).unwrap();
        assert_eq!(
            fs::metadata(output.join("artifact.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        for file in ["artifact.bin", "case.json", "manifest.json", "runner.bin"] {
            fs::remove_file(output.join(file)).unwrap();
        }
        fs::remove_dir(output).unwrap();
        fs::remove_file(root.join("reference")).unwrap();
        fs::remove_file(root.join("manifest.json")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn isolation_requires_the_declared_image_and_no_host_resources() {
        let image = format!("sha256:{}", "a".repeat(64));
        let mut info = json!([{
            "Image": image,
            "HostConfig": {"NetworkMode": "none", "Privileged": false, "Devices": null, "CapDrop": ["ALL"]},
            "Mounts": []
        }]);
        assert!(inspect_isolation(&info, &image, None, false).is_ok());
        info[0]["HostConfig"]["NetworkMode"] = json!("host");
        assert!(inspect_isolation(&info, &image, None, false).is_err());
        info[0]["HostConfig"]["NetworkMode"] = json!("none");
        info[0]["Mounts"] = json!([{"Source": "/host"}]);
        assert!(inspect_isolation(&info, &image, None, false).is_err());
        info[0]["Mounts"] = json!([]);
        info[0]["Image"] = json!("sha256:different");
        assert!(inspect_isolation(&info, &image, None, false).is_err());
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
        assert!(inspect_isolation(&info, &image, Some(&audio), false).is_ok());
        info[0]["Config"] = json!({"User": "65534:65534"});
        info[0]["HostConfig"]["CapAdd"] = json!(["NET_ADMIN"]);
        info[0]["HostConfig"]["SecurityOpt"] = json!(["no-new-privileges"]);
        assert!(inspect_isolation(&info, &image, Some(&audio), true).is_ok());
        info[0]["HostConfig"]["Devices"][0]["PathOnHost"] = json!("/dev/snd/controlC0");
        assert!(inspect_isolation(&info, &image, Some(&audio), true).is_err());
        info[0]["HostConfig"]["Devices"][0]["PathOnHost"] = json!("/dev/snd/controlC1");
        info[0]["HostConfig"]["GroupAdd"] = json!(["30"]);
        assert!(inspect_isolation(&info, &image, Some(&audio), true).is_err());
    }

    #[test]
    fn network_probe_requires_only_net_admin_and_unprivileged_actor() {
        let image = format!("sha256:{}", "a".repeat(64));
        let mut info = json!([{
            "Image": image, "Config": {"User": "65534:65534"}, "Mounts": [],
            "HostConfig": {
                "NetworkMode": "none", "Privileged": false, "Devices": null,
                "CapDrop": ["ALL"], "CapAdd": ["CAP_NET_ADMIN"],
                "SecurityOpt": ["no-new-privileges"]
            }
        }]);
        assert!(inspect_isolation(&info, &image, None, true).is_ok());
        assert!(inspect_isolation(&info, &image, None, false).is_err());
        info[0]["Config"]["User"] = json!("0:0");
        assert!(inspect_isolation(&info, &image, None, true).is_err());
        info[0]["Config"]["User"] = json!("65534:65534");
        info[0]["HostConfig"]["CapAdd"] = json!(["CAP_NET_ADMIN", "CAP_SYS_ADMIN"]);
        assert!(inspect_isolation(&info, &image, None, true).is_err());
        info[0]["HostConfig"]["CapAdd"] = json!(["CAP_NET_ADMIN"]);
        info[0]["HostConfig"]["SecurityOpt"] = json!([]);
        assert!(inspect_isolation(&info, &image, None, true).is_err());
    }

    #[test]
    fn network_topology_rejects_external_interfaces_and_routes() {
        let mac = "02:00:00:00:00:01";
        let links = json!([
            {"ifname":"lo","link_type":"loopback","address":"00:00:00:00:00:00","flags":["UP"],"addr_info":[
                {"family":"inet","local":"127.0.0.1","prefixlen":8},
                {"family":"inet6","local":"::1","prefixlen":128}]},
            {"ifindex":2,"ifname":"rtjam0","link":"rtjam1","linkinfo":{"info_kind":"veth"},"link_type":"ether","address":mac,"flags":[],"addr_info":[]},
            {"ifindex":3,"ifname":"rtjam1","link":"rtjam0","linkinfo":{"info_kind":"veth"},"link_type":"ether","address":mac,"flags":[],"addr_info":[]}
        ]);
        let ipv4 = json!([{"type":"local","dst":"127.0.0.1","dev":"lo"}]);
        let ipv6 = json!([{"type":"local","dst":"::1","dev":"lo"}]);
        assert!(validate_network_topology(&links, &ipv4, &ipv6, mac).is_ok());
        let mut outside = links.clone();
        outside[1]["link"] = json!("lo");
        assert!(validate_network_topology(&outside, &ipv4, &ipv6, mac).is_err());
        outside = links.clone();
        outside[1]["link_netnsid"] = json!(0);
        assert!(validate_network_topology(&outside, &ipv4, &ipv6, mac).is_err());
        outside = links.clone();
        outside[1]["address"] = json!("02:00:00:00:00:02");
        assert!(validate_network_topology(&outside, &ipv4, &ipv6, mac).is_err());
        outside = links.clone();
        outside[1]["flags"] = json!(["UP"]);
        assert!(validate_network_topology(&outside, &ipv4, &ipv6, mac).is_err());
        outside = links.clone();
        outside[1]["addr_info"] = json!([{"family":"inet","local":"10.0.0.2","prefixlen":24}]);
        assert!(validate_network_topology(&outside, &ipv4, &ipv6, mac).is_err());
        outside = links.clone();
        outside
            .as_array_mut()
            .unwrap()
            .push(json!({"ifname":"eth0"}));
        assert!(validate_network_topology(&outside, &ipv4, &ipv6, mac).is_err());
        let mut routes = ipv4.clone();
        routes
            .as_array_mut()
            .unwrap()
            .push(json!({"dst":"default","dev":"rtjam0","gateway":"10.0.0.1"}));
        assert!(validate_network_topology(&links, &routes, &ipv6, mac).is_err());
        let mut routes = ipv6.clone();
        routes
            .as_array_mut()
            .unwrap()
            .push(json!({"dst":"default","dev":"lo","type":"unicast"}));
        assert!(validate_network_topology(&links, &ipv4, &routes, mac).is_err());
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
    case: &Case,
    case_sha256: &str,
    client_probe: bool,
    audio_phase: Option<Phase>,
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
    let result: WorkerResult = serde_json::from_slice(
        &fs::read(worker_dir.join("worker-result.json"))
            .map_err(|e| Failure::harness(format!("read worker result: {e}")))?,
    )
    .map_err(|e| Failure::harness(format!("invalid worker result: {e}")))?;
    let events = validate_worker_evidence(
        &worker_dir,
        &result,
        case,
        case_sha256,
        client_probe,
        audio_phase,
    )?;
    for event in events {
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
    Ok(result)
}

fn validate_worker_evidence(
    worker_dir: &Path,
    result: &WorkerResult,
    case: &Case,
    case_sha256: &str,
    client_probe: bool,
    audio_phase: Option<Phase>,
) -> Result<Vec<WorkerEvent>, Failure> {
    if result.case_id != case.case_id
        || result.attempt_id != case.attempt_id
        || result.case_sha256 != case_sha256
        || result.audio_phase != audio_phase.map(Phase::name)
        || result.transcript.id != "worker-events.jsonl"
    {
        return Err(Failure::harness("worker result identity mismatch"));
    }
    verify_blob(worker_dir, &result.transcript)
        .map_err(|e| Failure::harness(format!("verify worker transcript: {e}")))?;
    let transcript = File::open(worker_dir.join("worker-events.jsonl"))
        .map_err(|e| Failure::harness(format!("read worker events: {e}")))?;
    let mut events = Vec::new();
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
        events.push(event);
    }
    if result.outcome.code == ResultCode::Passed {
        if !matches!(result.cleanup, Cleanup::Verified) || events.is_empty() {
            return Err(Failure::harness(
                "passed worker lacks verified cleanup or transcript",
            ));
        }
        if let Some(phase) = audio_phase {
            let has_event = |kind: &str| events.iter().any(|entry| entry.event_type == kind);
            let has_raw = |kind: &str| {
                events.iter().any(|entry| {
                    entry.event_type == kind
                        && entry.details.get("raw").is_some_and(|raw| !raw.is_null())
                })
            };
            let complete = match phase {
                Phase::ParametersExact => {
                    events
                        .iter()
                        .filter(|entry| entry.event_type == "pcm_parameters")
                        .count()
                        >= 4
                }
                Phase::CaseFixture
                | Phase::CaseFixturePrefill
                | Phase::CaseFixtureDelay
                | Phase::CaseFixturePrefillDelay
                | Phase::CaseFixtureSetupDelay
                | Phase::CaseFixtureSeparateClock
                | Phase::CaseFixtureSeparateClockDelay
                | Phase::CaseFixtureOpenObservation
                | Phase::CaseStudy { .. } => {
                    has_event("case_fixture_probe")
                        && has_raw("fixture_capture")
                        && has_raw("peer_capture")
                }
                _ => {
                    has_event("clock_health")
                        && ["client_capture", "recorder"].iter().all(|actor| {
                            events.iter().any(|entry| {
                                entry.event_type == "audio_worker"
                                    && entry.actor == *actor
                                    && entry.details.get("raw").is_some_and(|raw| !raw.is_null())
                            })
                        })
                }
            };
            if !complete {
                return Err(Failure::harness(
                    "passed audio probe lacks required phase evidence",
                ));
            }
        } else {
            for expectation in &case.expectations {
                let crate::Expectation::EventOccurs { event, .. } = expectation;
                let matched = events.iter().any(|entry| {
                    entry
                        .details
                        .get("event")
                        .and_then(|v| serde_json::from_value::<crate::Event>(v.clone()).ok())
                        .as_ref()
                        == Some(event)
                });
                if !matched {
                    return Err(Failure::harness(
                        "passed worker lacks a declared expectation",
                    ));
                }
            }
            for fixture in &case.fixtures {
                if let crate::Fixture::Http {
                    id,
                    request_id,
                    subsequent,
                    ..
                } = fixture
                {
                    let crate::Action::HoldHttpResponse {
                        request_id: held_id,
                        ..
                    } = &case.schedule.arm;
                    for request in std::iter::once(request_id.as_deref().unwrap_or(held_id))
                        .chain(subsequent.iter().map(|step| step.request_id.as_str()))
                    {
                        for kind in [
                            crate::EventKind::HttpRequestReceived,
                            crate::EventKind::HttpResponseReleased,
                        ] {
                            let present = events.iter().any(|entry| {
                                entry.event_type == "fixture_event"
                                    && entry.details.get("raw").is_some_and(|raw| !raw.is_null())
                                    && entry
                                        .details
                                        .get("event")
                                        .and_then(|v| {
                                            serde_json::from_value::<crate::Event>(v.clone()).ok()
                                        })
                                        .is_some_and(|event| {
                                            event.actor == *id
                                                && event.kind == kind
                                                && event.correlation_id.as_deref() == Some(request)
                                        })
                            });
                            if !present {
                                return Err(Failure::harness(format!(
                                    "passed worker lacks HTTP {kind:?} evidence for {request}"
                                )));
                            }
                        }
                    }
                }
            }
        }
        if client_probe {
            let has_event = |kind: &str| events.iter().any(|e| e.event_type == kind);
            let has_blob = |name: &str| events.iter().any(|e| e.details["raw"]["id"] == name);
            let wire = |incoming| {
                events.iter().any(|e| {
                    e.event_type == "websocket_wire"
                        && e.details["incoming"] == incoming
                        && e.details.get("raw").is_some_and(|v| !v.is_null())
                })
            };
            if !wire(true)
                || !wire(false)
                || !has_blob("audio-capture.pcm")
                || !has_blob("client-stdout.bin")
                || !has_blob("client-stderr.bin")
                || !has_event("process_stopped")
            {
                return Err(Failure::harness(
                    "passed client worker lacks required evidence",
                ));
            }
            if case.stream_probe.is_some()
                && (!has_blob("udp-datagrams.bin")
                    || !has_blob("udp-index.json")
                    || !has_event("stream_verified"))
            {
                return Err(Failure::harness(
                    "passed stream worker lacks required UDP evidence",
                ));
            }
            validate_client_case_events(case, &events)?;
        }
    }
    Ok(events)
}

fn validate_client_case_events(case: &Case, events: &[WorkerEvent]) -> Result<(), Failure> {
    let ordered = |kinds: &[&str]| {
        let mut next = 0;
        for event in events {
            if next < kinds.len() && event.event_type == kinds[next] {
                next += 1;
            }
        }
        next == kinds.len()
    };
    if let Some(stream) = &case.stream_probe {
        let required = if stream.recovery.is_some() {
            &[
                "mute_status",
                "recovery_issued",
                "recovery_status",
                "stream_verified",
            ][..]
        } else if stream.interruption.is_some() {
            &[
                "mute_status",
                "replies_paused",
                "remote_absent",
                "replies_resumed",
                "remote_returned",
                "stream_verified",
            ][..]
        } else {
            &["mute_status", "stream_verified"][..]
        };
        if !ordered(required) {
            return Err(Failure::harness(
                "passed stream lacks ordered case evidence",
            ));
        }
    }
    if let Some(status) = &case.status_probe {
        let verified = events
            .iter()
            .find(|event| event.event_type == "status_verified")
            .ok_or_else(|| {
                Failure::harness("passed client worker lacks required status evidence")
            })?;
        let details = &verified.details;
        let baseline = details["baseline_source_monotonic_ns"].as_u64();
        let sent = details["command_source_monotonic_ns"].as_u64();
        let after = details["status_source_monotonic_ns"].as_u64();
        let evidence = baseline
            .zip(sent)
            .zip(after)
            .is_some_and(|((baseline, sent), after)| {
                baseline <= sent
                    && sent <= after
                    && events.iter().any(|event| {
                        event.event_type == "telemetry"
                            && event.details["source_monotonic_ns"] == baseline
                            && status.matches(&event.details["message"], status.initial_mute)
                    })
                    && events.iter().any(|event| {
                        event.event_type == "fixture_event"
                            && event.details["source_monotonic_ns"] == sent
                            && event.details["event"]["kind"] == "websocket_message_sent"
                            && event.details["event"]["correlation_id"] == status.message
                    })
                    && events.iter().any(|event| {
                        event.event_type == "telemetry"
                            && event.details["source_monotonic_ns"] == after
                            && status.matches(&event.details["message"], status.expected_mute)
                    })
            });
        if !evidence {
            return Err(Failure::harness(
                "passed client worker lacks ordered status observations",
            ));
        }
    }
    Ok(())
}
