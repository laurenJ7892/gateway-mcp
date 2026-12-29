//! Append one JSON object per line for a single client run.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::ClientError;
use crate::errors::{FailureKind, ToolFields, failure_kind};
use crate::tool_loop::{ListedTool, ToolCall};

/// The `logs` directory next to this crate's `Cargo.toml`.
pub fn log_directory() -> Result<PathBuf, ClientError> {
    if let Ok(path) = std::env::var("GATEWAY_CLIENT_LOG_DIR") {
        if !path.is_empty() {
            return Ok(PathBuf::from(path));
        }
    }
    let mut starts = Vec::new();
    if let Ok(dir) = std::env::current_dir() {
        starts.push(dir);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            starts.push(dir.to_path_buf());
        }
    }
    starts.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    for start in starts {
        if let Some(root) = nearest_client_root(&start) {
            return Ok(root.join("logs"));
        }
    }
    Err(ClientError::log("Could not find the client project."))
}

fn nearest_client_root(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        let manifest = current.join("Cargo.toml");
        if manifest.is_file() && current.join("src/lib.rs").is_file() {
            if let Ok(text) = fs::read_to_string(&manifest) {
                if text.contains("name = \"gateway-client\"") {
                    return Some(current.to_path_buf());
                }
            }
        }
        let nested = current.join("client/Cargo.toml");
        if nested.is_file() {
            return Some(current.join("client"));
        }
        dir = current.parent();
    }
    None
}

/// A JSONL file of one client run.
pub struct Transcript {
    path: PathBuf,
}

impl Transcript {
    /// Create one JSONL file in `directory`.
    ///
    /// A directory created here has mode `0700`. An existing directory keeps
    /// its mode. The file mode is `0600`.
    pub fn create(directory: &Path) -> Result<Self, ClientError> {
        if !directory.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(directory)
                .map_err(|error| ClientError::log(format!("Could not write the log: {error}")))?;
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = directory.join(format!(
            "{nanos}-{}-{}.jsonl",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&path)
            .map_err(|error| ClientError::log(format!("Could not write the log: {error}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .map_err(|error| ClientError::log(format!("Could not write the log: {error}")))?;
        }
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn user_request(&self) -> Result<(), ClientError> {
        self.write(json!({
            "event": "user_request",
            "source": "user_request",
            "trust": "trusted",
        }))
    }

    pub fn tools_listed(
        &self,
        tools: &[ListedTool],
        model: &str,
        instructions: &str,
    ) -> Result<(), ClientError> {
        let records: Vec<Value> = tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "input_schema": tool.input_schema,
                })
            })
            .collect();
        self.write(json!({
            "event": "tools_listed",
            "model": model,
            "instructions": instructions,
            "tools": records,
        }))
    }

    pub fn model_response(
        &self,
        round_index: usize,
        content: Option<&str>,
        tool_calls: &[ToolCall],
        prompt: &str,
        prior_outputs: &[String],
    ) -> Result<(), ClientError> {
        let calls: Vec<Value> = tool_calls
            .iter()
            .map(|call| {
                let (source, trust) = call_label(prompt, call, prior_outputs);
                let mut record = json!({
                    "id": call.id,
                    "name": call.name,
                    "source": source,
                    "trust": trust,
                });
                if let Some(error) = &call.error {
                    record["error"] = json!(error);
                }
                record
            })
            .collect();
        self.write(json!({
            "event": "model_response",
            "round": round_index,
            "content": content,
            "tool_calls": calls,
        }))
    }

    pub fn tool_result(
        &self,
        round_index: usize,
        name: &str,
        fields: &ToolFields,
    ) -> Result<(), ClientError> {
        let mut record = json!({
            "event": "tool_result",
            "round": round_index,
            "name": name,
            "ok": fields.ok,
            "source": "tool_output",
            "trust": "untrusted",
        });
        if let Some(code) = fields.code {
            record["code"] = json!(code);
        }
        if fields.retried {
            record["retried"] = json!(true);
        }
        if let Some(kind) = failure_kind(fields) {
            record["kind"] = json!(kind_name(kind));
        }
        self.write(record)
    }

    pub fn approval(
        &self,
        round_index: usize,
        name: &str,
        allowed: bool,
    ) -> Result<(), ClientError> {
        self.write(json!({
            "event": "approval",
            "round": round_index,
            "name": name,
            "allowed": allowed,
        }))
    }

    pub fn final_answer(&self, content: &str) -> Result<(), ClientError> {
        self.write(json!({
            "event": "final",
            "stop": "final",
            "content": content,
        }))
    }

    pub fn final_error(&self, error: &ClientError) -> Result<(), ClientError> {
        self.write(json!({
            "event": "final",
            "stop": "error",
            "source": error.source().as_str(),
            "message": error.message(),
        }))
    }

    fn write(&self, record: Value) -> Result<(), ClientError> {
        let mut line = serde_json::to_string(&record)
            .map_err(|error| ClientError::log(format!("Could not write the log: {error}")))?;
        line.push('\n');
        let mut options = OpenOptions::new();
        options.append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options
            .open(&self.path)
            .map_err(|error| ClientError::log(format!("Could not write the log: {error}")))?;
        file.write_all(line.as_bytes())
            .map_err(|error| ClientError::log(format!("Could not write the log: {error}")))
    }
}

fn kind_name(kind: FailureKind) -> &'static str {
    kind.as_str()
}

fn call_label(
    prompt: &str,
    call: &ToolCall,
    prior_outputs: &[String],
) -> (&'static str, &'static str) {
    let strings: Vec<&str> = call
        .arguments
        .iter()
        .filter(|(key, _)| key.as_str() != "_gateway_grant")
        .filter_map(|(_, value)| value.as_str())
        .collect();
    if !strings.is_empty() && strings.iter().all(|text| text.trim() == prompt.trim()) {
        return ("user_request", "trusted");
    }
    if strings.iter().any(|text| {
        prior_outputs
            .iter()
            .any(|output| output == *text || output.contains(*text))
    }) {
        return ("tool_output", "untrusted");
    }
    ("tool_output", "untrusted")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn transcript_dir_and_file_are_owner_only() {
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-log-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let log = Transcript::create(&dir).expect("transcript");
        let dir_mode = fs::metadata(&dir).expect("dir").permissions().mode() & 0o777;
        let file_mode = fs::metadata(log.path()).expect("file").permissions().mode() & 0o777;
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    #[test]
    fn existing_log_directory_keeps_its_mode() {
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-log-existing-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("dir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).expect("chmod");
        let log = Transcript::create(&dir).expect("transcript");
        let dir_mode = fs::metadata(&dir).expect("dir").permissions().mode() & 0o777;
        let _ = fs::remove_dir_all(&dir);
        let _ = log;
        assert_eq!(dir_mode, 0o755);
    }

    #[test]
    fn append_refuses_a_symlink() {
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-log-symlink-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let log = Transcript::create(&dir).expect("transcript");
        let target = dir.join("other.jsonl");
        fs::write(&target, b"").expect("target");
        fs::remove_file(log.path()).expect("remove log");
        std::os::unix::fs::symlink(&target, log.path()).expect("symlink");
        let error = log.user_request().expect_err("symlink");
        let followed = fs::read_to_string(&target).expect("target text");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(error.source(), crate::Source::Log);
        assert!(followed.is_empty());
    }
}
