use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn build_gateway() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gateway/rust/Cargo.toml");
    let manifest = manifest
        .canonicalize()
        .expect("gateway/rust/Cargo.toml exists");
    let status = Command::new("cargo")
        .args(["build", "--bin", "gateway", "--manifest-path"])
        .arg(&manifest)
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .expect("cargo build gateway");
    assert!(status.success(), "gateway build failed");
    manifest
        .parent()
        .expect("gateway/rust")
        .join("target/debug/gateway")
}

fn build_client() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let status = Command::new("cargo")
        .args(["build", "--bin", "client", "--manifest-path"])
        .arg(&manifest)
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .expect("cargo build client");
    assert!(status.success(), "client build failed");
    Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/client")
}

#[test]
fn prompt_without_api_key_asks_to_set_the_key() {
    let gateway = build_gateway();
    let client = build_client();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let log_dir = std::env::temp_dir().join(format!(
        "gateway-client-cli-log-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&log_dir).expect("log dir");
    let output = Command::new(&client)
        .arg("How many words are in 'one two three'?")
        .env("GATEWAY_BIN", &gateway)
        .env("GATEWAY_CLIENT_LOG_DIR", &log_dir)
        .env("XAI_API_KEY", "")
        .env_remove("TRIES")
        .output()
        .expect("client");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let _ = std::fs::remove_dir_all(&log_dir);
    assert!(!output.status.success());
    assert!(
        stderr.contains("model: Set XAI_API_KEY."),
        "stderr was {stderr}"
    );
}
