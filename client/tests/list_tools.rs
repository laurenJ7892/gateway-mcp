use std::path::{Path, PathBuf};
use std::process::Command;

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

#[tokio::test]
async fn lists_count_words_and_most_common_word() {
    let names = gateway_client::list_tool_names(&build_gateway())
        .await
        .expect("tools/list");
    assert_eq!(
        names,
        vec!["count_words".to_string(), "most_common_word".to_string()]
    );
}

#[tokio::test]
async fn count_words_returns_three_for_one_two_three() {
    let result = gateway_client::count_words(&build_gateway(), "one two three")
        .await
        .expect("count_words");
    let value: serde_json::Value = serde_json::from_str(&result).expect("word count json");
    assert_eq!(value, serde_json::json!({"count": 3}));
}
