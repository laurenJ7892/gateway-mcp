use std::io;
use std::path::PathBuf;

use serde_json::{Map, Value};

pub const GRANT_TTL_SECONDS: f64 = 60.0;
pub const GRANT_ARGUMENT: &str = "_gateway_grant";
pub const DENY_MESSAGE: &str =
    "The tool call is blocked because an argument does not match the user request.";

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

/// On-disk grant file: one prompt per generation, and the grants still unused.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Store {
    pub prompts: Map<String, Value>,
    pub grants: Vec<Value>,
}

impl Store {
    pub fn empty() -> Self {
        Self {
            prompts: Map::new(),
            grants: Vec::new(),
        }
    }
}
