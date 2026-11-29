use crate::{validate_digest, validate_id};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const LEASE_NAME: &str = "audio.lock";
const INTENT_NAME: &str = "active.json";
const MAX_INTENT_BYTES: u64 = 16 * 1024;

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub schema_version: u32,
    pub run_id: String,
    pub image_sha256: String,
    pub container_name: String,
    pub previous_timer: String,
    pub target_timer: String,
}

impl Intent {
    pub fn new(run_id: &str, image_sha256: &str, previous_timer: &str) -> io::Result<Self> {
        validate_id("run_id", run_id).map_err(|error| io::Error::other(error.to_string()))?;
        validate_digest("image_sha256", image_sha256)
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !previous_timer.is_empty() {
            return Err(io::Error::other(
                "refusing to replace a nonempty loopback timer source",
            ));
        }
        Ok(Self {
            schema_version: 1,
            run_id: run_id.to_owned(),
            image_sha256: image_sha256.to_owned(),
            container_name: format!("rtjam-regression-{run_id}"),
            previous_timer: previous_timer.to_owned(),
            target_timer: "hw:Dummy,0,0".to_owned(),
        })
    }

    fn validate(&self) -> io::Result<()> {
        let expected = Self::new(&self.run_id, &self.image_sha256, &self.previous_timer)?;
        if self.schema_version != expected.schema_version
            || self.container_name != expected.container_name
            || self.target_timer != expected.target_timer
        {
            return Err(io::Error::other("invalid recovery intent"));
        }
        Ok(())
    }
}

/// Cooperative host lease and durable mutation intent. This does not mutate ALSA.
pub struct HostLease {
    directory: File,
    directory_fd_path: PathBuf,
    _lock: File,
}

impl HostLease {
    /// The caller must provision a private, trusted directory before calling.
    pub fn acquire(directory: &Path) -> io::Result<Self> {
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(directory)?;
        let metadata = dir.metadata()?;
        // SAFETY: geteuid has no arguments or preconditions.
        let euid = unsafe { libc::geteuid() };
        if metadata.uid() != euid || metadata.mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "lease directory must be private and owned by the controller user",
            ));
        }
        let directory_fd_path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(directory_fd_path.join(LEASE_NAME))?;
        let metadata = lock.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != euid
            || metadata.mode() & 0o077 != 0
            || metadata.nlink() != 1
        {
            return Err(io::Error::other("unsafe host lease file"));
        }
        lock.try_lock()
            .map_err(|error| io::Error::other(format!("host audio lease unavailable: {error}")))?;
        Ok(Self {
            directory: dir,
            directory_fd_path,
            _lock: lock,
        })
    }

    /// Any existing record, including malformed data, blocks a new run.
    pub fn recovery_required(&self) -> io::Result<bool> {
        match fs::symlink_metadata(self.directory_fd_path.join(INTENT_NAME)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Persist before any host mutation. Failure leaves an intent to quarantine.
    pub fn record_intent(&self, intent: &Intent) -> io::Result<()> {
        intent.validate()?;
        let bytes = serde_json::to_vec(intent).map_err(io::Error::other)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.directory_fd_path.join(INTENT_NAME))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        self.directory.sync_all()
    }

    /// Inspect a retained intent while holding the same host lease.
    pub fn read_intent(&self) -> io::Result<Intent> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.directory_fd_path.join(INTENT_NAME))?;
        let metadata = file.metadata()?;
        // SAFETY: geteuid has no arguments or preconditions.
        let euid = unsafe { libc::geteuid() };
        if !metadata.is_file()
            || metadata.uid() != euid
            || metadata.mode() & 0o077 != 0
            || metadata.nlink() != 1
            || metadata.len() > MAX_INTENT_BYTES
        {
            return Err(io::Error::other("unsafe recovery intent file"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_INTENT_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_INTENT_BYTES {
            return Err(io::Error::other("recovery intent too large"));
        }
        let intent: Intent = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        intent.validate()?;
        Ok(intent)
    }

    /// Clear only the matching run's intent after its host state is restored.
    pub fn clear_intent(&self, expected: &Intent) -> io::Result<()> {
        expected.validate()?;
        if self.read_intent()? != *expected {
            return Err(io::Error::other(
                "recovery intent belongs to a different run",
            ));
        }
        fs::remove_file(self.directory_fd_path.join(INTENT_NAME))?;
        self.directory.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn directory() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rtjam-lease-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    fn remove_test_directory(path: &Path) {
        for name in [INTENT_NAME, LEASE_NAME] {
            let file = path.join(name);
            if file.exists() {
                fs::remove_file(file).unwrap();
            }
        }
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn lease_excludes_competitors_and_preserves_intent_after_owner_exits() {
        let path = directory();
        let lease = HostLease::acquire(&path).unwrap();
        assert!(HostLease::acquire(&path).is_err());
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "lease::tests::lease_child_probe"])
            .env("RTJAM_REGRESSION_TEST_CHILD_DIR", &path)
            .status()
            .unwrap();
        assert!(child.success());
        assert!(!lease.recovery_required().unwrap());
        let intent = Intent::new("run-1", &"a".repeat(64), "").unwrap();
        lease.record_intent(&intent).unwrap();
        assert!(lease.record_intent(&intent).is_err());
        drop(lease);
        let replacement = HostLease::acquire(&path).unwrap();
        assert!(replacement.recovery_required().unwrap());
        assert_eq!(
            replacement.read_intent().unwrap().container_name,
            "rtjam-regression-run-1"
        );
        let other = Intent::new("run-2", &"a".repeat(64), "").unwrap();
        assert!(replacement.clear_intent(&other).is_err());
        assert!(replacement.recovery_required().unwrap());
        replacement.clear_intent(&intent).unwrap();
        assert!(!replacement.recovery_required().unwrap());
        drop(replacement);
        remove_test_directory(&path);
    }

    #[test]
    fn malformed_intent_and_unsafe_directory_are_not_accepted() {
        let path = directory();
        fs::write(path.join(INTENT_NAME), b"{").unwrap();
        let lease = HostLease::acquire(&path).unwrap();
        assert!(lease.recovery_required().unwrap());
        assert!(lease.read_intent().is_err());
        drop(lease);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(HostLease::acquire(&path).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        remove_test_directory(&path);
    }

    #[test]
    fn lease_child_probe() {
        if let Some(path) = std::env::var_os("RTJAM_REGRESSION_TEST_CHILD_DIR") {
            assert!(HostLease::acquire(Path::new(&path)).is_err());
        }
    }

    #[test]
    fn rejects_symlinked_lock_file() {
        let path = directory();
        std::os::unix::fs::symlink("/dev/null", path.join(LEASE_NAME)).unwrap();
        assert!(HostLease::acquire(&path).is_err());
        remove_test_directory(&path);
    }
}
