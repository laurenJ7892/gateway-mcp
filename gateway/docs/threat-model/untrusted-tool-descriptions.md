# Untrusted tool descriptions

## Threat

`tools/list` returns the tool description and the argument description. A model can read those strings as instructions. [tools.rs](../../rust/server/src/tools.rs) sets the tool description for `count_words`. The tool description is `WORD_COUNT_TOOL_DESCRIPTION`, `Count words by splitting on whitespace.` The same file sets the `text` field description. That description is `TEXT_DESCRIPTION`, `Words are split on whitespace.` `tools/list` returns the string in either constant. The server lists the tool. The client chooses the tool. [First call](../../traces/first-call.md) records that choice.

## Measure

Treat the description as a label. A test fails when either string changes. [001. Orchestration](../adr/001-orchestration.md) records why the client sees the description. The orchestrator calls `tools/list`.

## Evaluation

Applied. `cargo run --bin evals -- tool_description` compares each listed description with its constant. A failed line names the constant. It does not print the listed string. The `stop` hook does not send the listed string.

## Server change

[tools.rs](../../rust/server/src/tools.rs) names `WORD_COUNT_TOOL_DESCRIPTION`, `WORD_COUNT_DESCRIPTION`, and `COUNT_DESCRIPTION`. It also names `TEXT_DESCRIPTION`. [server.rs](../../rust/server/src/server.rs) advertises `WORD_COUNT_TOOL_DESCRIPTION`. The `text` field uses `TEXT_DESCRIPTION`. The tests compare `tools/list` with those constants.
