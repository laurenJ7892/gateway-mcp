# 003. Rust server

Status: proposed

Date: 2026-12-09

## Context

[001. Orchestration](001-orchestration.md) keeps this gateway as the MCP server. The server is Python. [server.py](../../src/gateway/server.py) builds an `MCPServer` and calls `mcp.run()`. [pyproject.toml](../../pyproject.toml) depends on `mcp[cli]>=2.3.0`. The [Word counter reference](../../reference.md) says the server uses the 2026-07-28 MCP protocol over stdio. [.cursor/mcp.json](../../../.cursor/mcp.json) starts [.cursor/run-gateway-mcp.sh](../../../.cursor/run-gateway-mcp.sh). That script runs `python -m gateway.server`.

This record chooses the language of that server. The reason is to learn Rust. This repo has no measurement of memory use or of speed.

Stdout carries JSON-RPC messages, so a log line or a traceback there breaks the next message. A Rust panic message on stdout also breaks the next message. This repo configures no handler for the `gateway.middleware` logger or the `gateway.pins` logger. `TimingLog` in [middleware.py](../../src/gateway/middleware.py) calls `logger.info`. `block_reason` in [pins.py](../../src/gateway/pins.py) calls `logger.info`. Logging drops both info lines. [server.py](../../src/gateway/server.py) already writes `GATEWAY_USER_REQUEST_FILE is unset.` to stderr.

The accept command in [pins.py](../../src/gateway/pins.py) runs apart from the server and writes `accepted`, the tool name, and the hash to stdout. The hook in [request_store.py](../../src/gateway/request_store.py) runs apart from the server and writes one JSON decision to stdout.

[evals/tool_description_eval.py](../../evals/tool_description_eval.py) calls `tools/list` and compares each description with its constant. The eval does not record whether an agent chose the tool from that description. [Untrusted tool descriptions](../threat-model/untrusted-tool-descriptions.md) records why that string matters.

## Options

### Keep the Python server

`MCPServer.run()` stays the server. The middleware list in [server.py](../../src/gateway/server.py) stays. The tests and the evals stay on that server.

#### Benefits

`count_words` and `most_common_word` stay the Python functions they are. The messages stay in [errors.py](../../src/gateway/errors.py). The JSON-RPC codes stay in [middleware.py](../../src/gateway/middleware.py) and [pins.py](../../src/gateway/pins.py).

#### Tradeoffs

Python does not teach Rust. `logger.info` on `gateway.middleware` and on `gateway.pins` still has no handler. This option does not reserve stdout for JSON-RPC messages.

#### When this option fits

Choose this option when the reason is no longer to learn Rust.

### Rust with rmcp over stdio

The server is a Rust process. The `rmcp` crate implements `initialize`, `tools/list`, and `tools/call` over stdio. [.cursor/mcp.json](../../../.cursor/mcp.json) still starts [.cursor/run-gateway-mcp.sh](../../../.cursor/run-gateway-mcp.sh).

#### Benefits

[.cursor/run-gateway-mcp.sh](../../../.cursor/run-gateway-mcp.sh) still starts one local process. `rmcp` reads and writes the JSON-RPC messages. This repo writes the tools and the middleware. Logs and panic messages go to stderr.

#### Tradeoffs

Logs and panic messages have to stay off stdout. The Rust server implements `PinGate`, `ReadOnlyMode`, `MaxConcurrentCalls(4)`, `ApprovalGate`, and `RequestGrounding` again. `TimingLog` and the `gateway.pins` hash line move to stderr. Telemetry of how agents call the tools comes after the merge. A check that an agent understood a tool description comes after that telemetry.

#### When this option fits

Choose this option when the server stays on this machine and the MCP library is `rmcp`.

### Rust with rmcp over HTTP

The server is a Rust process. The `rmcp` crate implements `initialize`, `tools/list`, and `tools/call`. The transport is HTTP.

#### Benefits

HTTP carries the JSON-RPC messages, so logs can use stdout. A client on another machine can connect.

#### Tradeoffs

[.cursor/mcp.json](../../../.cursor/mcp.json) names a URL instead of [.cursor/run-gateway-mcp.sh](../../../.cursor/run-gateway-mcp.sh). The server binds a port and checks authentication. This word counter runs only on the machine that starts it. This repo has no remote client.

#### When this option fits

Choose this option when the client runs on another machine.

### JSON-RPC implemented in this repo

The server is a Rust process on stdio. This repo reads and writes each JSON-RPC message.

#### Benefits

The JSON-RPC code lives in this repo. The server has no MCP dependency.

#### Tradeoffs

This repo owns `initialize`, `tools/list`, `tools/call`, and the error envelope. `rmcp` already implements those methods. Code in this repo has to match MCP 2026-07-28 without that crate.

#### When this option fits

Choose this option when `rmcp` cannot host `PinGate`, `ReadOnlyMode`, `MaxConcurrentCalls(4)`, `ApprovalGate`, or `RequestGrounding`.

## Decision

This record chooses a Rust server that uses `rmcp` over stdio. The reason is to learn Rust.

The merge keeps the tools, the result types, and the codes in the [Word counter reference](../../reference.md). The tools are `count_words` and `most_common_word`. The result types are `WordCount` and `MostCommonWord`. The JSON-RPC codes are `-32000` through `-32007`. [errors.py](../../src/gateway/errors.py) builds the messages for `-32000`, `-32005`, `-32006`, and `-32007`. [middleware.py](../../src/gateway/middleware.py) defines those four codes. [pins.py](../../src/gateway/pins.py) defines `-32001`, `-32002`, `-32003`, and `-32004`. The caller reads the JSON-RPC code and the JSON-RPC message. A log line is a separate write to stderr.

Before the first log line:

- stdout carries JSON-RPC messages, including a JSON-RPC error
- stderr carries logs and panic messages
- `TimingLog` writes `completed in` or `failed in` to stderr
- `gateway.pins` writes the old hash and the new hash to stderr
- logs on stderr are not telemetry yet

Revalidate this choice when one of these is true:

- A client on another machine has to call the server. The transport is then HTTP.
- `rmcp` cannot host `PinGate`, `ReadOnlyMode`, `MaxConcurrentCalls(4)`, `ApprovalGate`, or `RequestGrounding`.
- A measurement in this repo shows a limit the Python server fails. No measurement of that kind exists today.
- One language matters more than learning Rust.

## Consequences

This record does not change the Python server, the tests, or the traces. The later merge replaces `python -m gateway.server` in [.cursor/run-gateway-mcp.sh](../../../.cursor/run-gateway-mcp.sh). [.cursor/mcp.json](../../../.cursor/mcp.json) still names that script. The Python package stays until the Rust binary passes the same tests and the same evals.

The choice adds four steps. The merge includes the first two.

1. A Rust server that uses `rmcp` over stdio, with the same tools and the same JSON-RPC codes.
2. JSON-RPC messages on stdout, and logs and panic messages on stderr.
3. Telemetry of how agents call the tools, taken from the stderr logs.
4. A skill or an eval for tool description clarity, after that telemetry. [evals/tool_description_eval.py](../../evals/tool_description_eval.py) stays a comparison of each `tools/list` description with its constant.
