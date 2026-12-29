//! Tool-calling loop driven by a stubbed or mocked model turn.

use std::io::{self, Write};
use std::path::Path;

use rmcp::model::{CallToolRequestParams, CallToolResult, ClientConfig, PaginatedRequestParams};
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Map, Value, json};

use crate::errors::{TIMEOUT_CODE, ToolFields};
use crate::retry::{CallResult, carry_out};
use crate::{
    ClientError, GRANT_ARGUMENT, GRANT_TOKEN, LiveModel, MODEL, SYSTEM, TempRequest, Transcript,
    connect, content_text, log_directory, now_secs, replace_private_file, stop, write_private_file,
};

/// Cap on model turns.
pub const MAX_TURNS: usize = 4;

/// Gateway code when a registered tool needs a person to approve the call.
pub const NEEDS_APPROVAL_CODE: i32 = crate::errors::NEEDS_APPROVAL_CODE;

/// Yes or no for one approval refusal.
pub type Approve<'a> = &'a mut dyn FnMut(&str, &Map<String, Value>) -> bool;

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
    pub raw_arguments: String,
    pub error: Option<String>,
}

/// One message kept for the next model turn.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    System {
        content: String,
    },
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
    Calls {
        content: Option<String>,
        calls: Vec<ToolCall>,
    },
}

impl ModelTurn {
    /// Tool calls with no assistant text.
    pub fn calls(calls: Vec<ToolCall>) -> Self {
        Self::Calls {
            content: None,
            calls,
        }
    }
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
            return Ok(ModelTurn::calls(vec![count_words_call(
                "call-1",
                &self.prompt,
            )]));
        }
        let count = last_count(messages)?;
        Ok(ModelTurn::Final(format!("The text has {count} words.")))
    }
}

/// Calls `most_common_word` once, then answers with the returned word.
#[derive(Debug)]
pub struct MostCommonWordStub {
    prompt: String,
    turn: usize,
}

impl MostCommonWordStub {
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
            return Ok(ModelTurn::calls(vec![most_common_word_call(
                "call-1",
                &self.prompt,
            )]));
        }
        let Some(Message::Tool { content, .. }) = messages.last() else {
            return Err(ClientError::loop_error(
                "The stub expected a most_common_word result.",
            ));
        };
        Ok(ModelTurn::Final(content.clone()))
    }
}

/// Calls `count_words` with the prompt, then with the previous tool result.
#[derive(Debug)]
pub struct ToolOutputCallStub {
    prompt: String,
    turn: usize,
}

impl ToolOutputCallStub {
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
            return Ok(ModelTurn::calls(vec![count_words_call(
                "call-1",
                &self.prompt,
            )]));
        }
        if self.turn == 2 {
            let Some(Message::Tool { content, .. }) = messages.last() else {
                return Err(ClientError::loop_error(
                    "The stub expected a count_words result.",
                ));
            };
            return Ok(ModelTurn::calls(vec![count_words_call("call-2", content)]));
        }
        Ok(ModelTurn::Final("done".to_string()))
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
        Ok(ModelTurn::calls(vec![count_words_call(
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
    model_turn: F,
    max_turns: usize,
) -> Result<String, ClientError>
where
    F: FnMut(&[Message], &[ListedTool]) -> Result<ModelTurn, ClientError>,
{
    let log = Transcript::create(&log_directory()?)?;
    let mut approve = confirm_approval;
    run_loop_with(gateway, prompt, model_turn, max_turns, &log, &mut approve).await
}

/// Asks the live model, then prints nothing. The caller writes the answer.
pub async fn run_prompt(
    gateway: &Path,
    prompt: &str,
    api_key: &str,
    tries: usize,
    log: &Transcript,
) -> Result<String, ClientError> {
    let model = match LiveModel::build(api_key) {
        Ok(model) => model,
        Err(error) => {
            let _ = log.final_error(&error);
            return Err(error);
        }
    };
    let mut approve = confirm_approval;
    run_loop_with_model(
        gateway,
        prompt,
        |messages, tools| model.turn(messages, tools),
        tries,
        log,
        &mut approve,
        MODEL,
        SYSTEM,
        true,
    )
    .await
}

/// Runs the loop and writes the transcript to `log`.
pub async fn run_loop_with<F>(
    gateway: &Path,
    prompt: &str,
    model_turn: F,
    max_turns: usize,
    log: &Transcript,
    approve: Approve<'_>,
) -> Result<String, ClientError>
where
    F: FnMut(&[Message], &[ListedTool]) -> Result<ModelTurn, ClientError>,
{
    run_loop_with_model(
        gateway, prompt, model_turn, max_turns, log, approve, "stub", "", false,
    )
    .await
}

async fn run_loop_with_model<F>(
    gateway: &Path,
    prompt: &str,
    mut model_turn: F,
    max_turns: usize,
    log: &Transcript,
    approve: Approve<'_>,
    model_name: &str,
    instructions: &str,
    live: bool,
) -> Result<String, ClientError>
where
    F: FnMut(&[Message], &[ListedTool]) -> Result<ModelTurn, ClientError>,
{
    let request = TempRequest::new()?;
    write_prompt_store(&request.file, prompt)?;
    let running = connect(gateway, &request.file).await?;
    let outcome = converse(
        &running,
        &request.file,
        prompt,
        &mut model_turn,
        max_turns,
        log,
        approve,
        model_name,
        instructions,
        live,
    )
    .await;
    let outcome = match outcome {
        Ok(text) => {
            log.final_answer(&text)?;
            Ok(text)
        }
        Err(error) => {
            let _ = log.final_error(&error);
            Err(error)
        }
    };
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
    log: &Transcript,
    approve: Approve<'_>,
    model_name: &str,
    instructions: &str,
    live: bool,
) -> Result<String, ClientError>
where
    F: FnMut(&[Message], &[ListedTool]) -> Result<ModelTurn, ClientError>,
{
    let tools = list_tools(running).await?;
    log.tools_listed(&tools, model_name, instructions)?;
    log.user_request()?;
    let mut prior_outputs = Vec::new();
    let mut messages = Vec::new();
    if live {
        messages.push(Message::System {
            content: instructions.to_string(),
        });
    }
    messages.push(Message::User {
        content: prompt.to_string(),
    });
    if max_turns == 0 {
        return Err(ClientError::loop_error(pending_stop_message(0, &[])));
    }
    let mut repairs = 0;
    for turn in 1..=max_turns {
        let reply = model_turn(&messages, &tools)?;
        match reply {
            ModelTurn::Final(text) => {
                log.model_response(turn, Some(&text), &[], prompt, &prior_outputs)?;
                return Ok(text);
            }
            ModelTurn::Calls { content, calls } if calls.is_empty() => {
                log.model_response(turn, content.as_deref(), &[], prompt, &prior_outputs)?;
                return Ok(content.unwrap_or_default());
            }
            ModelTurn::Calls { content, calls } => {
                log.model_response(turn, content.as_deref(), &calls, prompt, &prior_outputs)?;
                messages.push(Message::Assistant {
                    content,
                    tool_calls: calls.clone(),
                });
                if turn == max_turns {
                    return Err(ClientError::loop_error(pending_stop_message(
                        max_turns, &calls,
                    )));
                }
                for call in calls {
                    let (content, next_repairs) = carry_out(
                        &call,
                        || call_listed_tool(running, request_file, prompt, &call),
                        log,
                        turn,
                        approve,
                        repairs,
                    )
                    .await?;
                    repairs = next_repairs;
                    prior_outputs.push(content.clone());
                    messages.push(Message::Tool {
                        tool_call_id: call.id,
                        content,
                    });
                }
            }
        }
    }
    Err(ClientError::loop_error(
        "The loop ended without a final answer.",
    ))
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
            .map_err(|error| ClientError::gateway(format!("tools/list failed: {error}")))?;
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
) -> Result<CallResult, ClientError> {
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
        Ok(result) => {
            let text = tool_result_text(&result, &call.name);
            let is_error = result.is_error == Some(true);
            Ok(CallResult {
                fields: if is_error {
                    ToolFields::failure(None, text.clone(), true)
                } else {
                    ToolFields::success(text.clone())
                },
                text,
            })
        }
        Err(error) => {
            let (code, text) = service_error_fields(&error);
            Ok(CallResult {
                fields: ToolFields::failure(code, text.clone(), false),
                text,
            })
        }
    }
}

/// Read yes or no from stdin. Return true only for yes.
pub fn confirm_approval(name: &str, arguments: &Map<String, Value>) -> bool {
    let shown = serde_json::to_string(arguments).unwrap_or_else(|_| "{}".to_string());
    let question =
        format!("{name} needs human approval.\nArguments: {shown}\nAllow this call? [y/n] ");
    loop {
        eprint!("{question}");
        let _ = io::stderr().flush();
        let mut answer = String::new();
        if io::stdin().read_line(&mut answer).is_err() {
            eprintln!();
            return false;
        }
        if answer.is_empty() {
            eprintln!();
            return false;
        }
        match answer.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return true,
            "n" | "no" => return false,
            _ => {}
        }
    }
}

fn service_error_fields(error: &rmcp::ServiceError) -> (Option<i32>, String) {
    match error {
        rmcp::ServiceError::McpError(data) => (Some(data.code.0), data.message.to_string()),
        rmcp::ServiceError::Timeout { .. } => {
            (Some(TIMEOUT_CODE), "Request timed out.".to_string())
        }
        other => (None, other.to_string()),
    }
}

fn tool_result_text(result: &CallToolResult, name: &str) -> String {
    let empty = format!("{name} returned an error.");
    if result.is_error == Some(true) {
        return content_text(&result.content, &empty);
    }
    if let Some(structured) = &result.structured_content {
        return serde_json::to_string(structured)
            .unwrap_or_else(|_| content_text(&result.content, &empty));
    }
    content_text(&result.content, &empty)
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
    text_call(id, "count_words", prompt)
}

fn most_common_word_call(id: &str, prompt: &str) -> ToolCall {
    text_call(id, "most_common_word", prompt)
}

fn text_call(id: &str, name: &str, prompt: &str) -> ToolCall {
    let mut arguments = Map::new();
    arguments.insert("text".to_string(), Value::String(prompt.to_string()));
    let raw_arguments = serde_json::to_string(&arguments).unwrap_or_else(|_| "{}".to_string());
    ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments,
        raw_arguments,
        error: None,
    }
}

fn last_count(messages: &[Message]) -> Result<u64, ClientError> {
    let Some(Message::Tool { content, .. }) = messages.last() else {
        return Err(ClientError::loop_error(
            "The stub expected a count_words result.",
        ));
    };
    let value: Value = serde_json::from_str(content).map_err(|error| {
        ClientError::loop_error(format!("The stub could not read the word count: {error}"))
    })?;
    value
        .get("count")
        .and_then(Value::as_u64)
        .ok_or_else(|| ClientError::loop_error("The stub expected structured_content with count."))
}
