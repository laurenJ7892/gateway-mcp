# Ungrounded text

## Threat

A model can invent a `text` argument that never appeared in the user request. `count_words` and `most_common_word` both take `text`. Without a check against that request, the gateway runs the invented string.

## Measure

`RequestGrounding` checks `tools/call` before the tool runs. It strips the prompt for one generation and each top-level string argument. The call runs only when every stripped argument equals the stripped prompt and the call carries that generation's grant token. An empty user request blocks. A call with no string arguments proceeds. An unknown tool name proceeds. When `user_request` is omitted, each call consumes one grant from `GATEWAY_USER_REQUEST_FILE`. The grant is valid only while that generation's prompt is still stored, the token matches, and the grant is less than 60 seconds old. A call without the token is blocked. [write-user-request.sh](../../../.cursor/hooks/write-user-request.sh) is the `beforeSubmitPrompt` hook. It reads JSON on stdin and stores the `prompt` under `generation_id`. It replaces that id only. It prints `{"continue":true}` when it finishes. If Cursor kills the hook, the hook writes no JSON. Cursor continues the chat. That generation has no prompt. A `tools/call` with a string argument is blocked with `-32007`. [bind-mcp-call.sh](../../../.cursor/hooks/bind-mcp-call.sh) writes the grant and adds its token to the call. [ground-mcp-call.sh](../../../.cursor/hooks/ground-mcp-call.sh) allows the call only when that token belongs to the same generation, and denies the call when it does not. [clear-generation.sh](../../../.cursor/hooks/clear-generation.sh) removes that generation on `stop`. An approval block or a full call slot removes that grant. Start the server with [run-gateway-mcp.sh](../../../.cursor/run-gateway-mcp.sh). [.cursor/mcp.json](../../../.cursor/mcp.json) sets that script as the gateway command.

## Evaluation

Applied. [server.py](../../src/gateway/server.py) places `RequestGrounding` after `ApprovalGate`. [evals/request_grounding_eval.py](../../evals/request_grounding_eval.py) allows `count_words` when `text` equals the user request and blocks `text` that does not equal the request, including when one string contains the other. [tests/test_request_grounding.py](../../tests/test_request_grounding.py) covers an empty request, a partial phrase, the request file, bad UTF-8, and an extra string argument.

## Server change

Add `RequestGrounding` in [middleware.py](../../src/gateway/middleware.py). [server.py](../../src/gateway/server.py) constructs it with no `user_request`. Each call consumes one grant from `GATEWAY_USER_REQUEST_FILE` when the call carries that grant's token. Raise `{name} is blocked: an argument is not in the user request.` with code `-32007` when a string does not match or the token is missing. [laws.yaml](../../laws.yaml) records the rule. The server does not read that file.
