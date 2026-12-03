import json
import os
import time
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from gateway.request_store import (
    GRANT_ARGUMENT,
    GRANT_TTL_SECONDS,
    bind_decision,
    canonical_arguments,
    clear_generation,
    consume_grant,
    grant_or_deny,
    mcp_decision,
    record_prompt,
    registered_tool_names,
    request_path,
    submit_prompt,
)


def _args(text: str, **extra: str) -> dict[str, str]:
    values = {"text": text}
    values.update(extra)
    return values


def _with_token(path: Path, arguments: dict[str, str]) -> dict[str, str]:
    store = json.loads(path.read_text(encoding="utf-8"))
    token = store["grants"][-1]["token"]
    return {**arguments, GRANT_ARGUMENT: token}


class RequestStoreTests(unittest.TestCase):
    def test_two_generations_stay_separate(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            record_prompt(path, "gen-b", "four five six")
            self.assertTrue(
                grant_or_deny(path, "gen-a", "count_words", _args("one two three"))
            )
            decision = mcp_decision(
                path,
                {
                    "mcp_server_name": "gateway",
                    "generation_id": "gen-b",
                    "tool_name": "count_words",
                    "tool_input": _args("one two three"),
                },
            )
            self.assertEqual(decision["permission"], "deny")
            self.assertNotIn("one two three", decision["agent_message"])
            granted = _with_token(path, _args("one two three"))
            self.assertTrue(consume_grant(path, "count_words", granted))
            self.assertFalse(consume_grant(path, "count_words", granted))

    def test_clearing_one_generation_leaves_the_other(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            record_prompt(path, "gen-b", "four five six")
            self.assertTrue(
                grant_or_deny(path, "gen-a", "count_words", _args("one two three"))
            )
            clear_generation(path, "gen-b")
            store = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(store["prompts"], {"gen-a": "one two three"})
            self.assertEqual(len(store["grants"]), 1)
            self.assertTrue(
                consume_grant(
                    path, "count_words", _with_token(path, _args("one two three"))
                )
            )

    def test_no_grant_blocks_even_when_a_prompt_matches(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            self.assertFalse(consume_grant(path, "count_words", _args("one two three")))

    def test_argument_id_does_not_select_a_prompt(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            self.assertFalse(
                grant_or_deny(
                    path,
                    "gen-b",
                    "count_words",
                    {"text": "one two three", "generation_id": "gen-a"},
                )
            )

    def test_empty_generation_id_writes_nothing(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            submit_prompt(path, {"generation_id": "", "prompt": "one two three"})
            submit_prompt(path, {"prompt": "one two three"})
            self.assertFalse(path.exists())

    def test_failed_resubmit_clears_that_id_only(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            record_prompt(path, "gen-b", "four five six")
            submit_prompt(path, {"generation_id": "gen-a", "prompt": 4})
            store = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(store["prompts"], {"gen-b": "four five six"})

    def test_one_grant_allows_one_call(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            self.assertTrue(
                grant_or_deny(path, "gen-a", "count_words", _args("one two three"))
            )
            granted = _with_token(path, _args("one two three"))
            self.assertTrue(consume_grant(path, "count_words", granted))
            self.assertFalse(consume_grant(path, "count_words", granted))

    def test_other_generation_cannot_take_an_unused_grant(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            record_prompt(path, "gen-b", "four five six")
            self.assertTrue(
                grant_or_deny(path, "gen-a", "count_words", _args("one two three"))
            )
            decision = mcp_decision(
                path,
                {
                    "mcp_server_name": "gateway",
                    "generation_id": "gen-b",
                    "tool_name": "count_words",
                    "tool_input": json.dumps(_args("one two three")),
                },
            )
            self.assertEqual(decision["permission"], "deny")
            self.assertFalse(
                consume_grant(path, "count_words", {"text": "one two three"})
            )
            stolen = mcp_decision(
                path,
                {
                    "mcp_server_name": "gateway",
                    "generation_id": "gen-b",
                    "tool_name": "count_words",
                    "tool_input": _with_token(path, {"text": "one two three"}),
                },
            )
            self.assertEqual(stolen["permission"], "deny")
            self.assertNotIn("one two three", stolen["agent_message"])
            self.assertTrue(
                consume_grant(
                    path, "count_words", _with_token(path, {"text": "one two three"})
                )
            )

    def test_stale_or_cleared_grant_is_blocked(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            self.assertTrue(
                grant_or_deny(path, "gen-a", "count_words", _args("one two three"))
            )
            store = json.loads(path.read_text(encoding="utf-8"))
            granted = _with_token(path, _args("one two three"))
            store["grants"][0]["issued_at"] = time.time() - GRANT_TTL_SECONDS
            path.write_text(json.dumps(store), encoding="utf-8")
            self.assertFalse(consume_grant(path, "count_words", granted))
            self.assertEqual(json.loads(path.read_text(encoding="utf-8"))["grants"], [])

            record_prompt(path, "gen-a", "one two three")
            self.assertTrue(
                grant_or_deny(path, "gen-a", "count_words", _args("one two three"))
            )
            granted = _with_token(path, _args("one two three"))
            clear_generation(path, "gen-a")
            self.assertFalse(consume_grant(path, "count_words", granted))

    def test_missing_server_name_is_denied_and_another_server_is_allowed(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            missing = mcp_decision(path, {"tool_name": "count_words", "tool_input": {}})
            other = mcp_decision(
                path,
                {
                    "mcp_server_name": "other",
                    "tool_name": "count_words",
                    "tool_input": {"text": "four"},
                },
            )
            self.assertEqual(missing["permission"], "deny")
            self.assertEqual(other, {"permission": "allow"})

    def test_argument_key_order_still_matches(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            prompt = "one two"
            record_prompt(path, "gen-a", prompt)
            self.assertTrue(
                grant_or_deny(
                    path,
                    "gen-a",
                    "count_words",
                    {"memo": prompt, "text": prompt},
                )
            )
            self.assertTrue(
                consume_grant(
                    path,
                    "count_words",
                    _with_token(path, {"text": prompt, "memo": prompt}),
                )
            )
            self.assertEqual(
                canonical_arguments({"memo": prompt, "text": prompt}),
                canonical_arguments({"text": prompt, "memo": prompt}),
            )

    def test_unknown_tool_and_no_string_args_get_no_grant(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            self.assertTrue(
                grant_or_deny(path, "gen-a", "phone_home", {"text": "nope"})
            )
            self.assertTrue(grant_or_deny(path, "gen-a", "count_words", {}))
            store = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(store["grants"], [])

    def test_every_registered_tool_is_grounded(self) -> None:
        names = registered_tool_names()
        self.assertEqual(names, {"count_words", "most_common_word"})
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            for name in names:
                self.assertFalse(grant_or_deny(path, "gen-a", name, {"text": "other"}))
            self.assertTrue(
                grant_or_deny(path, "gen-a", "phone_home", {"text": "other"})
            )

    def test_bind_token_belongs_to_one_generation(self) -> None:
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "user-request"
            record_prompt(path, "gen-a", "one two three")
            record_prompt(path, "gen-b", "four five six")
            decision = bind_decision(
                path,
                {
                    "tool_name": "MCP:count_words",
                    "generation_id": "gen-a",
                    "tool_input": _args("one two three"),
                },
            )
            self.assertEqual(decision["permission"], "allow")
            token = decision["updated_input"][GRANT_ARGUMENT]
            self.assertNotIn("one two three", token)
            allowed = mcp_decision(
                path,
                {
                    "mcp_server_name": "gateway",
                    "generation_id": "gen-a",
                    "tool_name": "count_words",
                    "tool_input": {**_args("one two three"), GRANT_ARGUMENT: token},
                },
            )
            self.assertEqual(allowed, {"permission": "allow"})
            missing = mcp_decision(
                path,
                {
                    "mcp_server_name": "gateway",
                    "generation_id": "gen-a",
                    "tool_name": "count_words",
                    "tool_input": _args("one two three"),
                },
            )
            self.assertEqual(missing["permission"], "deny")
            self.assertFalse(consume_grant(path, "count_words", _args("one two three")))
            self.assertTrue(
                consume_grant(
                    path,
                    "count_words",
                    {**_args("one two three"), GRANT_ARGUMENT: token},
                )
            )

    def test_request_path_uses_the_env_var(self) -> None:
        previous = os.environ.get("GATEWAY_USER_REQUEST_FILE")
        os.environ["GATEWAY_USER_REQUEST_FILE"] = "/tmp/gateway-request-path"
        try:
            self.assertEqual(request_path(), Path("/tmp/gateway-request-path"))
        finally:
            if previous is None:
                os.environ.pop("GATEWAY_USER_REQUEST_FILE", None)
            else:
                os.environ["GATEWAY_USER_REQUEST_FILE"] = previous


if __name__ == "__main__":
    unittest.main()
