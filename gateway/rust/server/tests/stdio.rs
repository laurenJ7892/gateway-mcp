use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_gateway")
}

#[tokio::test]
async fn unset_request_file_exits() {
    let output = Command::new(bin())
        .env_remove("GATEWAY_USER_REQUEST_FILE")
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(
        "GATEWAY_USER_REQUEST_FILE is unset. Start the server with .cursor/run-gateway-mcp.sh."
    ));
    assert!(output.stdout.is_empty());
}

#[tokio::test]
async fn tools_list_and_count_words_match_the_reference() {
    let dir = temp_dir();
    let request = dir.join("user-request");
    write_grant(&request, "one two three", "count_words", "tok");
    let mut session = Session::spawn(&request).await;
    let listed = session
        .request(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }))
        .await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "count_words");
    assert_eq!(
        tools[0]["description"],
        "Count words by splitting on whitespace."
    );
    assert_eq!(
        tools[0]["inputSchema"]["properties"]["text"]["description"],
        "Words are split on whitespace."
    );
    assert_eq!(tools[0]["outputSchema"]["title"], "WordCount");
    assert_eq!(tools[0]["annotations"]["readOnlyHint"], true);
    assert_eq!(tools[0]["annotations"]["destructiveHint"], false);
    assert_eq!(tools[0]["annotations"]["openWorldHint"], false);
    assert!(tools[0]["annotations"].get("idempotentHint").is_none());
    assert_eq!(tools[1]["name"], "most_common_word");
    assert_eq!(
        tools[1]["description"],
        "Find most common word in the text."
    );

    let counted = session
        .request(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "count_words",
                "arguments": {"text": "one two three", "_gateway_grant": "tok"}
            }
        }))
        .await;
    assert!(counted.get("error").is_none(), "{counted}");
    assert_eq!(counted["result"]["structuredContent"], json!({"count": 3}));
    assert_eq!(
        counted["result"]["content"][0]["text"],
        "{\n  \"count\": 3\n}"
    );
    assert_eq!(counted["result"]["isError"], false);
    let stderr = session.finish().await;
    assert!(stderr.contains("count_words completed in"));
    assert!(stderr.contains("ms"));
    assert!(!stderr.contains("{\n  \"count\""));
}

#[tokio::test]
async fn most_common_word_needs_approval_and_drops_the_grant() {
    let dir = temp_dir();
    let request = dir.join("user-request");
    let text = "one\ttwo\none";
    write_grant(&request, text, "most_common_word", "tok");
    let mut session = Session::spawn(&request).await;
    let response = session
        .request(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "most_common_word",
                "arguments": {"text": text, "_gateway_grant": "tok"}
            }
        }))
        .await;
    assert_eq!(response["error"]["code"], -32005);
    assert_eq!(
        response["error"]["message"],
        "most_common_word needs human approval."
    );
    session.finish().await;
    let store: Value = serde_json::from_str(&std::fs::read_to_string(&request).unwrap()).unwrap();
    assert_eq!(store["grants"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn a_fifth_concurrent_call_is_refused() {
    let dir = temp_dir();
    let request = dir.join("user-request");
    let now = now_secs();
    let grants: Vec<_> = (1..=5)
        .map(|index| {
            json!({
                "generation_id": "gen",
                "prompt": "one two three",
                "tool": "count_words",
                "arguments": {"text": "one two three"},
                "issued_at": now,
                "token": format!("tok-{index}")
            })
        })
        .collect();
    let store = json!({"prompts": {"gen": "one two three"}, "grants": grants});
    std::fs::write(&request, serde_json::to_string(&store).unwrap()).unwrap();
    let mut session = Session::spawn_with_delay(&request, 400).await;
    for index in 1..=5 {
        session
            .write(&json!({
                "jsonrpc": "2.0",
                "id": index + 1,
                "method": "tools/call",
                "params": {
                    "name": "count_words",
                    "arguments": {
                        "text": "one two three",
                        "_gateway_grant": format!("tok-{index}")
                    }
                }
            }))
            .await;
    }
    let mut codes = Vec::new();
    let mut successes = 0;
    for _ in 0..5 {
        let response = session.read().await;
        if response.get("error").is_some() {
            codes.push(response["error"]["code"].as_i64().unwrap());
        } else {
            successes += 1;
            assert_eq!(response["result"]["structuredContent"]["count"], 3);
        }
    }
    assert_eq!(successes, 4);
    assert_eq!(codes, vec![-32000]);
    session.finish().await;
}

struct Session {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: BufReader<tokio::process::ChildStdout>,
    stderr: tokio::task::JoinHandle<String>,
}

impl Session {
    async fn spawn(request: &std::path::Path) -> Self {
        Self::spawn_with_delay(request, 0).await
    }

    async fn spawn_with_delay(request: &std::path::Path, delay_ms: u64) -> Self {
        let mut command = Command::new(bin());
        command
            .env("GATEWAY_USER_REQUEST_FILE", request)
            .env_remove("GATEWAY_TOOL_DELAY_MS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if delay_ms > 0 {
            command.env("GATEWAY_TOOL_DELAY_MS", delay_ms.to_string());
        }
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut stderr = child.stderr.take().unwrap();
        let stderr = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf).await;
            String::from_utf8_lossy(&buf).into_owned()
        });
        let mut session = Self {
            child,
            stdin,
            stdout,
            stderr,
        };
        let init = session
            .request(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2026-07-28",
                    "capabilities": {},
                    "clientInfo": {"name": "stdio-test", "version": "0.0.0"}
                }
            }))
            .await;
        assert_eq!(init["result"]["serverInfo"]["name"], "Word Counter");
        assert_eq!(init["result"]["serverInfo"]["version"], "0.1.0");
        session
            .write(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .await;
        session
    }

    async fn request(&mut self, message: Value) -> Value {
        self.write(&message).await;
        self.read().await
    }

    async fn write(&mut self, message: &Value) -> () {
        let line = format!("{message}\n");
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn read(&mut self) -> Value {
        let mut line = String::new();
        timeout(Duration::from_secs(5), self.stdout.read_line(&mut line))
            .await
            .expect("timed out waiting for stdout")
            .unwrap();
        serde_json::from_str(line.trim())
            .unwrap_or_else(|error| panic!("stdout was not JSON-RPC ({error}): {line}"))
    }

    async fn finish(mut self) -> String {
        drop(self.stdin);
        let _ = timeout(Duration::from_secs(2), self.child.wait()).await;
        let _ = self.child.kill().await;
        timeout(Duration::from_secs(2), self.stderr)
            .await
            .unwrap_or_else(|_| panic!("stderr drain timed out"))
            .unwrap_or_default()
    }
}

fn write_grant(path: &std::path::Path, prompt: &str, tool: &str, token: &str) {
    let store = json!({
        "prompts": {"gen": prompt},
        "grants": [{
            "generation_id": "gen",
            "prompt": prompt,
            "tool": tool,
            "arguments": {"text": prompt},
            "issued_at": now_secs(),
            "token": token
        }]
    });
    std::fs::write(path, serde_json::to_string(&store).unwrap()).unwrap();
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn temp_dir() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "gateway-stdio-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}
