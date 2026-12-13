# Secrets in config

## Threat

A token in a config file, the process environment, or a log line can leave the process. This server has no config file. `count_words` reads no environment variable. `TimingLog` in [server.rs](../../rust/server/src/server.rs) writes one line to stderr. The line names the tool and the elapsed milliseconds. The client can still send a secret in `text`.

## Measure

The log line names the tool and the elapsed time. A successful result is a `WordCount`. [001. Orchestration](../adr/001-orchestration.md) records that the orchestrator sends `text` on the call. A secret in `text` is part of that call.

## Evaluation

Applied for the config file, the environment, and the log line. The tool error for a bad `text` does not include the argument value. When `text` is an integer, [server.rs](../../rust/server/src/server.rs) returns `Error executing tool count_words: text must be a string`. The timing line names the tool and the elapsed time. It does not include the argument text.

## Server change

Call `tools/call` with `sk-test-secret` in the arguments. The timing line in [server.rs](../../rust/server/src/server.rs) names the tool and the elapsed time. The line contains no `sk-test-secret`.
