# Summary

Each file in this folder names one threat, one measure, one evaluation, and one server change. [template.md](template.md) lists those four headings. This file records the measure, the evaluation, and the commit that adopts the measure. `Commit` is the subject line. `Date` is the commit date, written `YYYY-MM-DD`. `Commit` and `Date` stay empty until that commit exists. An ADR link belongs in the threat file.

## Untrusted tool descriptions

[Untrusted tool descriptions](untrusted-tool-descriptions.md)

Threat: `tools/list` returns the tool description and the argument description. A model can read those strings as instructions.

Measure: Treat the description as a label. A test fails when either string changes.

Evaluation: Applied. The tool description eval calls `tools/list` and compares each listed description with its constant. A failed line names the constant. The `stop` hook does not send the listed string.

Commit:

Date:

## Secrets in config

[Secrets in config](secrets-in-config.md)

Threat: A token in a config file, the process environment, or a log line can leave the process.

Measure: The log line names the tool and the elapsed time. A successful result is a `WordCount`.

Evaluation: Applied for the config file, the environment, and the log line. A rejected argument can still appear in the tool error.

Commit:

Date:

## A tool result that tries to redirect the agent

[A tool result that tries to redirect the agent](tool-result-redirect.md)

Threat: A client that reads `content` as the next instruction can follow a tool result.

Measure: Return a `WordCount`. `content` and `structured_content` do not include `text`.

Evaluation: Applied for the `WordCount` result. [server.rs](../../rust/server/src/server.rs) checks that `content` is the JSON text of `{"count": N}`.

Commit:

Date:

## A tool that could write or delete

[A tool that could write or delete](write-or-delete.md)

Threat: A tool that writes a file or deletes a file changes the machine.

Measure: The server registers `count_words` and `most_common_word`. `tools/list` reports `readOnlyHint` true, `destructiveHint` false, and `openWorldHint` false.

Evaluation: Applied. `ReadOnlyMode` blocks the call before the tool runs when `read_only_hint` is not true. `tools/list` reports `readOnlyHint` true, `destructiveHint` false, and `openWorldHint` false.

Commit:

Date:

## A missing human approval

[A missing human approval](missing-human-approval.md)

Threat: A registered tool that writes, deletes, or sends `text` would run through `tools/call` with no approval step.

Measure: Require approval for every registered tool except `count_words`. An unknown name still ends as `Unknown tool: phone_home`.

Evaluation: Applied. `count_words` runs with no approval. `most_common_word` needs human approval. An unknown name still ends as `Unknown tool: phone_home`.

Commit:

Date:

## Ungrounded text

[Ungrounded text](ungrounded-text.md)

Threat: A model can invent a `text` argument that never appeared in the user request.

Measure: `RequestGrounding` reads the prompt for one `generation_id` from `GATEWAY_USER_REQUEST_FILE`. The call runs only when every stripped string argument equals that prompt and the call carries that grant's token.

Evaluation: Applied. A matching `text` runs. A different `text` is blocked before the tool runs. A call cannot use another generation's prompt.

Commit:

Date:
