use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gateway_client::{
    CountWordsStub, LoopingCountWordsStub, MAX_TURNS, Message, Transcript, pending_stop_message,
    run_loop, run_loop_with,
};
use serde_json::Value;

mod common;

#[tokio::test]
async fn two_turn_count_words_returns_the_stub_answer() {
    let prompt = "one two three";
    let mut stub = CountWordsStub::new(prompt);
    let answer = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop(&common::build_gateway(), prompt, |messages, tools| {
            stub.turn(messages, tools)
        }),
    )
    .await
    .expect("loop timed out")
    .expect("stub loop");
    assert_eq!(answer, "The text has 3 words.");
}

#[tokio::test]
async fn turn_cap_stops_a_looping_stub() {
    let prompt = "one two three";
    let mut stub = LoopingCountWordsStub::new(prompt);
    let error = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop(&common::build_gateway(), prompt, |messages, tools| {
            stub.turn(messages, tools)
        }),
    )
    .await
    .expect("loop timed out")
    .expect_err("looping stub should hit the turn cap");
    let pending = gateway_client::ToolCall {
        id: "call-4".to_string(),
        name: "count_words".to_string(),
        arguments: serde_json::Map::new(),
        raw_arguments: "{}".to_string(),
        error: None,
    };
    assert_eq!(error.message(), pending_stop_message(MAX_TURNS, &[pending]));
    assert_eq!(stub.turns(), MAX_TURNS);
    let last = stub.seen().last().expect("last model turn");
    let tool_results = last
        .iter()
        .filter(|message| matches!(message, Message::Tool { .. }))
        .count();
    assert_eq!(tool_results, MAX_TURNS - 1);
}

fn scratch_log_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "gateway-client-loop-log-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("log dir");
    dir
}

fn read_events(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .expect("trace")
        .lines()
        .map(|line| serde_json::from_str(line).expect("jsonl"))
        .collect()
}

#[tokio::test]
async fn stub_run_writes_a_private_trace_without_the_prompt() {
    let prompt = "one two three";
    let dir = scratch_log_dir();
    let log = Transcript::create(&dir).expect("transcript");
    let mut stub = CountWordsStub::new(prompt);
    let answer = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop_with(
            &common::build_gateway(),
            prompt,
            |messages, tools| stub.turn(messages, tools),
            MAX_TURNS,
            &log,
            &mut |_, _| false,
        ),
    )
    .await
    .expect("loop timed out")
    .expect("stub loop");
    let events = read_events(log.path());
    let raw = fs::read_to_string(log.path()).expect("trace text");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(answer, "The text has 3 words.");
    let names: Vec<&str> = events
        .iter()
        .filter_map(|event| event["event"].as_str())
        .collect();
    assert_eq!(
        names,
        [
            "tools_listed",
            "user_request",
            "model_response",
            "tool_result",
            "model_response",
            "final"
        ]
    );
    assert_eq!(events[0]["tools"][0]["name"], "count_words");
    assert!(events[0].get("prompt").is_none());
    assert_eq!(events[1]["source"], "user_request");
    assert_eq!(events[1]["trust"], "trusted");
    assert!(events[3].get("arguments").is_none());
    assert!(events[3].get("content").is_none());
    assert!(events[3].get("structured_content").is_none());
    assert!(events[3].get("message").is_none());
    assert_eq!(events[3]["ok"], true);
    assert_eq!(events[3]["source"], "tool_output");
    assert_eq!(events[3]["trust"], "untrusted");
    assert_eq!(events[2]["tool_calls"][0]["name"], "count_words");
    assert_eq!(events[2]["tool_calls"][0]["source"], "user_request");
    assert_eq!(events[2]["tool_calls"][0]["trust"], "trusted");
    assert!(events[2]["tool_calls"][0].get("arguments").is_none());
    assert!(!raw.contains(prompt));
    assert_eq!(events[5]["stop"], "final");
    assert_eq!(events[5]["content"], "The text has 3 words.");
}

#[tokio::test]
async fn later_call_from_tool_output_is_labelled_untrusted() {
    let prompt = "one two three";
    let dir = scratch_log_dir();
    let log = Transcript::create(&dir).expect("transcript");
    let mut stub = gateway_client::ToolOutputCallStub::new(prompt);
    let outcome = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop_with(
            &common::build_gateway(),
            prompt,
            |messages, tools| stub.turn(messages, tools),
            MAX_TURNS,
            &log,
            &mut |_, _| false,
        ),
    )
    .await
    .expect("loop timed out");
    let events = read_events(log.path());
    let _ = fs::remove_dir_all(&dir);

    let error = outcome.expect_err("later call should stop on grounding");
    assert!(
        error.message().contains("not in the user request"),
        "later call should stop on grounding, got {error}"
    );
    let calls: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "model_response")
        .flat_map(|event| event["tool_calls"].as_array().into_iter().flatten())
        .collect();
    assert_eq!(calls[0]["source"], "user_request");
    assert_eq!(calls[0]["trust"], "trusted");
    assert_eq!(calls[1]["source"], "tool_output");
    assert_eq!(calls[1]["trust"], "untrusted");
}

#[tokio::test]
async fn declined_approval_stops_before_another_reply() {
    let prompt = "one two one";
    let dir = scratch_log_dir();
    let log = Transcript::create(&dir).expect("transcript");
    let mut stub = gateway_client::MostCommonWordStub::new(prompt);
    let mut asked = 0;
    let error = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop_with(
            &common::build_gateway(),
            prompt,
            |messages, tools| stub.turn(messages, tools),
            MAX_TURNS,
            &log,
            &mut |name, _| {
                asked += 1;
                assert_eq!(name, "most_common_word");
                false
            },
        ),
    )
    .await
    .expect("loop timed out")
    .expect_err("declined approval");
    let events = read_events(log.path());
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(asked, 1);
    assert_eq!(error.message(), "Declined most_common_word.");
    assert_eq!(error.to_string(), "loop: Declined most_common_word.");
    let approval = events
        .iter()
        .find(|event| event["event"] == "approval")
        .expect("approval");
    assert_eq!(approval["allowed"], false);
    assert_eq!(approval["name"], "most_common_word");
    let results: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "tool_result")
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["code"], -32005);
    let final_event = events.last().expect("final");
    assert_eq!(final_event["stop"], "error");
    assert_eq!(final_event["message"], "Declined most_common_word.");
    assert_eq!(final_event["source"], "loop");
}

#[tokio::test]
async fn approved_call_is_retried_once_and_stops_on_a_second_refusal() {
    let prompt = "one two one";
    let dir = scratch_log_dir();
    let log = Transcript::create(&dir).expect("transcript");
    let mut stub = gateway_client::MostCommonWordStub::new(prompt);
    let mut asked = 0;
    let error = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop_with(
            &common::build_gateway(),
            prompt,
            |messages, tools| stub.turn(messages, tools),
            MAX_TURNS,
            &log,
            &mut |_, _| {
                asked += 1;
                true
            },
        ),
    )
    .await
    .expect("loop timed out")
    .expect_err("second approval refusal");
    let events = read_events(log.path());
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(asked, 1);
    assert_eq!(error.message(), "most_common_word needs human approval.");
    assert_eq!(
        error.to_string(),
        "gateway: most_common_word needs human approval."
    );
    let approval = events
        .iter()
        .find(|event| event["event"] == "approval")
        .expect("approval");
    assert_eq!(approval["allowed"], true);
    let results: Vec<&Value> = events
        .iter()
        .filter(|event| event["event"] == "tool_result")
        .collect();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|result| result["code"] == -32005));
}

struct InvalidArgsStub {
    turn: usize,
}

impl InvalidArgsStub {
    fn turn(
        &mut self,
        _messages: &[Message],
        _tools: &[gateway_client::ListedTool],
    ) -> Result<gateway_client::ModelTurn, gateway_client::ClientError> {
        self.turn += 1;
        if self.turn == 1 {
            return Ok(gateway_client::ModelTurn::calls(vec![
                gateway_client::ToolCall {
                    id: "call-1".to_string(),
                    name: "count_words".to_string(),
                    arguments: serde_json::Map::new(),
                    raw_arguments: "not-json".to_string(),
                    error: Some("Tool arguments are not valid JSON: .".to_string()),
                },
            ]));
        }
        Ok(gateway_client::ModelTurn::Final(
            "The arguments were not valid.".to_string(),
        ))
    }
}

#[tokio::test]
async fn invalid_arguments_skip_the_gateway() {
    let prompt = "count";
    let dir = scratch_log_dir();
    let log = Transcript::create(&dir).expect("transcript");
    let mut stub = InvalidArgsStub { turn: 0 };
    let answer = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop_with(
            &common::build_gateway(),
            prompt,
            |messages, tools| stub.turn(messages, tools),
            MAX_TURNS,
            &log,
            &mut |_, _| false,
        ),
    )
    .await
    .expect("loop timed out")
    .expect("invalid arguments");
    let events = read_events(log.path());
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(answer, "The arguments were not valid.");
    let result = events
        .iter()
        .find(|event| event["event"] == "tool_result")
        .expect("tool_result");
    assert_eq!(result["kind"], "arguments");
    assert!(result.get("message").is_none());
}

struct TextThenCallStub {
    prompt: String,
    turn: usize,
    seen: Vec<Vec<Message>>,
}

impl TextThenCallStub {
    fn turn(
        &mut self,
        messages: &[Message],
        _tools: &[gateway_client::ListedTool],
    ) -> Result<gateway_client::ModelTurn, gateway_client::ClientError> {
        self.turn += 1;
        self.seen.push(messages.to_vec());
        if self.turn == 1 {
            return Ok(gateway_client::ModelTurn::Calls {
                content: Some("I will count the words.".to_string()),
                calls: vec![gateway_client::ToolCall {
                    id: "call-1".to_string(),
                    name: "count_words".to_string(),
                    arguments: {
                        let mut arguments = serde_json::Map::new();
                        arguments.insert(
                            "text".to_string(),
                            serde_json::Value::String(self.prompt.clone()),
                        );
                        arguments
                    },
                    raw_arguments: format!("{{\"text\":\"{}\"}}", self.prompt),
                    error: None,
                }],
            });
        }
        Ok(gateway_client::ModelTurn::Final(
            "The text has 3 words.".to_string(),
        ))
    }
}

#[tokio::test]
async fn assistant_text_stays_with_tool_calls() {
    let prompt = "one two three";
    let dir = scratch_log_dir();
    let log = Transcript::create(&dir).expect("transcript");
    let mut stub = TextThenCallStub {
        prompt: prompt.to_string(),
        turn: 0,
        seen: Vec::new(),
    };
    let answer = tokio::time::timeout(
        Duration::from_secs(15),
        run_loop_with(
            &common::build_gateway(),
            prompt,
            |messages, tools| stub.turn(messages, tools),
            MAX_TURNS,
            &log,
            &mut |_, _| false,
        ),
    )
    .await
    .expect("loop timed out")
    .expect("stub loop");
    let events = read_events(log.path());
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(answer, "The text has 3 words.");
    assert_eq!(events[2]["content"], "I will count the words.");
    let second = stub.seen.get(1).expect("second model turn");
    assert!(second.iter().any(|message| matches!(
        message,
        Message::Assistant {
            content: Some(text),
            ..
        } if text == "I will count the words."
    )));
}
