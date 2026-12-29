//! Errors the command prints as `source: message`.

/// Which part of the client failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Gateway,
    Model,
    Log,
    Loop,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Model => "model",
            Self::Log => "log",
            Self::Loop => "loop",
        }
    }
}

/// How the client treats one failed tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Transient,
    Arguments,
    Policy,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transient => "transient",
            Self::Arguments => "arguments",
            Self::Policy => "policy",
        }
    }
}

/// Gateway codes. `-32001` is also the MCP request-timeout code. The message
/// separates a timeout from `tool_definition_changed`.
pub const BUSY_CODE: i32 = -32000;
pub const TIMEOUT_CODE: i32 = -32001;
pub const DEFINITION_CHANGED_CODE: i32 = -32001;
pub const NOT_PINNED_CODE: i32 = -32002;
pub const PINS_FILE_CODE: i32 = -32003;
pub const PIN_GATE_CODE: i32 = -32004;
pub const NEEDS_APPROVAL_CODE: i32 = -32005;
pub const READ_ONLY_CODE: i32 = -32006;
pub const REQUEST_GROUNDING_CODE: i32 = -32007;
pub const INVALID_PARAMS_CODE: i32 = -32602;

const POLICY_CODES: &[i32] = &[
    DEFINITION_CHANGED_CODE,
    NOT_PINNED_CODE,
    PINS_FILE_CODE,
    PIN_GATE_CODE,
    NEEDS_APPROVAL_CODE,
    READ_ONLY_CODE,
    REQUEST_GROUNDING_CODE,
];

/// Fields from one tool result, used to classify and log the call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolFields {
    pub ok: bool,
    pub code: Option<i32>,
    pub message: String,
    pub is_error: bool,
    pub retried: bool,
}

impl ToolFields {
    pub fn success(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            code: None,
            message: message.into(),
            is_error: false,
            retried: false,
        }
    }

    pub fn failure(code: Option<i32>, message: impl Into<String>, is_error: bool) -> Self {
        Self {
            ok: false,
            code,
            message: message.into(),
            is_error,
            retried: false,
        }
    }
}

/// Classify a tool result. Return `None` when the call succeeded.
///
/// A failure that is none of the three kinds also returns `None`.
pub fn failure_kind(fields: &ToolFields) -> Option<FailureKind> {
    if fields.ok {
        return None;
    }
    if fields.code == Some(BUSY_CODE)
        && fields
            .message
            .starts_with("Too many calls are already running")
    {
        return Some(FailureKind::Transient);
    }
    if fields.code == Some(TIMEOUT_CODE) && fields.message.contains("timed out") {
        return Some(FailureKind::Transient);
    }
    if fields.code.is_some_and(|code| POLICY_CODES.contains(&code)) {
        return Some(FailureKind::Policy);
    }
    if fields.code == Some(INVALID_PARAMS_CODE) || fields.code.is_none() {
        return Some(FailureKind::Arguments);
    }
    None
}

/// Return true when this failed call is waiting for a person to approve it.
pub fn needs_approval(fields: &ToolFields) -> bool {
    !fields.ok && fields.code == Some(NEEDS_APPROVAL_CODE)
}

/// A [`ClientError`] for a tool result that stops the run.
pub fn tool_error(fields: &ToolFields, name: &str) -> ClientError {
    let detail = if fields.message.is_empty() {
        name.to_string()
    } else {
        fields.message.clone()
    };
    let source = if fields.code.is_some() || fields.is_error {
        Source::Gateway
    } else {
        Source::Loop
    };
    ClientError::new(source, detail)
}

/// A failure the command prints and the log records.
#[derive(Debug)]
pub struct ClientError {
    source: Source,
    message: String,
}

impl ClientError {
    pub fn new(source: Source, message: impl Into<String>) -> Self {
        Self {
            source,
            message: message.into(),
        }
    }

    pub fn gateway(message: impl Into<String>) -> Self {
        Self::new(Source::Gateway, message)
    }

    pub fn model(message: impl Into<String>) -> Self {
        Self::new(Source::Model, message)
    }

    pub fn log(message: impl Into<String>) -> Self {
        Self::new(Source::Log, message)
    }

    pub fn loop_error(message: impl Into<String>) -> Self {
        Self::new(Source::Loop, message)
    }

    pub fn source(&self) -> Source {
        self.source
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.source.as_str(), self.message)
    }
}

impl std::error::Error for ClientError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_kind_splits_timeout_busy_arguments_and_policy() {
        let busy = ToolFields::failure(
            Some(-32000),
            "Too many calls are already running. The limit is 4.",
            false,
        );
        let timeout = ToolFields::failure(Some(-32001), "Request 'tools/call' timed out", false);
        let changed = ToolFields::failure(Some(-32001), "tool_definition_changed", false);
        let pinned = ToolFields::failure(Some(-32002), "tool_not_pinned", false);
        let approval = ToolFields::failure(
            Some(-32005),
            "most_common_word needs human approval.",
            false,
        );
        let readonly = ToolFields::failure(
            Some(-32006),
            "write_file is blocked in read-only mode.",
            false,
        );
        let grounding = ToolFields::failure(
            Some(-32007),
            "count_words is blocked: an argument is not in the user request.",
            false,
        );
        let invalid = ToolFields::failure(Some(-32602), "text is required", false);
        let tool_error_fields = ToolFields::failure(None, "text is too long", true);
        let local = ToolFields::failure(None, "Tool arguments are not valid JSON: .", false);
        let closed = ToolFields::failure(Some(-32000), "Connection closed", false);

        assert_eq!(failure_kind(&busy), Some(FailureKind::Transient));
        assert_eq!(failure_kind(&timeout), Some(FailureKind::Transient));
        assert_eq!(failure_kind(&changed), Some(FailureKind::Policy));
        assert_eq!(failure_kind(&pinned), Some(FailureKind::Policy));
        assert_eq!(failure_kind(&approval), Some(FailureKind::Policy));
        assert!(needs_approval(&approval));
        assert!(!needs_approval(&readonly));
        assert!(!needs_approval(&ToolFields {
            ok: true,
            code: Some(-32005),
            message: String::new(),
            is_error: false,
            retried: false,
        }));
        assert_eq!(failure_kind(&readonly), Some(FailureKind::Policy));
        assert_eq!(failure_kind(&grounding), Some(FailureKind::Policy));
        assert_eq!(failure_kind(&invalid), Some(FailureKind::Arguments));
        assert_eq!(
            failure_kind(&tool_error_fields),
            Some(FailureKind::Arguments)
        );
        assert_eq!(failure_kind(&local), Some(FailureKind::Arguments));
        assert_eq!(failure_kind(&closed), None);
        assert_eq!(failure_kind(&ToolFields::success("ok")), None);
        assert_eq!(
            ClientError::model("no credits").to_string(),
            "model: no credits"
        );
    }
}
