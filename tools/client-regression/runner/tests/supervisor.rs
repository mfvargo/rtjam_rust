use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

fn temporary() -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "rtjam-supervisor-test-{}-{unique}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    root
}

fn example(name: &str) -> Value {
    serde_json::from_slice(
        &fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("examples")
                .join(name),
        )
        .unwrap(),
    )
    .unwrap()
}

fn run_worker(root: &Path, case: &Value) -> (Value, Vec<Value>) {
    let case_path = root.join("case.json");
    let output = root.join("worker");
    fs::write(&case_path, serde_json::to_vec(case).unwrap()).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("internal-worker")
        .arg(&case_path)
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result =
        serde_json::from_slice(&fs::read(output.join("worker-result.json")).unwrap()).unwrap();
    let events = fs::read_to_string(output.join("worker-events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (result, events)
}

#[test]
fn worker_executes_both_holds_with_a_real_synthetic_process() {
    for (name, elapsed) in [("duration-hold.json", true), ("event-hold.json", false)] {
        let root = temporary();
        let mut case = example(name);
        if elapsed {
            case["schedule"]["release"]["milliseconds"] = json!(30);
            case["schedule"]["release"]["tolerance_ms"] = json!(1000);
        }
        let (result, events) = run_worker(&root, &case);
        assert_eq!(result["outcome"]["code"], "passed");
        assert_eq!(result["cleanup"]["status"], "verified");
        assert!(events
            .iter()
            .any(|e| e["event_type"] == "synthetic_process_started"));
        let find = |kind: &str| {
            events
                .iter()
                .find(|e| e["details"]["event"]["kind"] == kind)
                .unwrap()
        };
        let request = find("http_request_received");
        let held = find("http_response_held");
        let released = find("http_response_released");
        let timestamp = |event: &Value| event["details"]["source_monotonic_ns"].as_u64().unwrap();
        assert!(timestamp(request) <= timestamp(held));
        assert!(timestamp(held) <= timestamp(released));
        if elapsed {
            let hold_ns = timestamp(released) - timestamp(held);
            assert!((30_000_000..=1_030_000_000).contains(&hold_ns));
        } else {
            assert!(events
                .iter()
                .any(|e| e["event_type"] == "test_driver_continue"));
        }
        assert!(!fs::read(root.join("worker/request.bin"))
            .unwrap()
            .is_empty());
        assert!(!fs::read(root.join("worker/response.bin"))
            .unwrap()
            .is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn worker_executes_ordered_http_exchanges_when_either_response_is_held() {
    for (hold_ping, event_release) in [(false, false), (true, false), (true, true)] {
        let root = temporary();
        let mut case = example("duration-hold.json");
        case["fixtures"][0]["request_id"] = json!("registration");
        case["fixtures"][0]["subsequent"] = json!([{
            "request_id": "ping",
            "request": {"method": "PUT", "path": "/ping", "body": "{\"token\":\"synthetic\"}"},
            "response": {"status": 200, "body": "{\"ok\":true}"}
        }]);
        case["schedule"]["arm"]["request_id"] =
            json!(if hold_ping { "ping" } else { "registration" });
        if event_release {
            case["schedule"]["release"] = json!({
                "kind": "observed_event",
                "event": {"actor": "api", "kind": "http_request_received", "correlation_id": "ping"},
                "wait_deadline_ms": 1000,
                "on_missing": "case_timeout"
            });
        } else {
            case["schedule"]["release"]["milliseconds"] = json!(30);
            case["schedule"]["release"]["tolerance_ms"] = json!(1000);
        }
        case["expectations"] = json!([
            {"kind": "event_occurs", "event": {"actor": "api", "kind": "http_response_released", "correlation_id": "registration"}, "oracle_id": "response-release-v1"},
            {"kind": "event_occurs", "event": {"actor": "api", "kind": "http_response_released", "correlation_id": "ping"}, "oracle_id": "response-release-v1"}
        ]);
        let (result, events) = run_worker(&root, &case);
        assert_eq!(result["outcome"]["code"], "passed", "{result}");
        assert_eq!(result["cleanup"]["status"], "verified");
        let position = |kind: &str, id: &str| {
            events
                .iter()
                .position(|event| {
                    event["details"]["event"]["kind"] == kind
                        && event["details"]["event"]["correlation_id"] == id
                })
                .unwrap()
        };
        assert!(
            position("http_response_released", "registration")
                < position("http_request_received", "ping")
        );
        let held_id = if hold_ping { "ping" } else { "registration" };
        assert!(
            position("http_response_held", held_id) < position("http_response_released", held_id)
        );
        for index in 1..=2 {
            assert!(
                !fs::read(root.join(format!("worker/request-{index:02}.bin")))
                    .unwrap()
                    .is_empty()
            );
            assert!(
                !fs::read(root.join(format!("worker/response-{index:02}.bin")))
                    .unwrap()
                    .is_empty()
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn worker_reports_missing_event_and_cleans_up() {
    let root = temporary();
    let mut case = example("event-hold.json");
    case["fixtures"][1]["emit_continue"] = json!(false);
    case["schedule"]["release"]["wait_deadline_ms"] = json!(50);
    let (result, events) = run_worker(&root, &case);
    assert_eq!(result["outcome"]["code"], "case_timeout");
    assert_eq!(result["cleanup"]["status"], "verified");
    assert!(events
        .iter()
        .any(|e| e["details"]["event"]["kind"] == "http_response_held"));
    assert!(!events
        .iter()
        .any(|e| e["event_type"] == "release_confirmed"));
    assert!(!fs::read(root.join("worker/request.bin"))
        .unwrap()
        .is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn worker_reports_synthetic_process_failure() {
    let root = temporary();
    let mut case = example("duration-hold.json");
    case["schedule"]["release"]["milliseconds"] = json!(5000);
    case["schedule"]["release"]["tolerance_ms"] = json!(1000);
    let path = root.join("case.json");
    fs::write(&path, serde_json::to_vec(&case).unwrap()).unwrap();
    let mut worker = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .arg("internal-worker")
        .arg(&path)
        .arg(root.join("worker"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let pid = loop {
        assert!(
            Instant::now() < end,
            "worker did not start synthetic process"
        );
        let text = fs::read_to_string(root.join("worker/worker-events.jsonl")).unwrap_or_default();
        let events: Vec<Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let pid = events
            .iter()
            .find(|e| e["event_type"] == "synthetic_process_started")
            .and_then(|e| e["details"]["pid"].as_i64());
        if let Some(pid) = pid {
            if events
                .iter()
                .any(|e| e["details"]["event"]["kind"] == "http_response_held")
            {
                break pid as libc::pid_t;
            }
        }
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    assert!(worker.wait().unwrap().success());
    let result: Value =
        serde_json::from_slice(&fs::read(root.join("worker/worker-result.json")).unwrap()).unwrap();
    assert_eq!(result["outcome"]["code"], "harness_error");
    assert_eq!(result["cleanup"]["status"], "verified");
    fs::remove_dir_all(root).unwrap();
}

fn fake_run(root: &Path, image: &str, script: &str, corrupt_artifact: bool) -> Value {
    let docker = root.join("docker");
    fs::write(&docker, script).unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o700)).unwrap();
    let artifact = b"synthetic artifact";
    fs::write(root.join("artifact"), artifact).unwrap();
    let manifest = serde_json::to_vec(&json!({
        "artifact_role": "reference",
        "artifact": {"path": "artifact", "sha256": format!("{:x}", Sha256::digest(artifact))}
    }))
    .unwrap();
    fs::write(root.join("manifest.json"), &manifest).unwrap();
    if corrupt_artifact {
        fs::write(root.join("artifact"), b"modified artifact").unwrap();
    }
    let mut case = example("duration-hold.json");
    case["artifact"]["manifest_sha256"] = json!(format!("{:x}", Sha256::digest(&manifest)));
    case["environment"]["image_sha256"] = json!(image);
    fs::write(root.join("case.json"), serde_json::to_vec(&case).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .env("PATH", root)
        .args(["run"])
        .arg(root.join("case.json"))
        .arg(root.join("output"))
        .arg(root.join("manifest.json"))
        .arg(root.join("artifact"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn unconfirmed_container_creation_retains_primary_and_cleanup_failure() {
    let root = temporary();
    let image = "a".repeat(64);
    let script = format!("#!/bin/sh\nif [ \"$1\" = context ]; then printf 'test'; exit 0; fi\nif [ \"$1\" = image ]; then printf '[{{\"Id\":\"sha256:{image}\"}}]'; exit 0; fi\nexit 1\n");
    let result = fake_run(&root, &image, &script, false);
    assert_eq!(result["result"]["outcome"]["code"], "cleanup_failure");
    assert_eq!(result["result"]["prior_outcome"]["code"], "harness_error");
    let journal = fs::read_to_string(root.join("output/journal.jsonl")).unwrap();
    assert_eq!(
        journal
            .lines()
            .filter(|line| line.contains("\"event_type\":\"terminal_result\""))
            .count(),
        1
    );
    assert!(journal.contains("container_create_intent"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn container_removal_failure_preserves_the_original_failure() {
    let root = temporary();
    let image = "a".repeat(64);
    let id = "b".repeat(64);
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = context ]; then printf 'test'; exit 0; fi\n\
         if [ \"$1\" = image ]; then printf '[{{\"Id\":\"sha256:{image}\"}}]'; exit 0; fi\n\
         if [ \"$1\" = create ]; then printf '{id}'; exit 0; fi\n\
         if [ \"$1\" = container ] && [ \"$2\" = inspect ]; then printf '[{{\"Image\":\"sha256:{image}\",\"HostConfig\":{{\"NetworkMode\":\"none\",\"Privileged\":false,\"Devices\":null,\"CapDrop\":[\"ALL\"]}},\"Mounts\":[]}}]'; exit 0; fi\n\
         if [ \"$1\" = cp ]; then exit 0; fi\n\
         if [ \"$1\" = start ]; then printf 'startup failure' >&2; exit 1; fi\n\
         if [ \"$1\" = rm ]; then printf 'removal failure' >&2; exit 1; fi\n\
         exit 1\n"
    );
    let result = fake_run(&root, &image, &script, false);
    assert_eq!(result["result"]["outcome"]["code"], "cleanup_failure");
    assert!(result["result"]["outcome"]["reason"]
        .as_str()
        .unwrap()
        .contains("removal failure"));
    assert_eq!(result["result"]["prior_outcome"]["code"], "harness_error");
    assert!(result["result"]["prior_outcome"]["reason"]
        .as_str()
        .unwrap()
        .contains("startup failure"));
    let summary: Value =
        serde_json::from_slice(&fs::read(root.join("output/summary.json")).unwrap()).unwrap();
    assert_eq!(summary["primary_outcome"]["code"], "harness_error");
    assert_eq!(summary["cleanup"]["status"], "failed");
    assert!(root.join("output/failure.txt").exists());
    let journal = fs::read_to_string(root.join("output/journal.jsonl")).unwrap();
    assert_eq!(
        journal
            .lines()
            .filter(|line| line.contains("\"event_type\":\"terminal_result\""))
            .count(),
        1
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_summary_write_retains_primary_failure_and_cleanup() {
    let root = temporary();
    let image = "a".repeat(64);
    let id = "b".repeat(64);
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = context ]; then printf 'test'; exit 0; fi\n\
         if [ \"$1\" = image ]; then printf '[{{\"Id\":\"sha256:{image}\"}}]'; exit 0; fi\n\
         if [ \"$1\" = create ]; then printf '{id}'; exit 0; fi\n\
         if [ \"$1\" = container ] && [ \"$2\" = inspect ]; then printf '[{{\"Image\":\"sha256:{image}\",\"HostConfig\":{{\"NetworkMode\":\"none\",\"Privileged\":false,\"Devices\":null,\"CapDrop\":[\"ALL\"]}},\"Mounts\":[]}}]'; exit 0; fi\n\
         if [ \"$1\" = cp ]; then exit 0; fi\n\
         if [ \"$1\" = start ]; then /bin/mkdir '{root}/output/summary.json'; echo startup-failure >&2; exit 1; fi\n\
         if [ \"$1\" = rm ]; then exit 0; fi\n\
         if [ \"$1\" = container ] && [ \"$2\" = ls ]; then exit 0; fi\n\
         exit 1\n",
        root = root.display(),
    );
    let result = fake_run(&root, &image, &script, false);
    let outcome = &result["result"]["outcome"];
    assert_eq!(outcome["code"], "harness_error");
    assert!(outcome["reason"]
        .as_str()
        .unwrap()
        .contains("startup-failure"));
    assert!(outcome["reason"]
        .as_str()
        .unwrap()
        .contains("summary incomplete"));
    assert_eq!(result["result"]["cleanup"]["status"], "verified");
    assert!(root.join("output/failure.txt").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mismatched_artifact_blocks_before_container_creation() {
    let root = temporary();
    let image = "a".repeat(64);
    let script = "#!/bin/sh\nif [ \"$1\" = context ]; then printf 'test'; exit 0; fi\nexit 1\n";
    let result = fake_run(&root, &image, script, true);
    assert_eq!(result["result"]["outcome"]["code"], "blocked");
    assert_eq!(result["result"]["cleanup"]["status"], "not_allocated");
    let journal = fs::read_to_string(root.join("output/journal.jsonl")).unwrap();
    assert!(!journal.contains("container_create_intent"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cleanup_removes_container_when_cleanup_log_cannot_be_created() {
    let root = temporary();
    let image = "a".repeat(64);
    let id = "b".repeat(64);
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = context ]; then printf 'test'; exit 0; fi\n\
         if [ \"$1\" = image ]; then printf '[{{\"Id\":\"sha256:{image}\"}}]'; exit 0; fi\n\
         if [ \"$1\" = create ]; then printf '{id}'; exit 0; fi\n\
         if [ \"$1\" = container ] && [ \"$2\" = inspect ]; then printf '[{{\"Image\":\"sha256:{image}\",\"HostConfig\":{{\"NetworkMode\":\"none\",\"Privileged\":false,\"Devices\":null,\"CapDrop\":[\"ALL\"]}},\"Mounts\":[]}}]'; exit 0; fi\n\
         if [ \"$1\" = cp ]; then exit 0; fi\n\
         if [ \"$1\" = start ]; then /bin/mkdir '{root}/output/docker-10-stdout'; echo startup-failure >&2; exit 1; fi\n\
         if [ \"$1\" = rm ]; then printf removed > '{root}/removed'; exit 0; fi\n\
         if [ \"$1\" = container ] && [ \"$2\" = ls ]; then exit 0; fi\n\
         exit 1\n",
        root = root.display(),
    );
    let docker = root.join("docker");
    fs::write(&docker, script).unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o700)).unwrap();
    let artifact = b"synthetic artifact";
    fs::write(root.join("artifact"), artifact).unwrap();
    let manifest = serde_json::to_vec(&json!({
        "artifact_role": "reference",
        "artifact": {"path": "artifact", "sha256": format!("{:x}", Sha256::digest(artifact))}
    }))
    .unwrap();
    fs::write(root.join("manifest.json"), &manifest).unwrap();
    let mut case = example("duration-hold.json");
    case["artifact"]["manifest_sha256"] = json!(format!("{:x}", Sha256::digest(&manifest)));
    case["environment"]["image_sha256"] = json!(image);
    fs::write(root.join("case.json"), serde_json::to_vec(&case).unwrap()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rtjam-regression-runner"))
        .env("PATH", &root)
        .arg("run")
        .arg(root.join("case.json"))
        .arg(root.join("output"))
        .arg(root.join("manifest.json"))
        .arg(root.join("artifact"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cleanup reporting failed"), "{stderr}");
    assert!(stderr.contains("startup-failure"), "{stderr}");
    assert!(root.join("removed").exists());
    fs::remove_dir_all(root).unwrap();
}
