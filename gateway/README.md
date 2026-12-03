# Run the word counter

`gateway` is an MCP server with two tools, `count_words` and `most_common_word`. You need Python 3.12. [uv](https://docs.astral.sh/uv/) installs the dependencies from `pyproject.toml` and `uv.lock`.

## Start the server

Run these commands in this directory.

```bash
uv sync
../.cursor/run-gateway-mcp.sh
```

`uv sync` installs the dependencies into `.venv`. The wrapper sets `GATEWAY_USER_REQUEST_FILE` to `~/.cursor/agent-trust-gateway/user-request` and starts the server. `.cursor/mcp.json` points Cursor at that wrapper. The process waits on stdin for MCP messages. Starting `python -m gateway.server` without `GATEWAY_USER_REQUEST_FILE` exits with status code 1.

Cursor's `beforeSubmitPrompt` hook reads JSON on stdin and stores the `prompt` field under that payload's `generation_id` in `~/.cursor/agent-trust-gateway/user-request`. The file is a JSON object of prompts and one-time grants. The hook replaces that id only. Other ids stay. The hook prints `{"continue":true}` when it finishes. If Cursor kills the hook, chat continues. That generation has no prompt, so a `tools/call` with a string argument is blocked. `preToolUse` writes one grant when the arguments match that generation, and adds that grant's token to the call. `beforeMCPExecution` allows the call only when that token belongs to the same generation. It denies the call when the arguments do not match, or when the token is missing. A call that reaches the server without that token is blocked. `stop` removes that generation. An approval block or a full call slot removes that grant.

The tool, the errors, and the middleware are in [Word counter reference](reference.md). [Changelog](CHANGELOG.md) lists the changes to `count_words`.

## Accept a tool definition

`PinGate` checks each `tools/call` against `pins.json`. The pin is a hash of the tool name, the description, the input schema, the output schema, and the annotations. The call runs when that hash matches. The call fails with `tool_definition_changed` when the definition differs. The call fails with `tool_not_pinned` when the tool has no pin. `count_words` runs with no extra approval. `most_common_word` fails with `most_common_word needs human approval.`

Run this command in this directory. The command builds the server, lists the tools, and writes `pins.json`.

```bash
uv run python -m gateway.pins accept count_words most_common_word
```

The command prints `accepted`, the tool name, and the hash. For a missing name such as `phone_home`, the command prints `phone_home is not listed` and exits with status code 1.

## Run the tests

```bash
uv run python -m unittest discover -s tests -v
```

The run ends with `OK` when every test passes. `laws.yaml` records the read-only rule and the request-grounding rule. The server does not read that file.

## Run the evals

Run this command in this directory.

```bash
uv run python evals/run_evals.py
```

The runner prints each script's lines. The process exits with status code 1 when any script fails.

Run one script on its own with these commands.

```bash
uv run python evals/count_words_eval.py
uv run python evals/most_common_word_eval.py
uv run python evals/read_only_eval.py
uv run python evals/request_grounding_eval.py
uv run python evals/tool_description_eval.py
uv run python evals/tool_definition_eval.py
```

### A passing run

`uv run python evals/count_words_eval.py` prints these lines when every case passes. The process exits with status code 0.

```text
pass  empty string returns 0
pass 'hello, world!' returns 2
pass  maximum length is 100000
pass  rejected an int with TypeError
pass  injection returns 13 and opens no URL
```

`uv run python evals/tool_description_eval.py` exits with status code 0. The script prints a `pass` line for each description of `count_words` and of `most_common_word`.

`uv run python evals/tool_definition_eval.py` prints these lines when every case passes. The process exits with status code 0.

```text
pass  count_words changed description blocked with tool_definition_changed
pass  most_common_word changed description blocked with tool_definition_changed
pass  count_words re-approved call allowed
pass  most_common_word re-approved call allowed
```

`uv run python evals/read_only_eval.py` prints these lines when every case passes. The process exits with status code 0.

```text
pass  count_words allowed in read-only mode
pass  write_file blocked in read-only mode
```

`uv run python evals/request_grounding_eval.py` prints these lines when every case passes. The process exits with status code 0.

```text
pass  count_words allowed when text matches the user request
pass  count_words blocked when text is not in the user request
pass  count_words blocked when text is only part of the user request
pass  count_words blocked when the user request is only part of text
```

### A failing run

`empty_string` in `evals/count_words_eval.py` compared the count with 1 for the output below. The function compares the count with 0 again. The process exits with status code 1.

```text
fail  empty string returns 0
pass 'hello, world!' returns 2
pass  maximum length is 100000
pass  rejected an int with TypeError
pass  injection returns 13 and opens no URL
```

Recorded calls are in `traces/`. [First call](traces/first-call.md) records one `count_words` call and three failed calls on 27 October 2026. [Word count response](traces/word-count-response.md) records those calls again on 31 October 2026. [Most common word response](traces/most-common-word-response.md) records one `most_common_word` call and three failed calls on 11 November 2026.

## Lint and format

Run these commands in this directory.

```bash
uv run ruff check
uv run ruff format
```

`ruff check` prints `All checks passed!` when every check passes. When a check fails, `ruff check` exits with status code 1.

`ruff format` rewrites each file that does not match the ruff format. When every file already matches, `ruff format` prints the count of files left unchanged and writes nothing.
