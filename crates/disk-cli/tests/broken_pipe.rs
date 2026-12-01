//! A closed stdout must not turn a finished scan into an error (REL-001).

use std::process::{Command, Stdio};

const CLI: &str = env!("CARGO_BIN_EXE_disk-cli");

// covers: REL-001
#[test]
fn closed_stdout_exits_zero_and_prints_nothing_on_stderr() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("file"), b"x").expect("fixture file");

    let mut child = Command::new(CLI)
        .arg("scan")
        .arg(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn disk-cli");

    // Close the read end before the scan writes its report, so the write
    // fails with EPIPE.
    drop(child.stdout.take());

    let output = child.wait_with_output().expect("wait for disk-cli");
    assert!(
        output.status.success(),
        "exit status {:?}, stderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// covers: REL-001
#[test]
fn json_report_still_reaches_an_open_stdout() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("file"), b"x").expect("fixture file");

    let mut child = Command::new(CLI)
        .arg("scan")
        .arg("--json")
        .arg(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn disk-cli");

    // Write nothing, read everything: the pipe stays open until the child is
    // done, so the report must be complete and valid JSON.
    let mut stdout = child.stdout.take().expect("stdout pipe");
    let mut json = Vec::new();
    std::io::Read::read_to_end(&mut stdout, &mut json).expect("read stdout");
    let output = child.wait_with_output().expect("wait for disk-cli");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&json).expect("valid JSON report");
    assert_eq!(value["files"].as_u64(), Some(1));
}
