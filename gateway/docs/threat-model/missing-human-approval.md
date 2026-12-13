# A missing human approval

## Threat

The client calls `tools/call` for `count_words` with no approval step. The call returns a count. If this server registered a tool that writes, deletes, or sends `text`, `tools/call` would run that tool with no approval step.

## Measure

Require approval for every registered tool except `count_words`. `count_words` runs with no approval. Any other registered tool waits until a person approves the call. An unknown name still ends as the tool error `Unknown tool: phone_home`. [First call](../../traces/first-call.md) records that error. [001. Orchestration](../adr/001-orchestration.md) chooses the option with fewer steps, so `count_words` has no approval step. A later choice that changes how approval works belongs in a new ADR.

## Evaluation

Applied. [server.rs](../../rust/server/src/server.rs) runs timing, `PinGate`, `MaxConcurrentCalls`, and `ApprovalGate`. `ApprovalGate` follows `MaxConcurrentCalls`. The no-approval set is `count_words`. The registered set is `count_words` and `most_common_word`. A `most_common_word` call raises `most_common_word needs human approval.` An unknown name still ends as `Unknown tool: phone_home`.

## Server change

`ApprovalGate` follows `MaxConcurrentCalls` in [server.rs](../../rust/server/src/server.rs). The no-approval set is `count_words`. The registered set is `count_words` and `most_common_word`. On `tools/call`, `count_words` proceeds. A registered name absent from the no-approval set returns code `-32005`. `GatewayError::NeedsApproval` in [errors.rs](../../rust/core/src/errors.rs) returns `{name} needs human approval.` Any other name proceeds. The server still returns `Unknown tool: phone_home` for that name.

Build the gate in a test with registered names `count_words` and `delete_file`, and with `count_words` in the no-approval set. The `delete_file` call raises. When `count_words` is the only registered name, the `phone_home` call proceeds to the next handler.
