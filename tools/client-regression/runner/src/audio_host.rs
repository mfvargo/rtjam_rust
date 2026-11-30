use serde::Serialize;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path};
use std::process::Command;

#[derive(Clone, Debug, Serialize)]
pub struct Device {
    pub path: String,
    pub major: u32,
    pub minor: u32,
    pub group: u32,
}

#[derive(Debug, Serialize)]
pub struct VirtualAudioObservation {
    pub loopback_card: u32,
    pub dummy_card: u32,
    pub timer_source: String,
    pub dummy_hrtimer: bool,
    pub devices: Vec<Device>,
    pub pcm_owner_check: String,
}

/// Read-only observation. This is not a lease or an isolation preflight.
pub fn inspect_virtual_audio() -> io::Result<VirtualAudioObservation> {
    inspect_with_timer("")
}

pub(crate) fn inspect_with_timer(expected_timer: &str) -> io::Result<VirtualAudioObservation> {
    // SAFETY: geteuid has no arguments or preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return Err(io::Error::other(
            "virtual PCM owner inspection must run as root",
        ));
    }
    let loopback = card_index(Path::new("/proc/asound/Loopback"))?;
    let dummy = card_index(Path::new("/proc/asound/Dummy"))?;
    if loopback == dummy {
        return Err(io::Error::other("virtual cards resolve to the same index"));
    }
    for (index, expected) in [(loopback, "Loopback"), (dummy, "Dummy")] {
        let actual = fs::read_to_string(format!("/proc/asound/card{index}/id"))?;
        if actual.trim_end_matches('\n') != expected {
            return Err(io::Error::other(format!(
                "virtual card identity mismatch for card{index}"
            )));
        }
    }
    let timer = fs::read_to_string("/proc/asound/Loopback/timer_source")?;
    let timer = timer.trim_end_matches('\n').to_owned();
    if timer != expected_timer {
        return Err(io::Error::other(format!(
            "loopback timer source differs from expected: {timer:?}"
        )));
    }
    let hrtimer = fs::read_to_string("/sys/module/snd_dummy/parameters/hrtimer")?;
    if hrtimer.trim_end_matches('\n') != "Y" {
        return Err(io::Error::other(
            "dummy high-resolution timer is not enabled",
        ));
    }
    let names = [
        format!("controlC{loopback}"),
        format!("pcmC{loopback}D0c"),
        format!("pcmC{loopback}D0p"),
        format!("pcmC{loopback}D1c"),
        format!("pcmC{loopback}D1p"),
        format!("controlC{dummy}"),
        format!("pcmC{dummy}D0p"),
    ];
    let mut devices = Vec::new();
    for name in &names {
        let path = format!("/dev/snd/{name}");
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.file_type().is_char_device() {
            return Err(io::Error::other(format!("not a character device: {path}")));
        }
        let major = libc::major(metadata.rdev());
        let minor = libc::minor(metadata.rdev());
        let kernel_number = fs::read_to_string(format!("/sys/class/sound/{name}/dev"))?;
        if major != 116 || kernel_number.trim_end_matches('\n') != format!("{major}:{minor}") {
            return Err(io::Error::other(format!(
                "device number does not match virtual sound node: {path}"
            )));
        }
        devices.push(Device {
            path,
            major,
            minor,
            group: metadata.gid(),
        });
    }
    if devices
        .iter()
        .any(|device| device.group != devices[0].group)
    {
        return Err(io::Error::other("virtual devices have inconsistent groups"));
    }
    let pcm_paths = [
        &devices[1],
        &devices[2],
        &devices[3],
        &devices[4],
        &devices[6],
    ];
    let output = Command::new("/usr/bin/timeout")
        .args(["8s", "/usr/bin/fuser"])
        .args(pcm_paths.iter().map(|device| &device.path))
        .output()?;
    match output.status.code() {
        Some(1) if output.stdout.is_empty() && output.stderr.is_empty() => {}
        Some(0) => return Err(io::Error::other("virtual PCM device is already in use")),
        _ => {
            return Err(io::Error::other(format!(
                "cannot establish virtual PCM ownership: status {:?}; {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            )))
        }
    }
    Ok(VirtualAudioObservation {
        loopback_card: loopback,
        dummy_card: dummy,
        timer_source: timer,
        dummy_hrtimer: true,
        devices,
        pcm_owner_check: "no owners observed; not reserved".to_owned(),
    })
}

fn card_index(alias: &Path) -> io::Result<u32> {
    let target = fs::read_link(alias)?;
    let mut components = target.components();
    let Some(Component::Normal(name)) = components.next() else {
        return Err(io::Error::other("invalid ALSA card alias"));
    };
    if components.next().is_some() {
        return Err(io::Error::other("invalid ALSA card alias"));
    }
    let name = name
        .to_str()
        .ok_or_else(|| io::Error::other("invalid ALSA card alias encoding"))?;
    parse_card_index(name)
}

fn parse_card_index(name: &str) -> io::Result<u32> {
    let number = name
        .strip_prefix("card")
        .ok_or_else(|| io::Error::other("invalid ALSA card alias"))?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(io::Error::other("invalid ALSA card alias"));
    }
    number
        .parse()
        .map_err(|error| io::Error::other(format!("invalid ALSA card index: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_aliases_cannot_select_paths_or_non_numeric_devices() {
        assert_eq!(parse_card_index("card17").unwrap(), 17);
        for invalid in ["card", "card-1", "card1/../../0", "hw:0", "card1x"] {
            assert!(parse_card_index(invalid).is_err());
        }
    }
}
