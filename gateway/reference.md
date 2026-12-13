# Word counter reference

The server registers two tools, `count_words` and `most_common_word`. `count_words` splits text on whitespace and returns a `WordCount`. `most_common_word` returns the most common word and how many times it appears. Empty text returns a count of 0 from both tools. The server uses the 2026-07-28 MCP protocol over stdio.

Start commands are in [Run the word counter](README.md).

`rust/server/src/server.rs` runs timing, then drops a blocked grant, then `PinGate`, `ReadOnlyMode`, `MaxConcurrentCalls(4)`, `ApprovalGate`, and `RequestGrounding`. That order is outermost first. `count_words` has no approval step. `most_common_word` needs human approval. `count_words`, `most_common_word`, `WordCount`, `MostCommonWord`, `MAX_TEXT_LENGTH`, and the `text` description are in `rust/server/src/tools.rs`. Start the live server with `.cursor/run-gateway-mcp.sh`. That script sets `GATEWAY_USER_REQUEST_FILE`.

## Tool

`count_words` takes one required string, `text`.

```json
{
  "type": "object",
  "properties": {
    "text": {
      "description": "Words are split on whitespace.",
      "maxLength": 100000,
      "type": "string"
    }
  },
  "required": ["text"]
}
```

`count_words` returns a `WordCount`. `count` is an integer with a minimum of 0.

```json
{
  "description": "How many words the text contains.",
  "properties": {
    "count": {
      "description": "Words in the text, split on whitespace.",
      "minimum": 0,
      "title": "Count",
      "type": "integer"
    }
  },
  "required": ["count"],
  "title": "WordCount",
  "type": "object"
}
```

A call with `{"text": "one two three"}` returns `{"count": 3}` in `structured_content`. The `content` text is `{`, a newline, two spaces, `"count": 3`, a newline, and `}`. A call with empty text, or with text that is only whitespace, returns `{"count": 0}` in `structured_content`. The `content` text for that call has `0` where the call above has `3`. The server rejects a missing `text`, a `text` that is not a string, or a `text` longer than 100000 characters. `count_words` does not run for those arguments.

## Errors

The server returns a JSON-RPC error when 4 `tools/call` requests are already running. The JSON-RPC code is `-32000`. The message is `Too many calls are already running. The limit is 4.` `GatewayError::TooManyCalls` in `rust/core/src/errors.rs` builds that message.

`most_common_word` returns a JSON-RPC error. The code is `-32005`. The message is `most_common_word needs human approval.` `GatewayError::NeedsApproval` in `rust/core/src/errors.rs` builds that message.

`ReadOnlyMode` returns a JSON-RPC error when `read_only_hint` is not true. The code is `-32006`. The message is `{name} is blocked in read-only mode.` `GatewayError::WritesBlocked` in `rust/core/src/errors.rs` builds that message. A `ReadOnlyMode` with no server returns `Read-only mode has no server.` with code `-32006`.

`RequestGrounding` returns a JSON-RPC error when a stripped top-level string argument does not equal the stripped user request for that generation. The code is `-32007`. The message is `{name} is blocked: an argument is not in the user request.` `GatewayError::NotInUserRequest` in `rust/core/src/errors.rs` builds that message. A `RequestGrounding` with no server returns `Request grounding has no server.` with code `-32007`.

## Middleware

`TimingLog` writes one line with the tracing target `gateway.middleware`. The line names a tool call by the tool name. The line names any other message by its method. The elapsed time has two decimal places. When `count_words` takes 0.48 milliseconds and returns a tool result, the line is `count_words completed in 0.48ms`. When the call returns a JSON-RPC error, the line is `count_words failed in 0.48ms`.

`DropBlockedGrant` follows `TimingLog`. When a later check blocks the tool, it removes the grant whose token is on that call.

`PinGate` checks each `tools/call` against `pins.json`. The pin is a hash of the tool name, the description, the input schema, the output schema, and the annotations. Changing `read_only_hint` changes the hash. Removing the annotations changes the hash. The call runs when that hash matches. A different hash returns `tool_definition_changed` with code `-32001`. A tool with no pin returns `tool_not_pinned` with code `-32002`. A pins file that is not valid JSON, or that is not an object, returns code `-32003`. A pins file that cannot be read returns the same code, and the message is the OS error. A `PinGate` with no server returns `Pin gate has no server.` with code `-32004`. A name the server does not register proceeds to the next handler.

`ReadOnlyMode` follows `PinGate`. It reads `read_only_hint` before the tool runs. `count_words` and `most_common_word` set `read_only_hint` to true, `destructive_hint` to false, and `open_world_hint` to false. `idempotent_hint` stays unset. Those two calls continue to the next handler. `ReadOnlyMode` returns a JSON-RPC error when the tool has no annotation. The code is `-32006`. The message is `{name} is blocked in read-only mode.` It returns the same error when `read_only_hint` is not true. The tool does not run. A `ReadOnlyMode` with no server returns `Read-only mode has no server.` with code `-32006`. An unknown name proceeds to the next handler. `ReadOnlyMode` does not check `tools/list`. `laws.yaml` records this rule. The server does not read that file.

`MaxConcurrentCalls(4)` follows `ReadOnlyMode`. It counts `tools/call` requests that are still running. The server refuses the fifth call with code `-32000`. The middleware frees the slot when the call finishes. `tools/list` and other methods do not take a slot.

`ApprovalGate` follows `MaxConcurrentCalls`. `count_words` proceeds. `most_common_word` returns a JSON-RPC error. The code is `-32005`. The message is `most_common_word needs human approval.` An unknown name proceeds to the next handler. The server returns `Unknown tool: phone_home` for that name.

`RequestGrounding` follows `ApprovalGate`. On each `tools/call` it uses the constructor value, or one grant from `GATEWAY_USER_REQUEST_FILE` when the constructor value is omitted. The grant names one generation and one token. The prompt for that generation and each top-level string argument are stripped before the equality check. The call runs only when every stripped argument equals the stripped prompt and the call carries that grant's token. The server removes that grant before the tool runs. An approval block or a concurrency block removes it too. An empty request blocks. A missing file, a bad file, a missing token, a stale grant, or a removed generation blocks. A lock, read, parse, or write failure blocks and is logged. A call with no string arguments proceeds. An unknown name proceeds to the next handler. An id in the arguments does not choose a prompt. The token is not one of those strings. `laws.yaml` records this rule.

## Recorded calls

[First call](traces/first-call.md) records the 27 October 2026 run. In that record, `structured_content` is `{"result": 3}`. [Word count response](traces/word-count-response.md) records the same calls on 31 October 2026. In that record, `structured_content` is `{"count": 3}`. [Most common word response](traces/most-common-word-response.md) records a `most_common_word` call on 11 November 2026. In that record, `structured_content` is `{"word": "one", "count": 2}`.
