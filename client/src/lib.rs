//! Spawns `gateway` over stdio and lists its tools.

use std::fmt;
use std::path::{Path, PathBuf};

use rmcp::ServiceExt;
use rmcp::model::{ClientCapabilities, ClientConfig, Implementation};
use rmcp::transport::{ConfigureCommandExt, TokioChildProcess};
use tokio::process::Command;

const BUILD_HINT: &str = "cargo build --manifest-path gateway/rust/Cargo.toml --bin gateway";

#[derive(Debug)]
pub struct ClientError {
    message: String,
}

impl ClientError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ClientError {}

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
        ClientError::new(format!("Reading the current directory failed: {error}"))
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
    let request_file = temp_request_file()?;
    let transport = TokioChildProcess::new(Command::new(gateway).configure(|command| {
        command.env("GATEWAY_USER_REQUEST_FILE", &request_file);
    }))
    .map_err(|error| ClientError::new(format!("Starting {} failed: {error}", gateway.display())))?;
    let config = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("gateway-client", "0.1.0"),
    );
    let running = config
        .serve(transport)
        .await
        .map_err(|error| ClientError::new(format!("initialize failed: {error}")))?;
    let listed = match running.list_tools(None).await {
        Ok(listed) => listed,
        Err(error) => {
            let _ = running.cancel().await;
            return Err(ClientError::new(format!("tools/list failed: {error}")));
        }
    };
    let names = listed
        .tools
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    running
        .cancel()
        .await
        .map_err(|error| ClientError::new(format!("Stopping the gateway failed: {error}")))?;
    Ok(names)
}

fn require_file(path: PathBuf) -> Result<PathBuf, ClientError> {
    if path.is_file() {
        Ok(path)
    } else {
        Err(ClientError::new(format!(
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
    ClientError::new(format!(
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

fn temp_request_file() -> Result<PathBuf, ClientError> {
    let path = std::env::temp_dir().join(format!(
        "gateway-client-{}-user-request",
        std::process::id()
    ));
    std::fs::write(&path, "")
        .map_err(|error| ClientError::new(format!("Writing {} failed: {error}", path.display())))?;
    Ok(path)
}
