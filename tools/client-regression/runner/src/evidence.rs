use crate::{validate_digest, validate_id};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RawEvidence {
    pub id: String,
    pub sha256: String,
    pub byte_count: u64,
}

/// Save one immutable-by-convention blob in a caller-owned case directory.
pub fn write_blob(directory: &Path, id: &str, bytes: &[u8]) -> io::Result<RawEvidence> {
    validate_id("evidence id", id).map_err(|error| io::Error::other(error.to_string()))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(directory.join(id))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    File::open(directory)?.sync_all()?;
    Ok(RawEvidence {
        id: id.to_owned(),
        sha256: format!("{:x}", Sha256::digest(bytes)),
        byte_count: u64::try_from(bytes.len()).map_err(io::Error::other)?,
    })
}

pub fn verify_blob(directory: &Path, evidence: &RawEvidence) -> io::Result<()> {
    validate_id("evidence id", &evidence.id)
        .map_err(|error| io::Error::other(error.to_string()))?;
    validate_digest("evidence sha256", &evidence.sha256)
        .map_err(|error| io::Error::other(error.to_string()))?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(directory.join(&evidence.id))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != evidence.byte_count {
        return Err(io::Error::other("evidence type or size mismatch"));
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    let mut count = 0u64;
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        count = count
            .checked_add(size as u64)
            .ok_or_else(|| io::Error::other("evidence byte count overflow"))?;
        if count > evidence.byte_count {
            return Err(io::Error::other("evidence grew while being read"));
        }
        hash.update(&buffer[..size]);
    }
    if count != evidence.byte_count || format!("{:x}", hash.finalize()) != evidence.sha256 {
        return Err(io::Error::other("evidence checksum or size mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn stores_raw_bytes_once_and_detects_corruption() {
        let path = std::env::temp_dir().join(format!(
            "rtjam-evidence-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let evidence = write_blob(&path, "request.bin", b"raw request").unwrap();
        verify_blob(&path, &evidence).unwrap();
        assert!(write_blob(&path, "request.bin", b"replacement").is_err());
        fs::write(path.join("request.bin"), b"raw requesU").unwrap();
        assert!(verify_blob(&path, &evidence).is_err());
        fs::write(path.join("request.bin"), b"short").unwrap();
        assert!(verify_blob(&path, &evidence).is_err());
        fs::remove_file(path.join("request.bin")).unwrap();
        fs::remove_dir(path).unwrap();
    }
}
