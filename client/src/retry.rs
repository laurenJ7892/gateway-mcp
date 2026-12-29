//! Run a tool call once more, or hand the failure back, or stop.

use crate::errors::{
    ClientError, FailureKind, ToolFields, failure_kind, needs_approval, tool_error,
};
use crate::log::Transcript;
use crate::tool_loop::{Approve, ToolCall};

/// One tool result: text for the model, and fields for the log.
#[derive(Clone, Debug)]
pub struct CallResult {
    pub text: String,
    pub fields: ToolFields,
}

/// Run one call. Return text for the model and the repair count.
///
/// An approval refusal asks once, then runs the call again or stops. A first
/// bad argument is returned so the model can fix it. A success keeps that
/// count. A second bad argument, a policy refusal, or any other failure
/// raises.
pub async fn carry_out<F, Fut>(
    call: &ToolCall,
    mut perform: F,
    log: &Transcript,
    round_index: usize,
    approve: Approve<'_>,
    repairs: usize,
) -> Result<(String, usize), ClientError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<CallResult, ClientError>>,
{
    let mut result = perform_call(call, &mut perform).await?;
    log.tool_result(round_index, &call.name, &result.fields)?;
    if needs_approval(&result.fields) {
        result = after_approval(call, &mut perform, approve, log, round_index).await?;
    }
    let kind = failure_kind(&result.fields);
    if kind == Some(FailureKind::Arguments) && repairs < 1 {
        return Ok((result.text, repairs + 1));
    }
    if kind.is_some() || !result.fields.ok {
        return Err(tool_error(&result.fields, &call.name));
    }
    Ok((result.text, repairs))
}

async fn perform_call<F, Fut>(call: &ToolCall, perform: &mut F) -> Result<CallResult, ClientError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<CallResult, ClientError>>,
{
    if let Some(error) = &call.error {
        return Ok(CallResult {
            text: error.clone(),
            fields: ToolFields::failure(None, error.clone(), false),
        });
    }
    attempt(perform).await
}

async fn attempt<F, Fut>(perform: &mut F) -> Result<CallResult, ClientError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<CallResult, ClientError>>,
{
    let first = perform().await?;
    if failure_kind(&first.fields) != Some(FailureKind::Transient) {
        return Ok(first);
    }
    let mut second = perform().await?;
    if failure_kind(&second.fields) == Some(FailureKind::Transient) {
        return Err(tool_error(&second.fields, "tool"));
    }
    second.fields.retried = second.fields.ok;
    Ok(second)
}

async fn after_approval<F, Fut>(
    call: &ToolCall,
    perform: &mut F,
    approve: Approve<'_>,
    log: &Transcript,
    round_index: usize,
) -> Result<CallResult, ClientError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<CallResult, ClientError>>,
{
    let accepted = approve(&call.name, &call.arguments);
    log.approval(round_index, &call.name, accepted)?;
    if !accepted {
        return Err(ClientError::loop_error(format!("Declined {}.", call.name)));
    }
    let result = attempt(perform).await?;
    log.tool_result(round_index, &call.name, &result.fields)?;
    if needs_approval(&result.fields) {
        return Err(tool_error(&result.fields, &call.name));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Transcript;
    use serde_json::{Map, Value};
    use std::sync::{Arc, Mutex};

    fn scratch() -> Transcript {
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-retry-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        Transcript::create(&dir).expect("transcript")
    }

    fn call() -> ToolCall {
        let mut arguments = Map::new();
        arguments.insert("text".to_string(), Value::String("one".to_string()));
        ToolCall {
            id: "call-1".to_string(),
            name: "count_words".to_string(),
            arguments,
            raw_arguments: "{\"text\":\"one\"}".to_string(),
            error: None,
        }
    }

    fn scripted(
        results: Vec<CallResult>,
    ) -> impl FnMut() -> std::future::Ready<Result<CallResult, ClientError>> {
        let results = Arc::new(Mutex::new(results));
        move || {
            let mut results = results.lock().expect("results");
            let next = if results.len() > 1 {
                results.remove(0)
            } else {
                results[0].clone()
            };
            std::future::ready(Ok(next))
        }
    }

    fn ok_count() -> CallResult {
        CallResult {
            text: "{\"count\":1}".to_string(),
            fields: ToolFields::success("{\"count\":1}"),
        }
    }

    fn fail(code: Option<i32>, message: &str, is_error: bool) -> CallResult {
        CallResult {
            text: message.to_string(),
            fields: ToolFields::failure(code, message, is_error),
        }
    }

    #[tokio::test]
    async fn busy_gate_retries_without_telling_the_model() {
        let log = scratch();
        let mut approve = |_: &str, _: &Map<String, Value>| false;
        let (text, repairs) = carry_out(
            &call(),
            scripted(vec![
                fail(
                    Some(-32000),
                    "Too many calls are already running. The limit is 4.",
                    false,
                ),
                ok_count(),
            ]),
            &log,
            1,
            &mut approve,
            0,
        )
        .await
        .expect("retry");
        let raw = std::fs::read_to_string(log.path()).expect("trace");
        let _ = std::fs::remove_dir_all(log.path().parent().unwrap());
        assert_eq!(text, "{\"count\":1}");
        assert_eq!(repairs, 0);
        assert!(raw.contains("\"retried\":true"));
        assert!(!raw.contains("\"kind\""));
    }

    #[tokio::test]
    async fn second_busy_failure_stops_without_a_tool_result() {
        let log = scratch();
        let mut approve = |_: &str, _: &Map<String, Value>| false;
        let error = carry_out(
            &call(),
            scripted(vec![fail(
                Some(-32000),
                "Too many calls are already running. The limit is 4.",
                false,
            )]),
            &log,
            1,
            &mut approve,
            0,
        )
        .await
        .expect_err("second busy");
        let raw = std::fs::read_to_string(log.path()).expect("trace");
        let _ = std::fs::remove_dir_all(log.path().parent().unwrap());
        assert_eq!(
            error.message(),
            "Too many calls are already running. The limit is 4."
        );
        assert!(!raw.contains("tool_result"));
    }

    #[tokio::test]
    async fn timeout_retries_and_pin_change_does_not() {
        let log = scratch();
        let mut approve = |_: &str, _: &Map<String, Value>| false;
        let (text, _) = carry_out(
            &call(),
            scripted(vec![
                fail(Some(-32001), "Request 'tools/call' timed out", false),
                ok_count(),
            ]),
            &log,
            1,
            &mut approve,
            0,
        )
        .await
        .expect("timeout retry");
        assert_eq!(text, "{\"count\":1}");

        let error = carry_out(
            &call(),
            scripted(vec![fail(Some(-32001), "tool_definition_changed", false)]),
            &log,
            1,
            &mut approve,
            0,
        )
        .await
        .expect_err("pin change");
        let _ = std::fs::remove_dir_all(log.path().parent().unwrap());
        assert_eq!(error.message(), "tool_definition_changed");
        assert_eq!(error.source(), crate::Source::Gateway);
    }

    #[tokio::test]
    async fn first_bad_argument_returns_and_second_stops() {
        let log = scratch();
        let mut approve = |_: &str, _: &Map<String, Value>| false;
        let (text, repairs) = carry_out(
            &call(),
            scripted(vec![fail(None, "text is too long", true)]),
            &log,
            1,
            &mut approve,
            0,
        )
        .await
        .expect("first repair");
        assert_eq!(text, "text is too long");
        assert_eq!(repairs, 1);

        let error = carry_out(
            &call(),
            scripted(vec![fail(None, "text is still too long", true)]),
            &log,
            2,
            &mut approve,
            repairs,
        )
        .await
        .expect_err("second argument");
        let raw = std::fs::read_to_string(log.path()).expect("trace");
        let _ = std::fs::remove_dir_all(log.path().parent().unwrap());
        assert_eq!(error.message(), "text is still too long");
        assert!(raw.contains("\"kind\":\"arguments\""));
    }

    #[tokio::test]
    async fn read_only_and_policy_stop() {
        let log = scratch();
        let mut asked = false;
        let mut approve = |_: &str, _: &Map<String, Value>| {
            asked = true;
            true
        };
        let error = carry_out(
            &call(),
            scripted(vec![fail(
                Some(-32006),
                "write_file is blocked in read-only mode.",
                false,
            )]),
            &log,
            1,
            &mut approve,
            0,
        )
        .await
        .expect_err("read only");
        let _ = std::fs::remove_dir_all(log.path().parent().unwrap());
        assert!(!asked);
        assert_eq!(error.message(), "write_file is blocked in read-only mode.");
    }

    #[tokio::test]
    async fn invalid_arguments_skip_the_gateway() {
        let log = scratch();
        let mut called = 0;
        let mut approve = |_: &str, _: &Map<String, Value>| false;
        let mut broken = call();
        broken.error = Some("Tool arguments are not valid JSON: .".to_string());
        let (text, repairs) = carry_out(
            &broken,
            || {
                called += 1;
                std::future::ready(Ok(ok_count()))
            },
            &log,
            1,
            &mut approve,
            0,
        )
        .await
        .expect("parse error");
        let raw = std::fs::read_to_string(log.path()).expect("trace");
        let _ = std::fs::remove_dir_all(log.path().parent().unwrap());
        assert_eq!(called, 0);
        assert_eq!(repairs, 1);
        assert!(text.contains("not valid JSON"));
        assert!(raw.contains("\"kind\":\"arguments\""));
    }
}
