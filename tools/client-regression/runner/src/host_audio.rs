use crate::audio_host::{inspect_virtual_audio, inspect_with_timer, VirtualAudioObservation};
use crate::lease::{HostLease, Intent};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::fd::IntoRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

pub const LEASE_DIRECTORY: &str = "/var/lib/rtjam-client-regression";
const TIMER_FILE: &str = "/proc/asound/Loopback/timer_source";

pub struct HostAudioSession {
    lease: HostLease,
    pub intent: Intent,
    pub observation: VirtualAudioObservation,
}

pub enum AcquireFailure {
    Preflight(io::Error),
    Intent(io::Error),
}

impl HostAudioSession {
    pub fn acquire(run_id: &str, image_sha256: &str) -> Result<Self, AcquireFailure> {
        require_root().map_err(AcquireFailure::Preflight)?;
        let directory = Path::new(LEASE_DIRECTORY);
        match fs::DirBuilder::new().mode(0o700).create(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(AcquireFailure::Preflight(error)),
        }
        let lease = HostLease::acquire(directory).map_err(AcquireFailure::Preflight)?;
        if lease
            .recovery_required()
            .map_err(AcquireFailure::Preflight)?
        {
            return Err(AcquireFailure::Preflight(io::Error::other(
                "host audio recovery is required before a new suite",
            )));
        }
        let observation = inspect_virtual_audio().map_err(AcquireFailure::Preflight)?;
        let intent = Intent::new(run_id, image_sha256, &observation.timer_source)
            .map_err(AcquireFailure::Preflight)?;
        lease
            .record_intent(&intent)
            .map_err(AcquireFailure::Intent)?;
        Ok(Self {
            lease,
            intent,
            observation,
        })
    }

    pub fn activate(&self) -> io::Result<()> {
        change_timer(
            Path::new(TIMER_FILE),
            &self.intent.previous_timer,
            &self.intent.target_timer,
        )
    }

    /// Call only after the suite container is confirmed removed.
    pub fn restore(self) -> io::Result<()> {
        restore_timer(&self.intent)?;
        self.lease.clear_intent(&self.intent)
    }
}

pub fn require_root() -> io::Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "host audio lifecycle must run as root on the Docker host",
        ));
    }
    Ok(())
}

pub fn acquire_recovery() -> io::Result<(HostLease, Intent)> {
    require_root()?;
    let lease = HostLease::acquire(Path::new(LEASE_DIRECTORY))?;
    let intent = lease.read_intent()?;
    Ok((lease, intent))
}

pub fn complete_recovery(lease: HostLease, intent: &Intent) -> io::Result<()> {
    restore_timer(intent)?;
    lease.clear_intent(intent)
}

pub(crate) fn current_timer() -> io::Result<String> {
    read_timer(Path::new(TIMER_FILE))
}

fn restore_timer(intent: &Intent) -> io::Result<()> {
    let current = read_timer(Path::new(TIMER_FILE))?;
    if current != intent.target_timer && current != intent.previous_timer {
        return Err(io::Error::other(format!(
            "unexpected timer source {current:?}; recovery retained"
        )));
    }
    inspect_with_timer(&current)?;
    if current != intent.previous_timer {
        change_timer(Path::new(TIMER_FILE), &current, &intent.previous_timer)?;
    }
    inspect_with_timer(&intent.previous_timer)?;
    Ok(())
}

fn read_timer(path: &Path) -> io::Result<String> {
    Ok(fs::read_to_string(path)?.trim_end_matches('\n').to_owned())
}

fn change_timer(path: &Path, expected: &str, target: &str) -> io::Result<()> {
    let current = read_timer(path)?;
    if current != expected {
        return Err(io::Error::other(format!(
            "timer changed unexpectedly: {current:?}"
        )));
    }
    let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
    write_timer_value(&mut file, target)?;
    // ALSA procfs applies the buffered value when the file is closed.
    if unsafe { libc::close(file.into_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if read_timer(path)? != target {
        return Err(io::Error::other("timer source did not take effect"));
    }
    Ok(())
}

fn write_timer_value(writer: &mut impl Write, target: &str) -> io::Result<()> {
    let payload = format!("{target}\n");
    if writer.write(payload.as_bytes())? != payload.len() {
        return Err(io::Error::other(
            "partial timer source write; recovery required",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn timer_transition_checks_and_restores_exact_values() {
        let path = std::env::temp_dir().join(format!(
            "rtjam-audio-timer-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, "\n").unwrap();
        change_timer(&path, "", "hw:Dummy,0,0").unwrap();
        assert_eq!(read_timer(&path).unwrap(), "hw:Dummy,0,0");
        assert!(change_timer(&path, "", "other").is_err());
        assert_eq!(read_timer(&path).unwrap(), "hw:Dummy,0,0");
        change_timer(&path, "hw:Dummy,0,0", "").unwrap();
        assert_eq!(read_timer(&path).unwrap(), "");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn timer_value_is_submitted_as_one_write() {
        #[derive(Default)]
        struct Writes(Vec<Vec<u8>>);
        impl Write for Writes {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.0.push(data.to_vec());
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut writes = Writes::default();
        write_timer_value(&mut writes, "hw:Dummy,0,0").unwrap();
        assert_eq!(writes.0, vec![b"hw:Dummy,0,0\n".to_vec()]);
    }
}
