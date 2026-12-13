use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolHints {
    pub title: Option<String>,
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    pub idempotent_hint: Option<bool>,
    pub open_world_hint: Option<bool>,
}

impl ToolHints {
    pub fn read_only() -> Self {
        Self {
            title: None,
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: None,
            open_world_hint: Some(false),
        }
    }
}

/// How this server runs a definition. `definition_hash` does not include it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolBody {
    CountWords,
    MostCommonWord,
    Succeed,
}

/// Tool name, description, schemas, and hints. `body` and `ran` are execution
/// fields. `definition_hash` ignores them.
#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub hints: Option<ToolHints>,
    pub body: ToolBody,
    pub ran: Option<Arc<AtomicUsize>>,
}

pub fn writes(hints: Option<&ToolHints>) -> bool {
    match hints {
        None => true,
        Some(hints) => hints.read_only_hint != Some(true),
    }
}

pub fn hint_value(hints: Option<&ToolHints>) -> Value {
    let Some(hints) = hints else {
        return Value::Null;
    };
    json!({
        "destructive_hint": hints.destructive_hint,
        "idempotent_hint": hints.idempotent_hint,
        "open_world_hint": hints.open_world_hint,
        "read_only_hint": hints.read_only_hint,
        "title": hints.title,
    })
}
