use std::process::Command;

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
