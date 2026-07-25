#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::process::Command;

fn cargo_binary(name: &str) -> PathBuf {
    let key = format!("CARGO_BIN_EXE_{name}");
    std::env::var_os(&key).map(PathBuf::from).unwrap_or_else(|| {
        panic!("BROKER_WORKER_BINARY_MISSING: Cargo did not build {name} for the integration fixture")
    })
}

#[test]
fn external_systemd_supervisor_owns_generation_and_absence_proof() {
    let broker = cargo_binary("libpglite-native-broker");
    let worker = cargo_binary("libpglite-native-worker");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/durable_supervisor_linux.sh");
    let data_dir =
        std::env::temp_dir().join(format!("libpglite-supervisor-red-{}", std::process::id()));

    let status = Command::new(&fixture)
        .arg(&broker)
        .arg(&worker)
        .arg(&data_dir)
        .status()
        .expect("launch real Linux durable-supervisor fixture");

    assert!(
        status.success(),
        "Linux durable-supervisor fixture failed: {status}"
    );
}
