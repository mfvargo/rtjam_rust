//! Case-owned configuration and process supervision for the reference client.
use serde_json::json;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "client_actor_tests.rs"]
mod tests;

const LOG_LIMIT: usize = 1024 * 1024;
const POLL: Duration = Duration::from_millis(5);

pub struct ClientLaunch {
    pub(crate) actor: String,
    pub(crate) working_directory: String,
    pub(crate) api_url: String,
    pub(crate) websocket_url: String,
    pub(crate) no_loopback: bool,
    pub(crate) capture: String,
    pub(crate) playback: String,
}

pub struct CapturedLog {
    pub bytes: Vec<u8>,
    pub dropped: u64,
}

pub struct ClientExit {
    pub status: ExitStatus,
    pub stdout: CapturedLog,
    pub stderr: CapturedLog,
}

pub struct ClientProcess {
    child: Child,
    group: i32,
    reaped: bool,
    stdout: Option<JoinHandle<io::Result<CapturedLog>>>,
    stderr: Option<JoinHandle<io::Result<CapturedLog>>>,
}

impl ClientLaunch {
    pub fn actor(&self) -> &str {
        &self.actor
    }

    /// Create a new client directory and exact settings before starting the process.
    pub fn prepare(&self, root: &Path) -> io::Result<PathBuf> {
        if !root.is_absolute() {
            return Err(io::Error::other("client output root must be absolute"));
        }
        let mut directory = root.to_path_buf();
        if self.working_directory.is_empty() {
            return Err(io::Error::other("empty client working directory"));
        }
        for component in Path::new(&self.working_directory).components() {
            let std::path::Component::Normal(name) = component else {
                return Err(io::Error::other("invalid client working directory"));
            };
            directory.push(name);
            match fs::DirBuilder::new().mode(0o700).create(&directory) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(&directory)?;
                    if !metadata.file_type().is_dir() {
                        return Err(io::Error::other(
                            "client working directory is not a directory",
                        ));
                    }
                }
                Err(error) => return Err(error),
            }
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(directory.join("settings.json"))?;
        serde_json::to_writer(
            &mut file,
            &json!({
                "api_url": self.api_url,
                "ws_url": self.websocket_url,
                "no_loopback": self.no_loopback,
            }),
        )?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        File::open(&directory)?.sync_all()?;
        Ok(directory)
    }

    /// The caller must verify the artifact and establish container isolation first.
    pub fn start(&self, artifact: &Path, directory: &Path) -> io::Result<ClientProcess> {
        if !artifact.is_absolute() || !directory.is_absolute() {
            return Err(io::Error::other(
                "client artifact and working directory must be absolute",
            ));
        }
        let mut command = Command::new(artifact);
        command
            .args([
                "--alsa",
                "--in-dev",
                &self.capture,
                "--out-dev",
                &self.playback,
            ])
            .current_dir(directory)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", directory)
            .stdin(Stdio::null());
        ClientProcess::start(command)
    }
}

fn collect(mut input: impl Read) -> io::Result<CapturedLog> {
    let mut bytes = Vec::new();
    let mut dropped = 0u64;
    let mut chunk = [0; 8192];
    loop {
        let count = input.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        let keep = count.min(LOG_LIMIT.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&chunk[..keep]);
        dropped = dropped
            .checked_add((count - keep) as u64)
            .ok_or_else(|| io::Error::other("client log dropped-byte counter overflow"))?;
    }
    Ok(CapturedLog { bytes, dropped })
}

impl ClientProcess {
    pub(crate) fn start(mut command: Command) -> io::Result<Self> {
        command
            .process_group(0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let group = i32::try_from(child.id()).map_err(io::Error::other)?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("client stdout missing"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("client stderr missing"))?;
        Ok(Self {
            child,
            group,
            reaped: false,
            stdout: Some(thread::spawn(move || collect(stdout))),
            stderr: Some(thread::spawn(move || collect(stderr))),
        })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn has_exited(&self) -> io::Result<bool> {
        // Keep the child waitable so its PID cannot be reused before group cleanup.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { info.si_pid() } != 0)
    }

    /// A process group is the worker's bounded first-stage cleanup; the container
    /// supervisor remains responsible for proving whole-container teardown.
    pub fn stop(mut self, timeout: Duration) -> io::Result<ClientExit> {
        let end = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| io::Error::other("client teardown deadline overflow"))?;
        signal_group(self.group, libc::SIGTERM)?;
        let term_end = Instant::now()
            .checked_add(timeout / 2)
            .unwrap_or(end)
            .min(end);
        while !self.has_exited()? && Instant::now() < term_end {
            thread::sleep(POLL);
        }
        signal_group(self.group, libc::SIGKILL)?;
        let status;
        loop {
            if let Some(exit) = self.child.try_wait()? {
                self.reaped = true;
                status = exit;
                break;
            }
            if Instant::now() >= end {
                return Err(io::Error::other("client did not stop by teardown deadline"));
            }
            thread::sleep(POLL);
        }
        while group_exists(self.group)? {
            if Instant::now() >= end {
                return Err(io::Error::other("client process group did not disappear"));
            }
            thread::sleep(POLL);
        }
        let stdout = join_capture(self.stdout.take(), end)?;
        let stderr = join_capture(self.stderr.take(), end)?;
        Ok(ClientExit {
            status,
            stdout,
            stderr,
        })
    }
}

impl Drop for ClientProcess {
    fn drop(&mut self) {
        if self.stdout.is_some() || self.stderr.is_some() {
            if !self.reaped {
                let _ = signal_group(self.group, libc::SIGKILL);
                let _ = self.child.try_wait();
            }
            eprintln!("client process dropped without verified shutdown");
        }
    }
}

fn group_exists(group: i32) -> io::Result<bool> {
    // SAFETY: negative pid addresses the process group created for this child.
    if unsafe { libc::kill(-group, 0) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(false)
    } else {
        Err(error)
    }
}

fn signal_group(group: i32, signal: i32) -> io::Result<()> {
    // SAFETY: group is the positive PID assigned to the newly spawned child.
    if unsafe { libc::kill(-group, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(())
    } else {
        Err(error)
    }
}

fn join_capture(
    handle: Option<JoinHandle<io::Result<CapturedLog>>>,
    end: Instant,
) -> io::Result<CapturedLog> {
    let handle = handle.ok_or_else(|| io::Error::other("client log collector missing"))?;
    while !handle.is_finished() {
        if Instant::now() >= end {
            return Err(io::Error::other("client log collector did not stop"));
        }

        thread::sleep(POLL);
    }
    handle
        .join()
        .map_err(|_| io::Error::other("client log collector panicked"))?
}
