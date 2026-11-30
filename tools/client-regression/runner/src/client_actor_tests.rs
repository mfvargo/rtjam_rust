use super::*;
use crate::Case;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn case_launch_uses_resolved_loopback_endpoints_and_private_settings() {
    let case = Case::from_json(include_bytes!("../examples/client-duration-hold.json")).unwrap();
    let mut endpoints = HashMap::new();
    endpoints.insert("api".into(), "127.0.0.1:1234".parse().unwrap());
    endpoints.insert("ws".into(), "127.0.0.1:5678".parse().unwrap());
    let launch = case.client_launch(&endpoints).unwrap();
    assert_eq!(launch.actor, "client");
    assert_eq!(launch.capture, "hw:Loopback,1,0");
    assert_eq!(launch.playback, "hw:Loopback,1,1");
    let root = std::env::temp_dir().join(format!(
        "rtjam-client-config-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    let directory = launch.prepare(&root).unwrap();
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(directory.join("settings.json")).unwrap()).unwrap();
    assert_eq!(
        settings,
        json!({
            "api_url": "http://127.0.0.1:1234/api/1/",
            "ws_url": "ws://127.0.0.1:5678/primus",
            "no_loopback": false,
        })
    );
    let executable = root.join("fake-client");
    fs::write(&executable, b"#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let process = launch.start(&executable, &directory).unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    while !process.has_exited().unwrap() && Instant::now() < end {
        thread::sleep(POLL);
    }
    assert!(process.has_exited().unwrap());
    let result = process.stop(Duration::from_secs(2)).unwrap();
    assert!(result.status.success());
    assert_eq!(
        result.stdout.bytes,
        b"--alsa\n--in-dev\nhw:Loopback,1,0\n--out-dev\nhw:Loopback,1,1\n"
    );
    assert!(launch.prepare(&root).is_err());
    endpoints.insert("api".into(), "192.0.2.1:1234".parse().unwrap());
    assert!(case.client_launch(&endpoints).is_err());
    fs::remove_file(directory.join("settings.json")).unwrap();
    fs::remove_dir(directory).unwrap();
    fs::remove_file(executable).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn process_group_is_stopped_and_logs_are_bounded() {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "printf started; printf error >&2"]);
    let process = ClientProcess::start(command).unwrap();
    assert!(process.id() > 0);
    let until = Instant::now() + Duration::from_secs(2);
    while !process.has_exited().unwrap() && Instant::now() < until {
        thread::sleep(POLL);
    }
    assert!(process.has_exited().unwrap());
    let exit = process.stop(Duration::from_secs(2)).unwrap();
    assert!(exit.status.success());
    assert_eq!(exit.stdout.bytes, b"started");
    assert_eq!(exit.stderr.bytes, b"error");
    assert_eq!(exit.stdout.dropped, 0);
    let log = collect(&vec![b'x'; LOG_LIMIT + 3][..]).unwrap();
    assert_eq!(log.bytes.len(), LOG_LIMIT);
    assert_eq!(log.dropped, 3);
    let mut command = Command::new("/bin/sleep");
    command.arg("30");
    let process = ClientProcess::start(command).unwrap();
    assert!(!process
        .stop(Duration::from_secs(2))
        .unwrap()
        .status
        .success());
}
