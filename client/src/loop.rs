//! Tool-calling loop driven by a stubbed or mocked model turn.

use std::path::Path;

use rmcp::model::{CallToolRequestParams, CallToolResult, ClientConfig, PaginatedRequestParams};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Map, Value, json};

use crate::{
    ClientError, GRANT_ARGUMENT, GRANT_TOKEN, TempRequest, connect, content_text, now_secs,
    replace_private_file, stop, write_private_file,
};

/// Cap on model turns.
pub const MAX_TURNS: usize = 4;

/// One tool offered to the model turn.
#[derive(Clone, Debug)]
pub struct ListedTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// One tool call from a model turn.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Map<String, Value>,
}

/// One message kept for the next model turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    User {
        content: String,
    },
    Assistant {
        content: Option<String>,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
}

/// Text or tool calls from one model turn.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelTurn {
    Final(String),
    Calls(Vec<ToolCall>),
}

/// Calls `count_words` once, then answers with the returned count.
#[derive(Debug)]
pub struct CountWordsStub {
    prompt: String,
    turn: usize,
}

impl CountWordsStub {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            turn: 0,
        }
    }

    pub fn turn(
        &mut self,
        messages: &[Message],
        _tools: &[ListedTool],
    ) -> Result<ModelTurn, ClientError> {
        self.turn += 1;
        if self.turn == 1 {
            return Ok(ModelTurn::Calls(vec![count_words_call(
                "call-1",
                &self.prompt,
            )]));
        }
        let count = last_count(messages)?;
        Ok(ModelTurn::Final(format!("The text has {count} words.")))
    }
}

/// Always asks for `count_words` and never returns a final answer.
#[derive(Debug)]
pub struct LoopingCountWordsStub {
    prompt: String,
    turn: usize,
    seen: Vec<Vec<Message>>,
}

impl LoopingCountWordsStub {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            turn: 0,
            seen: Vec::new(),
        }
    }

    pub fn turns(&self) -> usize {
        self.turn
    }

    pub fn seen(&self) -> &[Vec<Message>] {
        &self.seen
    }

    pub fn turn(
        &mut self,
        messages: &[Message],
        _tools: &[ListedTool],
    ) -> Result<ModelTurn, ClientError> {
        self.turn += 1;
        self.seen.push(messages.to_vec());
        Ok(ModelTurn::Calls(vec![count_words_call(
            &format!("call-{}", self.turn),
            &self.prompt,
        )]))
    }
}

/// Error text when the last allowed turn still asks for tools.
pub fn pending_stop_message(max_turns: usize, pending: &[ToolCall]) -> String {
    let names = pending
        .iter()
        .map(|call| call.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!("Stopped after {max_turns} turns with {names} still pending.")
}

/// Runs the loop with [`MAX_TURNS`].
pub async fn run_loop<F>(gateway: &Path, prompt: &str, model_turn: F) -> Result<String, ClientError>
where
    F: FnMut(&[Message], &[ListedTool]) -> Result<ModelTurn, ClientError>,
{
    run_loop_with_max_turns(gateway, prompt, model_turn, MAX_TURNS).await
}

/// Lists tools, then asks `model_turn` until a final answer or `max_turns`.
pub async fn run_loop_with_max_turns<F>(
    gateway: &Path,
    prompt: &str,
    mut model_turn: F,
    max_turns: usize,
) -> Result<String, ClientError>
where
    F: FnMut(&[Message], &[ListedTool]) -> Result<ModelTurn, ClientError>,
{
    let request = TempRequest::new()?;
    write_prompt_store(&request.file, prompt)?;
    let running = connect(gateway, &request.file).await?;
    let outcome = converse(&running, &request.file, prompt, &mut model_turn, max_turns).await;
    match stop(running).await {
        Ok(()) => outcome,
        Err(error) if outcome.is_ok() => Err(error),
        Err(_) => outcome,
    }
}

async fn converse<F>(
    running: &RunningService<RoleClient, ClientConfig>,
    request_file: &Path,
    prompt: &str,
    model_turn: &mut F,
    max_turns: usize,
) -> Result<String, ClientError>
where
    F: FnMut(&[Message], &[ListedTool]) -> Result<ModelTurn, ClientError>,
{
    let tools = list_tools(running).await?;
    let mut messages = vec![Message::User {
        content: prompt.to_string(),
    }];
    if max_turns == 0 {
        return Err(ClientError::new(pending_stop_message(0, &[])));
    }
    for turn in 1..=max_turns {
        let reply = model_turn(&messages, &tools)?;
        match reply {
            ModelTurn::Final(text) => return Ok(text),
            ModelTurn::Calls(calls) if calls.is_empty() => {
                return Ok(String::new());
            }
            ModelTurn::Calls(calls) => {
                messages.push(Message::Assistant {
                    content: None,
                    tool_calls: calls.clone(),
                });
                if turn == max_turns {
                    return Err(ClientError::new(pending_stop_message(max_turns, &calls)));
                }
                for call in calls {
                    let content = call_listed_tool(running, request_file, prompt, &call).await?;
                    messages.push(Message::Tool {
                        tool_call_id: call.id,
                        content,
                    });
                }
            }
        }
    }
    Err(ClientError::new("The loop ended without a final answer."))
}

async fn list_tools(
    running: &RunningService<RoleClient, ClientConfig>,
) -> Result<Vec<ListedTool>, ClientError> {
    let mut tools = Vec::new();
    let mut cursor = None;
    loop {
        let params = cursor
            .clone()
            .map(|cursor| PaginatedRequestParams::default().with_cursor(Some(cursor)));
        let listed = running
            .list_tools(params)
            .await
            .map_err(|error| ClientError::new(format!("tools/list failed: {error}")))?;
        for tool in listed.tools {
            tools.push(ListedTool {
                name: tool.name.to_string(),
                description: tool
                    .description
                    .map(|text| text.into_owned())
                    .unwrap_or_default(),
                input_schema: Value::Object((*tool.input_schema).clone()),
            });
        }
        match listed.next_cursor {
            Some(next) if !next.is_empty() => cursor = Some(next),
            _ => return Ok(tools),
        }
    }
}

async fn call_listed_tool(
    running: &RunningService<RoleClient, ClientConfig>,
    request_file: &Path,
    prompt: &str,
    call: &ToolCall,
) -> Result<String, ClientError> {
    let mut arguments = call.arguments.clone();
    arguments.remove(GRANT_ARGUMENT);
    replace_grant(request_file, prompt, &call.name, &arguments, GRANT_TOKEN)?;
    arguments.insert(
        GRANT_ARGUMENT.to_string(),
        Value::String(GRANT_TOKEN.to_string()),
    );
    match running
        .call_tool(CallToolRequestParams::new(call.name.clone()).with_arguments(arguments))
        .await
    {
        Ok(result) => Ok(tool_result_text(&result)),
        Err(error) => Ok(error.to_string()),
    }
}

fn tool_result_text(result: &CallToolResult) -> String {
    if result.is_error == Some(true) {
        return content_text(&result.content);
    }
    if let Some(structured) = &result.structured_content {
        return serde_json::to_string(structured).unwrap_or_else(|_| content_text(&result.content));
    }
    content_text(&result.content)
}

fn write_prompt_store(path: &Path, prompt: &str) -> Result<(), ClientError> {
    let store = json!({
        "prompts": {"gen": prompt},
        "grants": []
    });
    write_private_file(path, serde_json::to_string(&store).unwrap().as_bytes())
}

fn replace_grant(
    path: &Path,
    prompt: &str,
    tool: &str,
    arguments: &Map<String, Value>,
    token: &str,
) -> Result<(), ClientError> {
    let store = json!({
        "prompts": {"gen": prompt},
        "grants": [{
            "generation_id": "gen",
            "prompt": prompt,
            "tool": tool,
            "arguments": arguments,
            "issued_at": now_secs(),
            "token": token
        }]
    });
    replace_private_file(path, serde_json::to_string(&store).unwrap().as_bytes())
}

fn count_words_call(id: &str, prompt: &str) -> ToolCall {
    let mut arguments = Map::new();
    arguments.insert("text".to_string(), Value::String(prompt.to_string()));
    ToolCall {
        id: id.to_string(),
        name: "count_words".to_string(),
        arguments,
    }
}

fn last_count(messages: &[Message]) -> Result<u64, ClientError> {
    let Some(Message::Tool { content, .. }) = messages.last() else {
        return Err(ClientError::new("The stub expected a count_words result."));
    };
    let value: Value = serde_json::from_str(content).map_err(|error| {
        ClientError::new(format!("The stub could not read the word count: {error}"))
    })?;
    value
        .get("count")
        .and_then(Value::as_u64)
        .ok_or_else(|| ClientError::new("The stub expected structured_content with count."))
}
