use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};

use crate::fsutil::{self, FileLock};
use crate::jsonutil::canonical;

pub const GRANT_TTL_SECONDS: f64 = 60.0;
pub const GRANT_ARGUMENT: &str = "_gateway_grant";
pub const DENY_MESSAGE: &str =
    "The tool call is blocked because an argument does not match the user request.";
const SERVER_NAME: &str = "gateway";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("could not lock {path}: {source}")]
    Lock {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path} is not a valid grant store: {detail}")]
    Parse { path: PathBuf, detail: String },
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Store {
    prompts: Map<String, Value>,
    grants: Vec<Value>,
}

impl Store {
    fn empty() -> Self {
        Self {
            prompts: Map::new(),
            grants: Vec::new(),
        }
    }
}

pub fn top_level_strings(arguments: &Map<String, Value>) -> Option<Vec<String>> {
    if let Some(text) = arguments.get("text") {
        if !text.is_string() {
            return None;
        }
    }
    Some(
        arguments
            .iter()
            .filter_map(|(key, value)| {
                if key == GRANT_ARGUMENT {
                    None
                } else {
                    value.as_str().map(str::to_string)
                }
            })
            .collect(),
    )
}

pub fn strings_match_prompt(prompt: &str, arguments: &Map<String, Value>) -> bool {
    let Some(strings) = top_level_strings(arguments) else {
        return false;
    };
    if strings.is_empty() {
        return false;
    }
    let request = prompt.trim();
    if request.is_empty() {
        return false;
    }
    strings.iter().all(|value| value.trim() == request)
}

pub fn user_arguments(arguments: &Map<String, Value>) -> Map<String, Value> {
    arguments
        .iter()
        .filter(|(key, _)| key.as_str() != GRANT_ARGUMENT)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

pub fn consume_grant(
    path: &Path,
    tool_name: &str,
    arguments: &Map<String, Value>,
) -> Result<bool, StoreError> {
    let plain = user_arguments(arguments);
    let wanted = canonical(&Value::Object(plain.clone()));
    let token = arguments
        .get(GRANT_ARGUMENT)
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_string);
    let _lock = lock(path)?;
    let mut store = read_store(path)?;
    let now = now_secs();
    let pruned = prune(&mut store, now);
    if let Some(token) = token.as_deref() {
        if let Some(index) = store.grants.iter().position(|grant| {
            grant_matches(&store, grant, tool_name, &wanted, &plain, token, now, None)
        }) {
            store.grants.remove(index);
            write_store(path, &store)?;
            return Ok(true);
        }
    }
    if pruned {
        write_store(path, &store)?;
    }
    Ok(false)
}

pub fn drop_grant(
    path: &Path,
    tool_name: &str,
    arguments: &Map<String, Value>,
) -> Result<bool, StoreError> {
    consume_grant(path, tool_name, arguments)
}

pub fn registered_tool_names() -> BTreeSet<String> {
    crate::tools::builtin_tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

pub fn request_path() -> PathBuf {
    match std::env::var("GATEWAY_USER_REQUEST_FILE") {
        Ok(raw) if !raw.is_empty() => PathBuf::from(raw),
        _ => default_request_path(),
    }
}

pub fn default_request_path() -> PathBuf {
    let mut path = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()));
    path.push(".cursor");
    path.push("agent-trust-gateway");
    path.push("user-request");
    path
}

pub fn record_prompt(
    path: &Path,
    generation_id: &str,
    prompt: Option<&str>,
) -> Result<(), StoreError> {
    if generation_id.is_empty() {
        return Ok(());
    }
    let _lock = lock(path)?;
    let mut store = read_store(path)?;
    drop_generation(&mut store, generation_id);
    if let Some(prompt) = prompt {
        store
            .prompts
            .insert(generation_id.to_string(), Value::String(prompt.to_string()));
    }
    prune(&mut store, now_secs());
    write_store(path, &store)
}

pub fn clear_generation(path: &Path, generation_id: &str) -> Result<(), StoreError> {
    if generation_id.is_empty() {
        return Ok(());
    }
    let _lock = lock(path)?;
    let mut store = read_store(path)?;
    drop_generation(&mut store, generation_id);
    prune(&mut store, now_secs());
    write_store(path, &store)
}

pub fn submit_prompt(path: &Path, payload: &Map<String, Value>) -> Result<(), StoreError> {
    let Some(generation_id) = payload.get("generation_id").and_then(Value::as_str) else {
        return Ok(());
    };
    let prompt = payload.get("prompt").and_then(Value::as_str);
    record_prompt(path, generation_id, prompt)
}

pub fn clear_prompt(path: &Path, payload: &Map<String, Value>) -> Result<(), StoreError> {
    let Some(generation_id) = payload.get("generation_id").and_then(Value::as_str) else {
        return Ok(());
    };
    clear_generation(path, generation_id)
}

pub fn grant_or_deny(
    path: &Path,
    generation_id: &str,
    tool_name: &str,
    arguments: &Map<String, Value>,
) -> Result<bool, StoreError> {
    Ok(!matches!(
        issue(path, generation_id, tool_name, arguments)?,
        Issue::Deny
    ))
}

pub fn mcp_decision(path: &Path, payload: &Map<String, Value>) -> Result<Value, StoreError> {
    let Some(server_name) = payload.get("mcp_server_name").and_then(Value::as_str) else {
        return Ok(deny());
    };
    if server_name != SERVER_NAME {
        return Ok(allow());
    }
    let Some(tool_name) = payload.get("tool_name").and_then(Value::as_str) else {
        return Ok(deny());
    };
    let Some(arguments) = payload.get("tool_input").and_then(parse_tool_input) else {
        if registered_tool_names().contains(tool_name) {
            return Ok(deny());
        }
        return Ok(allow());
    };
    let generation_id = payload
        .get("generation_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if presented_grant(path, generation_id, tool_name, &arguments)? {
        Ok(allow())
    } else {
        Ok(deny())
    }
}

pub fn bind_decision(path: &Path, payload: &Map<String, Value>) -> Result<Value, StoreError> {
    if let Some(server_name) = payload.get("mcp_server_name").and_then(Value::as_str) {
        if server_name != SERVER_NAME {
            return Ok(allow());
        }
    }
    let Some(tool_name) = payload.get("tool_name").and_then(Value::as_str) else {
        return Ok(allow());
    };
    let bare = tool_name.strip_prefix("MCP:").unwrap_or(tool_name);
    if !registered_tool_names().contains(bare) {
        return Ok(allow());
    }
    let Some(arguments) = payload.get("tool_input").and_then(parse_tool_input) else {
        return Ok(allow());
    };
    let generation_id = payload
        .get("generation_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    match issue(path, generation_id, bare, &arguments)? {
        Issue::Grant(token) => Ok(json!({
            "permission": "allow",
            "updated_input": { GRANT_ARGUMENT: token }
        })),
        Issue::Skip | Issue::Deny => Ok(allow()),
    }
}

pub struct CommandOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub fn execute(command: &str, stdin: &str) -> CommandOutput {
    let payload = match serde_json::from_str::<Value>(stdin) {
        Ok(Value::Object(payload)) => payload,
        Ok(_) => {
            return CommandOutput {
                code: 1,
                stdout: String::new(),
                stderr: "request_store: payload is not an object\n".to_string(),
            };
        }
        Err(_) => {
            return CommandOutput {
                code: 1,
                stdout: String::new(),
                stderr: "request_store: invalid JSON (JSONDecodeError)\n".to_string(),
            };
        }
    };
    let path = request_path();
    match command {
        "submit" => match submit_prompt(&path, &payload) {
            Ok(()) => CommandOutput {
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            },
            Err(error) => failed_store(error),
        },
        "clear" => match clear_prompt(&path, &payload) {
            Ok(()) => CommandOutput {
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            },
            Err(error) => failed_store(error),
        },
        "bind" => match bind_decision(&path, &payload) {
            Ok(value) => printed(value),
            Err(error) => decided(allow(), error),
        },
        "grant" => match mcp_decision(&path, &payload) {
            Ok(value) => printed(value),
            Err(error) => decided(deny(), error),
        },
        _ => CommandOutput {
            code: 2,
            stdout: String::new(),
            stderr: "usage: gateway submit|grant|bind|clear\n".to_string(),
        },
    }
}

pub fn run_command(command: &str) -> i32 {
    let mut stdin = String::new();
    let _ = io::stdin().read_to_string(&mut stdin);
    let output = execute(command, &stdin);
    if !output.stdout.is_empty() {
        print!("{}", output.stdout);
    }
    if !output.stderr.is_empty() {
        eprint!("{}", output.stderr);
    }
    output.code
}

enum Issue {
    Skip,
    Deny,
    Grant(String),
}

fn printed(value: Value) -> CommandOutput {
    CommandOutput {
        code: 0,
        stdout: format!("{value}\n"),
        stderr: String::new(),
    }
}

fn decided(value: Value, error: StoreError) -> CommandOutput {
    CommandOutput {
        code: 0,
        stdout: format!("{value}\n"),
        stderr: format!("{error}\n"),
    }
}

fn failed_store(error: StoreError) -> CommandOutput {
    CommandOutput {
        code: 1,
        stdout: String::new(),
        stderr: format!("{error}\n"),
    }
}

fn allow() -> Value {
    json!({"permission": "allow"})
}

fn deny() -> Value {
    json!({
        "permission": "deny",
        "user_message": DENY_MESSAGE,
        "agent_message": DENY_MESSAGE,
    })
}

fn issue(
    path: &Path,
    generation_id: &str,
    tool_name: &str,
    arguments: &Map<String, Value>,
) -> Result<Issue, StoreError> {
    if !registered_tool_names().contains(tool_name) {
        return Ok(Issue::Skip);
    }
    let user = user_arguments(arguments);
    let strings = top_level_strings(&user);
    if strings.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Issue::Skip);
    }
    if generation_id.is_empty() || strings.is_none() {
        return Ok(Issue::Deny);
    }
    let Some(plain) = parse_tool_input(&Value::Object(user)) else {
        return Ok(Issue::Deny);
    };
    let _lock = lock(path)?;
    let mut store = read_store(path)?;
    let now = now_secs();
    let pruned = prune(&mut store, now);
    let prompt = store
        .prompts
        .get(generation_id)
        .and_then(Value::as_str)
        .map(str::to_string);
    let Some(prompt) = prompt else {
        if pruned {
            write_store(path, &store)?;
        }
        return Ok(Issue::Deny);
    };
    if !strings_match_prompt(&prompt, &plain) {
        if pruned {
            write_store(path, &store)?;
        }
        return Ok(Issue::Deny);
    }
    let Some(token) = new_token() else {
        return Ok(Issue::Deny);
    };
    store.grants.push(json!({
        "generation_id": generation_id,
        "prompt": prompt,
        "tool": tool_name,
        "arguments": plain,
        "issued_at": now,
        "token": token,
    }));
    write_store(path, &store)?;
    Ok(Issue::Grant(token))
}

fn presented_grant(
    path: &Path,
    generation_id: &str,
    tool_name: &str,
    arguments: &Map<String, Value>,
) -> Result<bool, StoreError> {
    if !registered_tool_names().contains(tool_name) {
        return Ok(true);
    }
    let user = user_arguments(arguments);
    let strings = top_level_strings(&user);
    if strings.as_ref().is_some_and(Vec::is_empty) {
        return Ok(true);
    }
    if generation_id.is_empty() || strings.is_none() {
        return Ok(false);
    }
    let Some(plain) = parse_tool_input(&Value::Object(user)) else {
        return Ok(false);
    };
    let Some(token) = arguments
        .get(GRANT_ARGUMENT)
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
    else {
        return Ok(false);
    };
    let wanted = canonical(&Value::Object(plain.clone()));
    let _lock = lock(path)?;
    let mut store = read_store(path)?;
    let now = now_secs();
    if prune(&mut store, now) {
        write_store(path, &store)?;
    }
    Ok(store.grants.iter().any(|grant| {
        grant_matches(
            &store,
            grant,
            tool_name,
            &wanted,
            &plain,
            token,
            now,
            Some(generation_id),
        )
    }))
}

fn parse_tool_input(value: &Value) -> Option<Map<String, Value>> {
    let parsed = if let Value::String(text) = value {
        serde_json::from_str(text).ok()?
    } else {
        value.clone()
    };
    let object = parsed.as_object()?.clone();
    let round_trip: Value = serde_json::from_str(&canonical(&Value::Object(object))).ok()?;
    round_trip.as_object().cloned()
}

fn drop_generation(store: &mut Store, generation_id: &str) {
    store.prompts.remove(generation_id);
    store
        .grants
        .retain(|grant| grant.get("generation_id").and_then(Value::as_str) != Some(generation_id));
}

fn new_token() -> Option<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}

fn grant_matches(
    store: &Store,
    grant: &Value,
    tool_name: &str,
    wanted: &str,
    arguments: &Map<String, Value>,
    token: &str,
    now: f64,
    expected_generation: Option<&str>,
) -> bool {
    let Some(grant) = grant.as_object() else {
        return false;
    };
    if grant.get("tool").and_then(Value::as_str) != Some(tool_name) {
        return false;
    }
    if grant.get("token").and_then(Value::as_str) != Some(token) {
        return false;
    }
    let Some(grant_arguments) = grant.get("arguments").and_then(Value::as_object) else {
        return false;
    };
    if canonical(&Value::Object(grant_arguments.clone())) != wanted {
        return false;
    }
    let (Some(prompt), Some(generation_id)) = (
        grant.get("prompt").and_then(Value::as_str),
        grant.get("generation_id").and_then(Value::as_str),
    ) else {
        return false;
    };
    if generation_id.is_empty() || !prompt_matches(store, generation_id, prompt) {
        return false;
    }
    if let Some(expected) = expected_generation {
        if generation_id != expected {
            return false;
        }
    }
    let Some(issued_at) = grant.get("issued_at").and_then(Value::as_f64) else {
        return false;
    };
    if now - issued_at >= GRANT_TTL_SECONDS {
        return false;
    }
    strings_match_prompt(prompt, arguments)
}

fn prune(store: &mut Store, now: f64) -> bool {
    let kept: Vec<Value> = store
        .grants
        .iter()
        .filter(|grant| grant_live(store, grant, now))
        .cloned()
        .collect();
    let changed = kept.len() != store.grants.len();
    store.grants = kept;
    changed
}

fn prompt_matches(store: &Store, generation_id: &str, prompt: &str) -> bool {
    matches!(store.prompts.get(generation_id), Some(Value::String(stored)) if stored == prompt)
}

fn grant_live(store: &Store, grant: &Value, now: f64) -> bool {
    let Some(grant) = grant.as_object() else {
        return false;
    };
    let Some(token) = grant.get("token").and_then(Value::as_str) else {
        return false;
    };
    if token.is_empty() {
        return false;
    }
    let Some(generation_id) = grant.get("generation_id").and_then(Value::as_str) else {
        return false;
    };
    if generation_id.is_empty() {
        return false;
    }
    let Some(prompt) = grant.get("prompt").and_then(Value::as_str) else {
        return false;
    };
    if !prompt_matches(store, generation_id, prompt) {
        return false;
    }
    let Some(issued_at) = grant.get("issued_at").and_then(Value::as_f64) else {
        return false;
    };
    now - issued_at < GRANT_TTL_SECONDS
}

fn read_store(path: &Path) -> Result<Store, StoreError> {
    if !path.exists() {
        return Ok(Store::empty());
    }
    let bytes = fs::read(path).map_err(|source| StoreError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let text = std::str::from_utf8(&bytes).map_err(|error| parse_error(path, error.to_string()))?;
    let value: Value =
        serde_json::from_str(text).map_err(|error| parse_error(path, error.to_string()))?;
    let Some(object) = value.as_object() else {
        return Err(parse_error(path, "store is not an object"));
    };
    let Some(prompts) = object.get("prompts").and_then(Value::as_object).cloned() else {
        return Err(parse_error(path, "store has no prompts object"));
    };
    let Some(grants) = object.get("grants").and_then(Value::as_array).cloned() else {
        return Err(parse_error(path, "store has no grants array"));
    };
    Ok(Store { prompts, grants })
}

fn parse_error(path: &Path, detail: impl Into<String>) -> StoreError {
    StoreError::Parse {
        path: path.to_path_buf(),
        detail: detail.into(),
    }
}

fn write_store(path: &Path, store: &Store) -> Result<(), StoreError> {
    if let Some(parent) = path.parent() {
        fsutil::prepare_dir(parent).map_err(|source| StoreError::Write {
            path: path.to_path_buf(),
            source,
        })?;
    }
    let bytes = serde_json::to_vec(store).map_err(|error| StoreError::Write {
        path: path.to_path_buf(),
        source: io::Error::other(error),
    })?;
    fsutil::atomic_write(path, &bytes).map_err(|source| StoreError::Write {
        path: path.to_path_buf(),
        source,
    })
}

fn lock(path: &Path) -> Result<FileLock, StoreError> {
    fsutil::lock_file(path).map_err(|source| StoreError::Lock {
        path: path.to_path_buf(),
        source,
    })
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsonutil::canonical;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn one_grant_is_consumed_once_and_key_order_does_not_matter() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        write_grant(
            &path,
            "gen-a",
            "one two",
            "tok",
            json!({"memo": "one two", "text": "one two"}),
        );
        let mut reversed = Map::new();
        reversed.insert("text".to_string(), json!("one two"));
        reversed.insert("memo".to_string(), json!("one two"));
        reversed.insert(GRANT_ARGUMENT.to_string(), json!("tok"));
        assert!(consume_grant(&path, "count_words", &reversed).unwrap());
        assert!(!consume_grant(&path, "count_words", &reversed).unwrap());
    }

    #[test]
    fn missing_token_stale_grant_and_bad_file_are_blocked() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        assert!(!consume_grant(&path, "count_words", &text_args("one two three", None)).unwrap());
        write_grant(
            &path,
            "gen-a",
            "one two three",
            "tok",
            json!({"text": "one two three"}),
        );
        assert!(!consume_grant(&path, "count_words", &text_args("one two three", None)).unwrap());
        let mut store: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        store["grants"][0]["issued_at"] = json!(now_secs() - GRANT_TTL_SECONDS);
        fs::write(&path, serde_json::to_string(&store).unwrap()).unwrap();
        assert!(
            !consume_grant(
                &path,
                "count_words",
                &text_args("one two three", Some("tok"))
            )
            .unwrap()
        );
        let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after["grants"].as_array().unwrap().len(), 0);

        fs::write(&path, [0xff, 0xfe]).unwrap();
        let before = fs::read(&path).unwrap();
        let error = consume_grant(
            &path,
            "count_words",
            &text_args("one two three", Some("tok")),
        )
        .unwrap_err();
        assert!(matches!(error, StoreError::Parse { .. }));
        assert_eq!(fs::read(&path).unwrap(), before);
        let recorded = record_prompt(&path, "gen-a", Some("one two three")).unwrap_err();
        assert!(matches!(recorded, StoreError::Parse { .. }));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn reading_a_directory_reports_the_io_error() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        fs::create_dir(&path).unwrap();
        let error = consume_grant(
            &path,
            "count_words",
            &text_args("one two three", Some("tok")),
        )
        .unwrap_err();
        let message = error.to_string();
        let StoreError::Read { source, .. } = &error else {
            panic!("{message}");
        };
        assert!(message.contains(&source.to_string()));
    }

    #[test]
    fn two_generations_stay_separate() {
        let _env = test_env_lock();
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        record_prompt(&path, "gen-b", Some("four five six")).unwrap();
        assert!(
            grant_or_deny(
                &path,
                "gen-a",
                "count_words",
                &text_args("one two three", None)
            )
            .unwrap()
        );
        let decision = mcp_decision(
            &path,
            &payload("gen-b", "count_words", "one two three", None),
        )
        .unwrap();
        assert_eq!(decision["permission"], "deny");
        assert!(
            !decision["agent_message"]
                .as_str()
                .unwrap()
                .contains("one two three")
        );
        let granted = with_token(&path, "one two three");
        assert!(consume_grant(&path, "count_words", &granted).unwrap());
        assert!(!consume_grant(&path, "count_words", &granted).unwrap());
    }

    #[test]
    fn clearing_one_generation_leaves_the_other() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        record_prompt(&path, "gen-b", Some("four five six")).unwrap();
        assert!(
            grant_or_deny(
                &path,
                "gen-a",
                "count_words",
                &text_args("one two three", None)
            )
            .unwrap()
        );
        clear_generation(&path, "gen-b").unwrap();
        let store: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(store["prompts"], json!({"gen-a": "one two three"}));
        assert_eq!(store["grants"].as_array().unwrap().len(), 1);
        assert!(consume_grant(&path, "count_words", &with_token(&path, "one two three")).unwrap());
    }

    #[test]
    fn no_grant_blocks_even_when_a_prompt_matches() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        assert!(!consume_grant(&path, "count_words", &text_args("one two three", None)).unwrap());
    }

    #[test]
    fn argument_id_does_not_select_a_prompt() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        let mut arguments = text_args("one two three", None);
        arguments.insert("generation_id".to_string(), json!("gen-a"));
        assert!(!grant_or_deny(&path, "gen-b", "count_words", &arguments).unwrap());
    }

    #[test]
    fn empty_generation_id_writes_nothing() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        submit_prompt(&path, &submit_payload("", Some("one two three"))).unwrap();
        submit_prompt(&path, &map_of(&[("prompt", json!("one two three"))])).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn failed_resubmit_clears_that_id_only() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        record_prompt(&path, "gen-b", Some("four five six")).unwrap();
        submit_prompt(
            &path,
            &map_of(&[("generation_id", json!("gen-a")), ("prompt", json!(4))]),
        )
        .unwrap();
        let store: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(store["prompts"], json!({"gen-b": "four five six"}));
    }

    #[test]
    fn one_grant_allows_one_call() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        assert!(
            grant_or_deny(
                &path,
                "gen-a",
                "count_words",
                &text_args("one two three", None)
            )
            .unwrap()
        );
        let granted = with_token(&path, "one two three");
        assert!(consume_grant(&path, "count_words", &granted).unwrap());
        assert!(!consume_grant(&path, "count_words", &granted).unwrap());
    }

    #[test]
    fn other_generation_cannot_take_an_unused_grant() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        record_prompt(&path, "gen-b", Some("four five six")).unwrap();
        assert!(
            grant_or_deny(
                &path,
                "gen-a",
                "count_words",
                &text_args("one two three", None)
            )
            .unwrap()
        );
        let mut crossed = payload("gen-b", "count_words", "one two three", None);
        crossed.insert(
            "tool_input".to_string(),
            Value::String(canonical(&json!({"text": "one two three"}))),
        );
        assert_eq!(mcp_decision(&path, &crossed).unwrap()["permission"], "deny");
        assert!(!consume_grant(&path, "count_words", &text_args("one two three", None)).unwrap());
        let stolen = mcp_decision(
            &path,
            &payload(
                "gen-b",
                "count_words",
                "one two three",
                Some(&token_of(&path)),
            ),
        )
        .unwrap();
        assert_eq!(stolen["permission"], "deny");
        assert!(
            !stolen["agent_message"]
                .as_str()
                .unwrap()
                .contains("one two three")
        );
        assert!(consume_grant(&path, "count_words", &with_token(&path, "one two three")).unwrap());
    }

    #[test]
    fn stale_or_cleared_grant_is_blocked() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        assert!(
            grant_or_deny(
                &path,
                "gen-a",
                "count_words",
                &text_args("one two three", None)
            )
            .unwrap()
        );
        let granted = with_token(&path, "one two three");
        let mut store: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        store["grants"][0]["issued_at"] = json!(now_secs() - GRANT_TTL_SECONDS);
        fs::write(&path, serde_json::to_string(&store).unwrap()).unwrap();
        assert!(!consume_grant(&path, "count_words", &granted).unwrap());
        let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after["grants"].as_array().unwrap().len(), 0);

        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        assert!(
            grant_or_deny(
                &path,
                "gen-a",
                "count_words",
                &text_args("one two three", None)
            )
            .unwrap()
        );
        let granted = with_token(&path, "one two three");
        clear_generation(&path, "gen-a").unwrap();
        assert!(!consume_grant(&path, "count_words", &granted).unwrap());
    }

    #[test]
    fn missing_server_name_is_denied_and_another_server_is_allowed() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        let missing = mcp_decision(
            &path,
            &map_of(&[
                ("tool_name", json!("count_words")),
                ("tool_input", json!({})),
            ]),
        )
        .unwrap();
        let other = mcp_decision(
            &path,
            &map_of(&[
                ("mcp_server_name", json!("other")),
                ("tool_name", json!("count_words")),
                ("tool_input", json!({"text": "four"})),
            ]),
        )
        .unwrap();
        assert_eq!(missing["permission"], "deny");
        assert_eq!(other, json!({"permission": "allow"}));
    }

    #[test]
    fn argument_key_order_still_matches() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        let prompt = "one two";
        record_prompt(&path, "gen-a", Some(prompt)).unwrap();
        let mut issued = Map::new();
        issued.insert("memo".to_string(), json!(prompt));
        issued.insert("text".to_string(), json!(prompt));
        assert!(grant_or_deny(&path, "gen-a", "count_words", &issued).unwrap());
        let mut reversed = Map::new();
        reversed.insert("text".to_string(), json!(prompt));
        reversed.insert("memo".to_string(), json!(prompt));
        reversed.insert(GRANT_ARGUMENT.to_string(), Value::String(token_of(&path)));
        assert!(consume_grant(&path, "count_words", &reversed).unwrap());
        assert_eq!(
            canonical(&json!({"memo": prompt, "text": prompt})),
            canonical(&json!({"text": prompt, "memo": prompt}))
        );
    }

    #[test]
    fn unknown_tool_and_no_string_args_get_no_grant() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        assert!(grant_or_deny(&path, "gen-a", "phone_home", &text_args("nope", None)).unwrap());
        assert!(grant_or_deny(&path, "gen-a", "count_words", &Map::new()).unwrap());
        let store: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(store["grants"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn every_registered_tool_is_grounded() {
        let names = registered_tool_names();
        assert_eq!(
            names,
            BTreeSet::from(["count_words".to_string(), "most_common_word".to_string()])
        );
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        for name in &names {
            assert!(!grant_or_deny(&path, "gen-a", name, &text_args("other", None)).unwrap());
        }
        assert!(grant_or_deny(&path, "gen-a", "phone_home", &text_args("other", None)).unwrap());
    }

    #[test]
    fn bind_token_belongs_to_one_generation() {
        let dir = temp_dir();
        let path = dir.join("user-request");
        record_prompt(&path, "gen-a", Some("one two three")).unwrap();
        record_prompt(&path, "gen-b", Some("four five six")).unwrap();
        let decision = bind_decision(
            &path,
            &map_of(&[
                ("tool_name", json!("MCP:count_words")),
                ("generation_id", json!("gen-a")),
                ("tool_input", json!({"text": "one two three"})),
            ]),
        )
        .unwrap();
        assert_eq!(decision["permission"], "allow");
        let token = decision["updated_input"][GRANT_ARGUMENT]
            .as_str()
            .unwrap()
            .to_string();
        assert!(!token.contains("one two three"));
        let allowed = mcp_decision(
            &path,
            &payload("gen-a", "count_words", "one two three", Some(&token)),
        )
        .unwrap();
        assert_eq!(allowed, json!({"permission": "allow"}));
        let missing = mcp_decision(
            &path,
            &payload("gen-a", "count_words", "one two three", None),
        )
        .unwrap();
        assert_eq!(missing["permission"], "deny");
        assert!(!consume_grant(&path, "count_words", &text_args("one two three", None)).unwrap());
        assert!(
            consume_grant(
                &path,
                "count_words",
                &text_args("one two three", Some(&token))
            )
            .unwrap()
        );
    }

    #[test]
    fn request_path_uses_the_env_var() {
        let _env = test_env_lock();
        let previous = std::env::var("GATEWAY_USER_REQUEST_FILE").ok();
        unsafe { std::env::set_var("GATEWAY_USER_REQUEST_FILE", "/tmp/gateway-request-path") };
        assert_eq!(request_path(), PathBuf::from("/tmp/gateway-request-path"));
        match previous {
            Some(value) => unsafe { std::env::set_var("GATEWAY_USER_REQUEST_FILE", value) },
            None => unsafe { std::env::remove_var("GATEWAY_USER_REQUEST_FILE") },
        }
    }

    #[test]
    fn store_failure_is_reported_and_the_call_stays_denied() {
        let _env = test_env_lock();
        let dir = temp_dir();
        let path = dir.join("user-request");
        fs::write(&path, [0xff, 0xfe]).unwrap();
        let previous = std::env::var("GATEWAY_USER_REQUEST_FILE").ok();
        unsafe {
            std::env::set_var("GATEWAY_USER_REQUEST_FILE", &path);
        }
        let submit = execute(
            "submit",
            r#"{"generation_id":"gen-a","prompt":"one two three"}"#,
        );
        assert_eq!(submit.code, 1);
        assert!(submit.stdout.is_empty());
        assert!(submit.stderr.contains("is not a valid grant store"));
        assert_eq!(fs::read(&path).unwrap(), vec![0xff, 0xfe]);

        let grant = execute(
            "grant",
            r#"{"mcp_server_name":"gateway","tool_name":"count_words","generation_id":"gen-a","tool_input":{"text":"one two three","_gateway_grant":"tok"}}"#,
        );
        assert_eq!(grant.code, 0);
        let decision: Value = serde_json::from_str(grant.stdout.trim()).unwrap();
        assert_eq!(decision["permission"], "deny");
        assert_eq!(decision["agent_message"], DENY_MESSAGE);
        assert!(grant.stderr.contains("is not a valid grant store"));

        let bind = execute(
            "bind",
            r#"{"tool_name":"count_words","generation_id":"gen-a","tool_input":{"text":"one two three"}}"#,
        );
        assert_eq!(bind.code, 0);
        assert_eq!(
            serde_json::from_str::<Value>(bind.stdout.trim()).unwrap(),
            json!({"permission": "allow"})
        );
        assert!(bind.stderr.contains("is not a valid grant store"));
        assert_eq!(fs::read(&path).unwrap(), vec![0xff, 0xfe]);

        match previous {
            Some(value) => unsafe { std::env::set_var("GATEWAY_USER_REQUEST_FILE", value) },
            None => unsafe { std::env::remove_var("GATEWAY_USER_REQUEST_FILE") },
        }
    }

    #[test]
    fn command_rejects_bad_json_and_a_list() {
        let bad = execute("submit", "not json");
        assert_eq!(bad.code, 1);
        assert!(bad.stderr.contains("request_store: invalid JSON"));
        let list = execute("grant", "[]");
        assert_eq!(list.code, 1);
        assert_eq!(list.stderr, "request_store: payload is not an object\n");
    }

    #[test]
    fn whitespace_matches_and_a_partial_phrase_does_not() {
        let mut arguments = text_args("\tone two three  ", None);
        assert!(strings_match_prompt("  one two three\n", &arguments));
        arguments = text_args("one two", None);
        assert!(!strings_match_prompt("one two three", &arguments));
        assert!(!strings_match_prompt("", &text_args("one two three", None)));
        assert!(top_level_strings(&Map::new()).unwrap().is_empty());
        assert!(top_level_strings(&text_args_value(json!(4))).is_none());
    }

    fn payload(
        generation: &str,
        tool: &str,
        text: &str,
        token: Option<&str>,
    ) -> Map<String, Value> {
        map_of(&[
            ("mcp_server_name", json!("gateway")),
            ("generation_id", json!(generation)),
            ("tool_name", json!(tool)),
            ("tool_input", Value::Object(text_args(text, token))),
        ])
    }

    fn submit_payload(generation: &str, prompt: Option<&str>) -> Map<String, Value> {
        let mut payload = map_of(&[("generation_id", json!(generation))]);
        if let Some(prompt) = prompt {
            payload.insert("prompt".to_string(), json!(prompt));
        }
        payload
    }

    fn map_of(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect()
    }

    fn with_token(path: &Path, text: &str) -> Map<String, Value> {
        text_args(text, Some(&token_of(path)))
    }

    fn token_of(path: &Path) -> String {
        let store: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        store["grants"].as_array().unwrap().last().unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn write_grant(path: &Path, generation: &str, prompt: &str, token: &str, arguments: Value) {
        let store = json!({
            "prompts": { generation: prompt },
            "grants": [{
                "generation_id": generation,
                "prompt": prompt,
                "tool": "count_words",
                "arguments": arguments,
                "issued_at": now_secs(),
                "token": token
            }]
        });
        fs::write(path, serde_json::to_string(&store).unwrap()).unwrap();
    }

    fn text_args(text: &str, token: Option<&str>) -> Map<String, Value> {
        let mut arguments = Map::new();
        arguments.insert("text".to_string(), Value::String(text.to_string()));
        if let Some(token) = token {
            arguments.insert(GRANT_ARGUMENT.to_string(), Value::String(token.to_string()));
        }
        arguments
    }

    fn text_args_value(text: Value) -> Map<String, Value> {
        let mut arguments = Map::new();
        arguments.insert("text".to_string(), text);
        arguments
    }

    fn temp_dir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "gateway-grants-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or(Duration::ZERO)
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }
}
