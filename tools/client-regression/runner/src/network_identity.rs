use crate::Case;
use std::fs;
use std::io;
use std::path::Path;

struct Interfaces(*mut libc::ifaddrs);

impl Drop for Interfaces {
    fn drop(&mut self) {
        // SAFETY: the pointer was returned by getifaddrs and is freed exactly once.
        unsafe { libc::freeifaddrs(self.0) };
    }
}

fn select_address(addresses: impl IntoIterator<Item = [u8; 6]>) -> Option<String> {
    addresses
        .into_iter()
        .find(|address| address.iter().any(|byte| *byte != 0))
        .map(|address| {
            format!(
                "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                address[0], address[1], address[2], address[3], address[4], address[5]
            )
        })
}

/// Match the pinned reference client's Linux mac_address 1.2.1 selection.
fn selected_address() -> io::Result<Option<String>> {
    let mut first = std::ptr::null_mut();
    // SAFETY: first is a valid out-pointer and the returned list is freed by Interfaces.
    if unsafe { libc::getifaddrs(&mut first) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let interfaces = Interfaces(first);
    let mut current = interfaces.0;
    let mut addresses = Vec::new();
    while !current.is_null() {
        // SAFETY: current is a node in the live getifaddrs list.
        let interface = unsafe { &*current };
        if !interface.ifa_addr.is_null()
            && unsafe { (*interface.ifa_addr).sa_family as i32 == libc::AF_PACKET }
        {
            // SAFETY: AF_PACKET addresses returned by getifaddrs are sockaddr_ll.
            let link = unsafe { &*(interface.ifa_addr.cast::<libc::sockaddr_ll>()) };
            let mut address = [0; 6];
            address.copy_from_slice(&link.sll_addr[..6]);
            addresses.push(address);
        }
        current = interface.ifa_next;
    }
    Ok(select_address(addresses))
}

fn require_unprivileged(status: &str, uid: u32) -> io::Result<()> {
    let value = |key: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key).map(str::trim))
    };
    if uid == 0
        || value("CapEff:") != Some("0000000000000000")
        || value("CapPrm:") != Some("0000000000000000")
        || value("NoNewPrivs:") != Some("1")
    {
        return Err(io::Error::other(
            "network identity check requires an unprivileged process with no-new-privileges",
        ));
    }
    Ok(())
}

/// Read-only identity check; the container supervisor must separately prove isolation.
pub fn verify(case_path: &Path) -> io::Result<String> {
    let case = Case::from_json(&fs::read(case_path)?).map_err(io::Error::other)?;
    // SAFETY: geteuid has no arguments or preconditions.
    require_unprivileged(&fs::read_to_string("/proc/self/status")?, unsafe {
        libc::geteuid()
    })?;
    let actual =
        selected_address()?.ok_or_else(|| io::Error::other("no nonzero network MAC is visible"))?;
    if actual != case.environment.synthetic_mac {
        return Err(io::Error::other(format!(
            "reference MAC selection {actual} differs from the declared synthetic MAC"
        )));
    }
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_first_nonzero_mac_in_reference_order() {
        assert_eq!(
            select_address([[0; 6], [2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]]),
            Some("02:00:00:00:00:01".into())
        );
        assert_eq!(select_address([[0; 6]]), None);
    }

    #[test]
    fn requires_unprivileged_no_new_privileges_process() {
        let safe = "CapPrm:\t0000000000000000\nCapEff:\t0000000000000000\nNoNewPrivs:\t1\n";
        assert!(require_unprivileged(safe, 65534).is_ok());
        assert!(require_unprivileged(safe, 0).is_err());
        assert!(
            require_unprivileged(&safe.replace("NoNewPrivs:\t1", "NoNewPrivs:\t0"), 65534).is_err()
        );
        assert!(require_unprivileged(
            &safe.replace("CapEff:\t0000000000000000", "CapEff:\t0000000000001000"),
            65534
        )
        .is_err());
        assert!(require_unprivileged("NoNewPrivs:\t1\n", 65534).is_err());
    }
}
