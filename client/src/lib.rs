//! Spawns `gateway` over stdio, lists its tools, and calls `count_words`.
//! [`run_loop`] runs a stubbed tool-calling loop. [`run_prompt`] asks the live model.

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use serde_json::{Map, Value, json};
use tokio::process::Command;

mod config;
mod errors;
mod log;
mod model;
mod retry;
#[path = "loop.rs"]
mod tool_loop;

pub use config::{Config, load_env, read_config};
pub use errors::{ClientError, FailureKind, Source, failure_kind, needs_approval};
pub use log::{Transcript, log_directory};
pub use model::{LiveModel, MODEL, SYSTEM, XAI_BASE_URL, function_tools};
pub use tool_loop::{
    Approve, CountWordsStub, ListedTool, LoopingCountWordsStub, MAX_TURNS, Message, ModelTurn,
    MostCommonWordStub, NEEDS_APPROVAL_CODE, ToolCall, ToolOutputCallStub, confirm_approval,
    pending_stop_message, run_loop, run_loop_with, run_loop_with_max_turns, run_prompt,
};

const BUILD_HINT: &str = "cargo build --manifest-path gateway/rust/Cargo.toml --bin gateway";
const GRANT_ARGUMENT: &str = "_gateway_grant";
const GRANT_TOKEN: &str = "client";

/// `explicit`, then `GATEWAY_BIN`, then `target/debug/gateway`, then `target/release/gateway`.
pub fn gateway_binary(explicit: Option<String>) -> Result<PathBuf, ClientError> {
    if let Some(path) = explicit {
        return require_file(PathBuf::from(path));
    }
    if let Ok(path) = std::env::var("GATEWAY_BIN") {
        if !path.is_empty() {
            return require_file(PathBuf::from(path));
        }
    }
    let start = std::env::current_dir().map_err(|error| {
        ClientError::gateway(format!("Reading the current directory failed: {error}"))
    })?;
    let Some(manifest) = find_gateway_manifest(&start) else {
        return Err(missing_binary(None));
    };
    let root = manifest
        .parent()
        .ok_or_else(|| missing_binary(Some(manifest.as_path())))?;
    let debug = root.join("target/debug/gateway");
    if debug.is_file() {
        return Ok(debug);
    }
    let release = root.join("target/release/gateway");
    if release.is_file() {
        return Ok(release);
    }
    Err(missing_binary(Some(&manifest)))
}

/// Runs `initialize` and `tools/list` against `gateway` and returns the tool names.
pub async fn list_tool_names(gateway: &Path) -> Result<Vec<String>, ClientError> {
    let request = TempRequest::new()?;
    write_private_file(&request.file, b"")?;
    let running = connect(gateway, &request.file).await?;
    let listed = match running.list_tools(None).await {
        Ok(listed) => listed,
        Err(error) => {
            let _ = running.cancel().await;
            return Err(ClientError::gateway(format!("tools/list failed: {error}")));
        }
    };
    let names = listed
        .tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    stop(running).await?;
    Ok(names)
}

/// Calls `count_words` with `text` and returns `structured_content` as compact JSON.
pub async fn count_words(gateway: &Path, text: &str) -> Result<String, ClientError> {
    let request = TempRequest::new()?;
    write_count_words_grant(&request.file, text, GRANT_TOKEN)?;
    let running = connect(gateway, &request.file).await?;
    let mut arguments = Map::new();
    arguments.insert("text".to_string(), Value::String(text.to_string()));
    arguments.insert(
        GRANT_ARGUMENT.to_string(),
        Value::String(GRANT_TOKEN.to_string()),
    );
    let result = match running
        .call_tool(CallToolRequestParams::new("count_words").with_arguments(arguments))
        .await
    {
        Ok(result) => result,
        Err(error) => {
            let _ = running.cancel().await;
            return Err(ClientError::gateway(format!("tools/call failed: {error}")));
        }
    };
    stop(running).await?;
    if result.is_error == Some(true) {
        return Err(ClientError::gateway(content_text(
            &result.content,
            "count_words returned an error.",
        )));
    }
    let Some(structured) = result.structured_content else {
        return Err(ClientError::gateway(
            "count_words returned no structured_content.",
        ));
    };
    serde_json::to_string(&structured)
        .map_err(|error| ClientError::gateway(format!("Encoding the word count failed: {error}")))
}

async fn connect(
    gateway: &Path,
    request_file: &Path,
) -> Result<RunningService<RoleClient, ClientConfig>, ClientError> {
    let transport = TokioChildProcess::new(Command::new(gateway).configure(|command| {
        command.env_remove("XAI_API_KEY");
        command.env("GATEWAY_USER_REQUEST_FILE", request_file);
    }))
    .map_err(|error| {
        ClientError::gateway(format!("Starting {} failed: {error}", gateway.display()))
    })?;
    let config = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("gateway-client", "0.1.0"),
    );
    config
        .serve(transport)
        .await
        .map_err(|error| ClientError::gateway(format!("initialize failed: {error}")))
}

async fn stop(running: RunningService<RoleClient, ClientConfig>) -> Result<(), ClientError> {
    running
        .cancel()
        .await
        .map_err(|error| ClientError::gateway(format!("Stopping the gateway failed: {error}")))?;
    Ok(())
}

fn content_text(content: &[rmcp::model::ContentBlock], empty: &str) -> String {
    let parts: Vec<&str> = content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.as_str()))
        .collect();
    if parts.is_empty() {
        empty.to_string()
    } else {
        parts.join("\n")
    }
}

fn write_count_words_grant(path: &Path, text: &str, token: &str) -> Result<(), ClientError> {
    let store = json!({
        "prompts": {"gen": text},
        "grants": [{
            "generation_id": "gen",
            "prompt": text,
            "tool": "count_words",
            "arguments": {"text": text},
            "issued_at": now_secs(),
            "token": token
        }]
    });
    write_private_file(path, serde_json::to_string(&store).unwrap().as_bytes())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), ClientError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    write_with_options(path, bytes, options)
}

fn replace_private_file(path: &Path, bytes: &[u8]) -> Result<(), ClientError> {
    let mut options = OpenOptions::new();
    options.write(true).truncate(true);
    write_with_options(path, bytes, options)
}

fn write_with_options(
    path: &Path,
    bytes: &[u8],
    mut options: OpenOptions,
) -> Result<(), ClientError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path).map_err(|error| {
        ClientError::gateway(format!("Writing {} failed: {error}", path.display()))
    })?;
    file.write_all(bytes).map_err(|error| {
        ClientError::gateway(format!("Writing {} failed: {error}", path.display()))
    })?;
    Ok(())
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

fn require_file(path: PathBuf) -> Result<PathBuf, ClientError> {
    if path.is_file() {
        Ok(path)
    } else {
        Err(ClientError::gateway(format!(
            "{} is not a file. Build it with `{BUILD_HINT}`.",
            path.display()
        )))
    }
}

fn missing_binary(manifest: Option<&Path>) -> ClientError {
    let command = match manifest {
        Some(path) => format!(
            "cargo build --manifest-path {} --bin gateway",
            path.display()
        ),
        None => BUILD_HINT.to_string(),
    };
    ClientError::gateway(format!(
        "The gateway binary is missing. Build it with `{command}`."
    ))
}

fn find_gateway_manifest(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        let candidate = current.join("gateway/rust/Cargo.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = current.parent();
    }
    None
}

struct TempRequest {
    dir: PathBuf,
    file: PathBuf,
}

impl TempRequest {
    fn new() -> Result<Self, ClientError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-{}-{}-{}",
            std::process::id(),
            nanos,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir).map_err(|error| {
            ClientError::gateway(format!("Creating {} failed: {error}", dir.display()))
        })?;
        Ok(Self {
            file: dir.join("user-request"),
            dir,
        })
    }
}

impl Drop for TempRequest {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn temp_request_dir_and_file_are_owner_only() {
        let request = TempRequest::new().expect("temp request");
        write_private_file(&request.file, b"{}").expect("write grant");
        let dir_mode = std::fs::metadata(&request.dir)
            .expect("dir metadata")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = std::fs::metadata(&request.file)
            .expect("file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }
}
