use rmcp::model::{ErrorCode, ErrorData};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GatewayError {
    TooManyCalls { limit: u32 },
    DefinitionChanged,
    NotPinned,
    PinsFile { message: String },
    PinGate,
    NeedsApproval { name: String },
    ReadOnly,
    WritesBlocked { name: String },
    RequestGrounding,
    NotInUserRequest { name: String },
}

impl GatewayError {
    pub fn code(&self) -> i32 {
        match self {
            Self::TooManyCalls { .. } => -32000,
            Self::DefinitionChanged => -32001,
            Self::NotPinned => -32002,
            Self::PinsFile { .. } => -32003,
            Self::PinGate => -32004,
            Self::NeedsApproval { .. } => -32005,
            Self::ReadOnly | Self::WritesBlocked { .. } => -32006,
            Self::RequestGrounding | Self::NotInUserRequest { .. } => -32007,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::TooManyCalls { limit } => {
                format!("Too many calls are already running. The limit is {limit}.")
            }
            Self::DefinitionChanged => "tool_definition_changed".to_string(),
            Self::NotPinned => "tool_not_pinned".to_string(),
            Self::PinsFile { message } => message.clone(),
            Self::PinGate => "Pin gate has no server.".to_string(),
            Self::NeedsApproval { name } => format!("{name} needs human approval."),
            Self::ReadOnly => "Read-only mode has no server.".to_string(),
            Self::WritesBlocked { name } => format!("{name} is blocked in read-only mode."),
            Self::RequestGrounding => "Request grounding has no server.".to_string(),
            Self::NotInUserRequest { name } => {
                format!("{name} is blocked: an argument is not in the user request.")
            }
        }
    }

    pub fn to_data(&self) -> ErrorData {
        ErrorData::new(ErrorCode(self.code()), self.message(), None)
    }
}

// An unknown name is a tool result with `is_error` set. It is not a JSON-RPC error.
pub fn unknown_tool(name: &str) -> String {
    format!("Unknown tool: {name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_code_serializes_as_json_rpc() {
        let err = GatewayError::TooManyCalls { limit: 4 }.to_data();
        let value = serde_json::to_value(&err).unwrap();
        assert_eq!(value["code"], -32000);
        assert_eq!(
            value["message"],
            "Too many calls are already running. The limit is 4."
        );
    }

    #[test]
    fn message_matches_the_code() {
        let cases = [
            GatewayError::TooManyCalls { limit: 4 },
            GatewayError::DefinitionChanged,
            GatewayError::NotPinned,
            GatewayError::PinsFile {
                message: "pins are not valid JSON".to_string(),
            },
            GatewayError::PinGate,
            GatewayError::NeedsApproval {
                name: "most_common_word".to_string(),
            },
            GatewayError::ReadOnly,
            GatewayError::WritesBlocked {
                name: "write_file".to_string(),
            },
            GatewayError::RequestGrounding,
            GatewayError::NotInUserRequest {
                name: "count_words".to_string(),
            },
        ];
        for error in cases {
            let data = error.to_data();
            assert_eq!(data.code.0, error.code());
            assert_eq!(data.message, error.message());
        }
    }
}
