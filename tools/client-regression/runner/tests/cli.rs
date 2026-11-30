use std::process::Command;
use std::{fs, time::SystemTime};

#[test]
fn validate_command_does_not_claim_to_run_the_case() {
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .args([
            "validate",
            concat!(env!("CARGO_MANIFEST_DIR"), "/examples/duration-hold.json"),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("not executed"));
}

#[test]
fn unsupported_execution_and_missing_file_fail() {
    for args in [
        ["run", "not-a-case.json"],
        [
            "validate",
            concat!(
                env!("CARGO_BIN_EXE_rtjam-regression-runner"),
                "/not-a-case.json"
            ),
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(!output.stderr.is_empty());
    }
}

#[test]
fn internal_mac_check_rejects_a_missing_case() {
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .args(["internal-verify-mac", "missing-case.json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("network identity verification failed")
    );
}

#[test]
fn internal_client_worker_dispatches_before_normal_cli_parsing() {
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .args([
            "internal-client-worker",
            "missing-case.json",
            "/tmp/unused-client-worker",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("internal client worker failed"));
}

#[test]
fn parameter_probe_rejects_physical_or_unknown_device_before_opening() {
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-pcm-parameters"))
        .args([
            "near",
            "hw:0,0",
            "hw:Loopback,1,0",
            "hw:Loopback,1,1",
            "hw:Loopback,0,1",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("only the declared test-only Loopback endpoints"));
}

#[test]
fn fixture_self_test_runs_the_script_and_retains_evidence() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("rtjam-cli-fixture-{}-{unique}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("fixture-self-test")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/event-hold.json"
        ))
        .arg(&directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["scope"], "fixture_self_test");
    assert_eq!(result["result"]["outcome"]["code"], "passed");
    let journal = fs::read_to_string(directory.join("journal.jsonl")).unwrap();
    assert!(journal.contains("terminal_result"));
    assert!(fs::read(directory.join("request.bin"))
        .unwrap()
        .ends_with(b"\r\n\r\n{}"));
    assert!(fs::read(directory.join("response.bin"))
        .unwrap()
        .ends_with(b"{\"jamUnit\":{\"token\":\"synthetic\"}}"));
    for name in ["journal.jsonl", "request.bin", "response.bin"] {
        fs::remove_file(directory.join(name)).unwrap();
    }
    fs::remove_dir(directory).unwrap();
}

#[test]
fn fixture_self_test_executes_a_later_held_http_exchange() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = std::env::temp_dir().join(format!(
        "rtjam-cli-sequence-{}-{unique}",
        std::process::id()
    ));
    fs::create_dir(&directory).unwrap();
    let mut case: serde_json::Value = serde_json::from_slice(
        &fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/duration-hold.json"
        ))
        .unwrap(),
    )
    .unwrap();
    case["fixtures"][0]["request_id"] = serde_json::json!("registration");
    case["fixtures"][0]["subsequent"] = serde_json::json!([{
        "request_id": "p".repeat(128),
        "request": {"method": "PUT", "path": "/ping", "body": "{}"},
        "response": {"status": 200, "body": "{\"ok\":true}"}
    }]);
    case["schedule"]["arm"]["request_id"] = serde_json::json!("p".repeat(128));
    case["schedule"]["release"]["milliseconds"] = 20.into();
    case["schedule"]["release"]["tolerance_ms"] = 500.into();
    case["expectations"][0]["event"]["correlation_id"] = serde_json::json!("p".repeat(128));
    let case_path = directory.join("case.json");
    fs::write(&case_path, serde_json::to_vec(&case).unwrap()).unwrap();
    let output_path = directory.join("output");
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("fixture-self-test")
        .arg(&case_path)
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fs::read(output_path.join("request-02.bin"))
        .unwrap()
        .starts_with(b"PUT /ping "));
    assert!(fs::read(output_path.join("response-02.bin"))
        .unwrap()
        .ends_with(b"{\"ok\":true}"));
    for name in [
        "journal.jsonl",
        "request-01.bin",
        "response-01.bin",
        "request-02.bin",
        "response-02.bin",
    ] {
        fs::remove_file(output_path.join(name)).unwrap();
    }
    fs::remove_dir(output_path).unwrap();
    fs::remove_file(case_path).unwrap();
    fs::remove_dir(directory).unwrap();
}

#[test]
fn peer_self_test_journals_all_peer_lifecycles_and_raw_evidence() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("rtjam-cli-peers-{}-{unique}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("peer-self-test")
        .arg(&directory)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["scope"], "synthetic_peer_self_test");
    assert_eq!(result["result"]["outcome"]["code"], "passed");
    assert_eq!(result["result"]["cleanup"]["status"], "verified");
    let journal = fs::read_to_string(directory.join("journal.jsonl")).unwrap();
    let records: Vec<serde_json::Value> = journal
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for actor in ["http", "websocket", "udp"] {
        assert!(records
            .iter()
            .any(|r| r["actor"] == actor && r["event_type"] == "ready"));
        assert!(records
            .iter()
            .any(|r| r["actor"] == actor && r["event_type"] == "peer_stopped"));
        assert!(records
            .iter()
            .any(|r| r["actor"] == actor
                && r["details"]["raw"]["byte_count"].as_u64().unwrap_or(0) > 0));
    }
    assert_eq!(records.last().unwrap()["event_type"], "terminal_result");
    for entry in fs::read_dir(&directory).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
    fs::remove_dir(directory).unwrap();
}

#[test]
fn fixture_self_test_accepts_structural_json_matching() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("rtjam-cli-json-{}-{unique}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let mut case: serde_json::Value = serde_json::from_slice(
        &fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/duration-hold.json"
        ))
        .unwrap(),
    )
    .unwrap();
    case["requires"] = serde_json::json!(["http_response_hold_v1", "http_json_matching_v1"]);
    case["fixtures"][0]["request"]["body_match"] = serde_json::json!("json");
    case["schedule"]["release"]["milliseconds"] = 20.into();
    case["schedule"]["release"]["tolerance_ms"] = 500.into();
    let case_path = directory.join("case.json");
    fs::write(&case_path, serde_json::to_vec(&case).unwrap()).unwrap();
    let output_path = directory.join("output");
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("fixture-self-test")
        .arg(&case_path)
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for name in ["journal.jsonl", "request.bin", "response.bin"] {
        fs::remove_file(output_path.join(name)).unwrap();
    }
    fs::remove_dir(output_path).unwrap();
    fs::remove_file(case_path).unwrap();
    fs::remove_dir(directory).unwrap();
}

#[test]
fn fixture_self_test_reports_missing_expectation_and_still_cleans_up() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory =
        std::env::temp_dir().join(format!("rtjam-cli-failure-{}-{unique}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let mut case: serde_json::Value = serde_json::from_slice(
        &fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/event-hold.json"
        ))
        .unwrap(),
    )
    .unwrap();
    case["schedule"]["release"] = serde_json::json!({
        "kind": "elapsed", "milliseconds": 20, "tolerance_ms": 500
    });
    case["expectations"][0]["event"] = serde_json::json!({
        "actor": "driver", "kind": "test_driver_continue", "correlation_id": "request-1"
    });
    case["expectations"][0]["oracle_id"] = serde_json::json!("event-occurs-v1");
    let case_path = directory.join("case.json");
    fs::write(&case_path, serde_json::to_vec(&case).unwrap()).unwrap();
    let output_path = directory.join("output");
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("fixture-self-test")
        .arg(&case_path)
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["result"]["outcome"]["code"], "harness_error");
    assert_eq!(result["result"]["cleanup"]["status"], "verified");
    let journal = fs::read_to_string(output_path.join("journal.jsonl")).unwrap();
    assert!(journal.contains("\"event_type\":\"terminal_result\""));
    for name in ["journal.jsonl", "request.bin", "response.bin"] {
        fs::remove_file(output_path.join(name)).unwrap();
    }
    fs::remove_dir(output_path).unwrap();
    fs::remove_file(case_path).unwrap();
    fs::remove_dir(directory).unwrap();
}

#[test]
fn client_case_is_reported_blocked_before_creating_output() {
    let case = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/client-event-hold.json"
    );
    let validate = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .args(["validate", case])
        .output()
        .unwrap();
    assert!(validate.status.success());
    let text = String::from_utf8(validate.stdout).unwrap();
    assert!(text.contains("not executed"));
    assert!(text.contains("execution blocked"));

    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let output_path =
        std::env::temp_dir().join(format!("rtjam-blocked-{}-{unique}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("fixture-self-test")
        .arg(case)
        .arg(&output_path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["result"]["outcome"]["code"], "blocked");
    assert_eq!(result["result"]["cleanup"]["status"], "not_allocated");
    assert!(!output_path.exists());

    for mode in ["run", "run-audio", "network-probe"] {
        let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
            .arg(mode)
            .arg(case)
            .arg(&output_path)
            .arg("missing-manifest")
            .arg("missing-artifact")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["result"]["outcome"]["code"], "blocked");
        assert!(!output_path.exists());
    }
    for (mode, scope) in [
        ("audio-probe", "synthetic_audio_probe"),
        ("network-audio-probe", "synthetic_network_audio_probe"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
            .arg(mode)
            .arg(case)
            .arg(&output_path)
            .arg("missing-manifest")
            .arg("missing-artifact")
            .arg("sequence")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["scope"], scope);
        assert_eq!(result["result"]["outcome"]["code"], "blocked");
        assert!(!output_path.exists());
    }
}

#[test]
fn audio_probe_rejects_unknown_phase_before_allocation() {
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .args([
            "audio-probe",
            "missing-case",
            "unused-output",
            "missing-manifest",
            "missing-artifact",
            "unknown",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown audio phase"));
}
