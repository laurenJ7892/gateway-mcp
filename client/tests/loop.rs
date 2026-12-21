use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use gateway_client::{
    CountWordsStub, LoopingCountWordsStub, MAX_TURNS, Message, pending_stop_message, run_loop,
};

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
async fn two_turn_count_words_returns_the_stub_answer() {
    let prompt = "one two three";
    let mut stub = CountWordsStub::new(prompt);
    let answer = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop(&build_gateway(), prompt, |messages, tools| {
            stub.turn(messages, tools)
        }),
    )
    .await
    .expect("loop timed out")
    .expect("stub loop");
    assert_eq!(answer, "The text has 3 words.");
}

#[tokio::test]
async fn turn_cap_stops_a_looping_stub() {
    let prompt = "one two three";
    let mut stub = LoopingCountWordsStub::new(prompt);
    let error = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop(&build_gateway(), prompt, |messages, tools| {
            stub.turn(messages, tools)
        }),
    )
    .await
    .expect("loop timed out")
    .expect_err("looping stub should hit the turn cap");
    let pending = gateway_client::ToolCall {
        id: "call-4".to_string(),
        name: "count_words".to_string(),
        arguments: serde_json::Map::new(),
    };
    assert_eq!(
        error.to_string(),
        pending_stop_message(MAX_TURNS, &[pending])
    );
    assert_eq!(stub.turns(), MAX_TURNS);
    let last = stub.seen().last().expect("last model turn");
    let tool_results = last
        .iter()
        .filter(|message| matches!(message, Message::Tool { .. }))
        .count();
    assert_eq!(tool_results, MAX_TURNS - 1);
}
