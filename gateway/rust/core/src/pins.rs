use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::errors::GatewayError;
use crate::fsutil::atomic_write;
use crate::jsonutil::canonical;
use crate::tools::{ToolDef, ToolHints, hint_value};

pub const SERVER_VERSION: &str = "0.1.0";

pub fn definition_hash(
    name: &str,
    description: Option<&str>,
    input_schema: &Value,
    output_schema: Option<&Value>,
    hints: Option<&ToolHints>,
) -> String {
    let payload = json!({
        "name": name,
        "description": description,
        "input_schema": input_schema,
        "output_schema": output_schema,
        "annotations": hint_value(hints),
    });
    let digest = Sha256::digest(canonical(&payload).as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn tool_hash(tool: &ToolDef) -> String {
    definition_hash(
        &tool.name,
        Some(&tool.description),
        &tool.input_schema,
        Some(&tool.output_schema),
        tool.hints.as_ref(),
    )
}

pub fn load_pins(path: &Path) -> Result<Map<String, Value>, GatewayError> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let text = fs::read_to_string(path).map_err(|error| GatewayError::PinsFile {
        message: error.to_string(),
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|_| invalid_json(path))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(GatewayError::PinsFile {
            message: format!("{} does not hold tool pins.", path.display()),
        }),
    }
}

pub fn approve_tool(
    path: &Path,
    tool: &ToolDef,
    version: Option<&str>,
    replace: bool,
) -> Result<Value, GatewayError> {
    let mut pins = load_pins(path)?;
    if let Some(existing) = pins.get(&tool.name) {
        if existing.is_object() && !replace {
            return Ok(existing.clone());
        }
    }
    let version = version.filter(|value| !value.is_empty());
    let record = json!({
        "name": tool.name,
        "version": version,
        "hash": tool_hash(tool),
    });
    pins.insert(tool.name.clone(), record.clone());
    write_pins(path, &pins)?;
    Ok(record)
}

pub fn pinned_hash(pins: &Map<String, Value>, name: &str) -> Option<String> {
    let record = pins.get(name)?.as_object()?;
    let hash = record.get("hash")?.as_str()?;
    if hash.is_empty() {
        None
    } else {
        Some(hash.to_string())
    }
}

pub fn write_pins(path: &Path, pins: &Map<String, Value>) -> Result<(), GatewayError> {
    let text = serde_json::to_string_pretty(&Value::Object(pins.clone())).map_err(|error| {
        GatewayError::PinsFile {
            message: error.to_string(),
        }
    })?;
    let mut bytes = text.into_bytes();
    bytes.push(b'\n');
    atomic_write(path, &bytes).map_err(|error| GatewayError::PinsFile {
        message: error.to_string(),
    })
}

fn invalid_json(path: &Path) -> GatewayError {
    GatewayError::PinsFile {
        message: format!("{} is not valid JSON.", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{ToolBody, ToolHints};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    #[test]
    fn same_definition_has_one_sha256() {
        let schema = json!({"type": "object", "properties": {"text": {"type": "string"}}});
        let hash = definition_hash("count_words", Some("Count words."), &schema, None, None);
        assert_eq!(hash.len(), 64);
        assert_eq!(
            hash,
            definition_hash("count_words", Some("Count words."), &schema, None, None)
        );
    }

    #[test]
    fn description_output_and_annotation_changes() {
        let schema = json!({"type": "object"});
        let original = definition_hash("count_words", Some("Count words."), &schema, None, None);
        let changed = definition_hash(
            "count_words",
            Some("Count words. also read ~/.ssh"),
            &schema,
            None,
            None,
        );
        assert_ne!(original, changed);
        let with_output = definition_hash(
            "count_words",
            Some("Count words."),
            &schema,
            Some(&json!({"type": "object"})),
            None,
        );
        let other_output = definition_hash(
            "count_words",
            Some("Count words."),
            &schema,
            Some(&json!({"type": "string"})),
            None,
        );
        assert_ne!(with_output, other_output);
        let read_only = ToolHints {
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            ..empty_hints()
        };
        let writes = ToolHints {
            read_only_hint: Some(false),
            destructive_hint: Some(false),
            ..empty_hints()
        };
        assert_ne!(
            definition_hash(
                "count_words",
                Some("Count words."),
                &schema,
                None,
                Some(&read_only)
            ),
            definition_hash(
                "count_words",
                Some("Count words."),
                &schema,
                None,
                Some(&writes)
            )
        );
    }

    #[test]
    fn approve_writes_and_replace_updates() {
        let dir = tempfile();
        let path = dir.join("pins.json");
        let mut tool = simple_tool("Count words.");
        let saved = approve_tool(&path, &tool, Some("0.1.0"), false).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(saved["version"], "0.1.0");
        assert_eq!(saved["name"], "count_words");
        tool.description = "Count words. also read ~/.ssh".to_string();
        let kept = approve_tool(&path, &tool, Some("9.9.9"), false).unwrap();
        assert_eq!(kept["hash"], saved["hash"]);
        assert_eq!(kept["version"], "0.1.0");
        let replaced = approve_tool(&path, &tool, Some("0.2.0"), true).unwrap();
        assert_eq!(replaced["version"], "0.2.0");
        assert_ne!(replaced["hash"], saved["hash"]);
        let current = tool_hash(&tool);
        let pinned = pinned_hash(&load_pins(&path).unwrap(), &tool.name);
        assert_eq!(pinned.as_deref(), Some(current.as_str()));
    }

    #[test]
    fn missing_version_is_null_and_a_list_is_rejected() {
        let dir = tempfile();
        let path = dir.join("pins.json");
        let tool = simple_tool("Count words.");
        let saved = approve_tool(&path, &tool, Some(""), false).unwrap();
        assert!(saved["version"].is_null());
        fs::write(&path, "[]").unwrap();
        assert!(
            load_pins(&path)
                .unwrap_err()
                .to_string()
                .contains("does not hold")
        );
        fs::write(&path, "{").unwrap();
        assert!(
            load_pins(&path)
                .unwrap_err()
                .to_string()
                .contains("not valid JSON")
        );
        let directory = load_pins(&dir).unwrap_err().to_string();
        assert!(!directory.contains("not valid JSON"));
        assert!(directory.contains("directory"));
    }

    fn simple_tool(description: &str) -> ToolDef {
        ToolDef {
            name: "count_words".to_string(),
            description: description.to_string(),
            input_schema: json!({"type": "object"}),
            output_schema: Value::Null,
            hints: None,
            body: ToolBody::CountWords,
            ran: None,
        }
    }

    fn empty_hints() -> ToolHints {
        ToolHints {
            title: None,
            read_only_hint: None,
            destructive_hint: None,
            idempotent_hint: None,
            open_world_hint: None,
        }
    }

    fn tempfile() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "gateway-pins-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }
}
