//! Ask an xAI model, using the gateway tools as functions.

use std::time::Duration;

use serde_json::{Value, json};

use crate::errors::ClientError;
use crate::tool_loop::{ListedTool, Message, ModelTurn, ToolCall};

pub const XAI_BASE_URL: &str = "https://api.x.ai/v1";
pub const MODEL: &str = "grok-4.7";
pub const SYSTEM: &str =
    "Answer by calling the listed tools. Send the user's text as the tool argument.";

/// Live xAI chat-completions client.
pub struct LiveModel {
    http: reqwest::Client,
    api_key: String,
}

impl LiveModel {
    /// Return a client for the xAI chat completions endpoint.
    pub fn build(api_key: impl Into<String>) -> Result<Self, ClientError> {
        let api_key = api_key.into();
        if api_key.is_empty() {
            return Err(ClientError::model("Set XAI_API_KEY."));
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(|error| ClientError::model(error.to_string()))?;
        Ok(Self { http, api_key })
    }

    /// One chat completion. Tool choice stays with the model.
    pub fn turn(
        &self,
        messages: &[Message],
        tools: &[ListedTool],
    ) -> Result<ModelTurn, ClientError> {
        block_on_from_sync(self.ask(messages, tools))?
    }

    async fn ask(
        &self,
        messages: &[Message],
        tools: &[ListedTool],
    ) -> Result<ModelTurn, ClientError> {
        let mut body = json!({
            "model": MODEL,
            "messages": encode_messages(messages),
        });
        let functions = function_tools(tools);
        if !functions.is_empty() {
            body["tools"] = Value::Array(functions);
            body["tool_choice"] = json!("auto");
            body["parallel_tool_calls"] = json!(false);
        }
        let response = self
            .http
            .post(format!("{XAI_BASE_URL}/chat/completions"))
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|error| ClientError::model(error.to_string()))?;
        let status = response.status();
        let payload: Value = response
            .json()
            .await
            .map_err(|error| ClientError::model(error.to_string()))?;
        if !status.is_success() {
            return Err(ClientError::model(provider_error(
                &payload,
                status.as_u16(),
            )));
        }
        parse_reply(&payload)
    }
}

/// Chat-completions function tools for an xAI request.
pub fn function_tools(tools: &[ListedTool]) -> Vec<Value> {
    tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.input_schema,
                },
            })
        })
        .collect()
}

pub fn encode_messages(messages: &[Message]) -> Vec<Value> {
    messages.iter().map(encode_message).collect()
}

fn encode_message(message: &Message) -> Value {
    match message {
        Message::System { content } => json!({"role": "system", "content": content}),
        Message::User { content } => json!({"role": "user", "content": content}),
        Message::Assistant {
            content,
            tool_calls,
        } => {
            let mut payload = json!({"role": "assistant", "content": content});
            if !tool_calls.is_empty() {
                payload["tool_calls"] = Value::Array(
                    tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.raw_arguments,
                                },
                            })
                        })
                        .collect(),
                );
            }
            payload
        }
        Message::Tool {
            tool_call_id,
            content,
        } => json!({
            "role": "tool",
            "tool_call_id": tool_call_id,
            "content": content,
        }),
    }
}

fn parse_reply(payload: &Value) -> Result<ModelTurn, ClientError> {
    let Some(choices) = payload.get("choices").and_then(Value::as_array) else {
        return Err(ClientError::model("The model returned no choices."));
    };
    let Some(choice) = choices.first() else {
        return Err(ClientError::model("The model returned no choices."));
    };
    let message = choice.get("message").cloned().unwrap_or(Value::Null);
    let content = text_content(message.get("content"));
    let mut calls = Vec::new();
    if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in tool_calls {
            calls.push(parse_tool_call(call));
        }
    }
    if calls.is_empty() {
        Ok(ModelTurn::Final(content.unwrap_or_default()))
    } else {
        Ok(ModelTurn::Calls { content, calls })
    }
}

/// Block on `fut` from a synchronous model turn.
fn block_on_from_sync<T: Send>(
    fut: impl std::future::Future<Output = T> + Send,
) -> Result<T, ClientError> {
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|error| ClientError::model(error.to_string()))?;
    match handle.runtime_flavor() {
        tokio::runtime::RuntimeFlavor::MultiThread => {
            Ok(tokio::task::block_in_place(|| handle.block_on(fut)))
        }
        _ => std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| ClientError::model(error.to_string()))?;
                    Ok(runtime.block_on(fut))
                })
                .join()
                .unwrap_or_else(|_| Err(ClientError::model("The model thread panicked.")))
        }),
    }
}

fn parse_tool_call(call: &Value) -> ToolCall {
    let id = call
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let function = call.get("function").cloned().unwrap_or(Value::Null);
    let name = function
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let raw = match function.get("arguments") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "{}".to_string(),
    };
    let (arguments, error) = parse_arguments(&raw);
    ToolCall {
        id,
        name,
        arguments,
        raw_arguments: raw,
        error,
    }
}

/// Parse tool-call JSON. Invalid JSON becomes a call error, not a crash.
pub fn parse_arguments(raw: &str) -> (serde_json::Map<String, Value>, Option<String>) {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => (map, None),
        Ok(_) => (
            serde_json::Map::new(),
            Some("Tool arguments must be a JSON object.".to_string()),
        ),
        Err(error) => (
            serde_json::Map::new(),
            Some(format!(
                "Tool arguments are not valid JSON: {}.",
                json_error_message(&error)
            )),
        ),
    }
}

fn json_error_message(error: &serde_json::Error) -> String {
    let text = error.to_string();
    text.split(" at line ")
        .next()
        .unwrap_or(&text)
        .trim()
        .to_string()
}

fn text_content(content: Option<&Value>) -> Option<String> {
    match content {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Array(parts)) => {
            let mut text = String::new();
            for part in parts {
                if let Some(piece) = part.get("text").and_then(Value::as_str) {
                    text.push_str(piece);
                } else if let Some(piece) = part.as_str() {
                    text.push_str(piece);
                }
            }
            Some(text)
        }
        Some(other) => Some(other.to_string()),
    }
}

fn provider_error(payload: &Value, status: u16) -> String {
    if let Some(error) = payload.get("error") {
        if let Some(text) = error.as_str() {
            if !text.is_empty() {
                return text.to_string();
            }
        }
        if let Some(text) = error.get("message").and_then(Value::as_str) {
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    format!("The model returned HTTP {status}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_key_asks_for_the_environment_variable() {
        let error = match LiveModel::build("") {
            Ok(_) => panic!("missing key"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "model: Set XAI_API_KEY.");
    }

    #[test]
    fn invalid_tool_arguments_become_a_call_error() {
        let (arguments, error) = parse_arguments("not-json");
        assert!(arguments.is_empty());
        assert!(error.expect("error").contains("not valid JSON"));
        let (_, object_error) = parse_arguments("[1]");
        assert_eq!(
            object_error.as_deref(),
            Some("Tool arguments must be a JSON object.")
        );
    }

    #[test]
    fn parse_reply_reads_text_and_tool_calls() {
        let payload = json!({
            "choices": [{
                "message": {
                    "content": null,
                    "tool_calls": [{
                        "id": "call-1",
                        "function": {
                            "name": "count_words",
                            "arguments": "{\"text\":\"one two three\"}"
                        }
                    }]
                }
            }]
        });
        match parse_reply(&payload).expect("reply") {
            ModelTurn::Calls { content, calls } => {
                assert!(content.is_none());
                assert_eq!(calls[0].name, "count_words");
                assert_eq!(calls[0].arguments["text"], "one two three");
                assert!(calls[0].error.is_none());
            }
            ModelTurn::Final(_) => panic!("expected tool calls"),
        }
    }

    #[test]
    fn parse_reply_keeps_text_sent_with_tool_calls() {
        let payload = json!({
            "choices": [{
                "message": {
                    "content": "I will count the words.",
                    "tool_calls": [{
                        "id": "call-1",
                        "function": {
                            "name": "count_words",
                            "arguments": "{\"text\":\"one two three\"}"
                        }
                    }]
                }
            }]
        });
        match parse_reply(&payload).expect("reply") {
            ModelTurn::Calls { content, calls } => {
                assert_eq!(content.as_deref(), Some("I will count the words."));
                assert_eq!(calls[0].name, "count_words");
            }
            ModelTurn::Final(_) => panic!("expected tool calls"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn block_on_from_sync_runs_on_a_current_thread_runtime() {
        let value = block_on_from_sync(async { 7 }).expect("block");
        assert_eq!(value, 7);
    }
}
