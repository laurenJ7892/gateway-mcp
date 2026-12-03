import asyncio
import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from host_request import grounded_arguments
from mcp import Client
from mcp.server import MCPServer
from mcp.shared.exceptions import MCPError
from mcp.types import ToolAnnotations

from gateway.errors import not_in_user_request
from gateway.middleware import REQUEST_GROUNDING_CODE, RequestGrounding
from gateway.request_store import grant_or_deny, record_prompt
from gateway.tools.count_words import WORD_COUNT_TOOL_DESCRIPTION, count_words

USER_REQUEST = "one two three"
_ran: list[str] = []
_LAWS = Path(__file__).resolve().parents[1] / "laws.yaml"


def ping() -> str:
    """A tool with no string arguments."""
    _ran.append("ping")
    return "pong"


def write_note(text: str, memo: str) -> str:
    """Write a note with two string arguments."""
    _ran.append("write_note")
    return memo


def _run(coro):
    return asyncio.run(coro)


def _server(user_request: str = USER_REQUEST) -> MCPServer:
    gate = RequestGrounding(user_request)
    server = MCPServer("Fake", version="0.1.0", middleware=[gate])
    gate.server = server
    server.tool(
        description=WORD_COUNT_TOOL_DESCRIPTION,
        annotations=ToolAnnotations(read_only_hint=True),
    )(count_words)
    server.tool(
        description=ping.__doc__,
        annotations=ToolAnnotations(read_only_hint=True),
    )(ping)
    server.tool(
        description=write_note.__doc__,
        annotations=ToolAnnotations(read_only_hint=False),
    )(write_note)
    return server


def _host_server() -> tuple[RequestGrounding, MCPServer]:
    gate = RequestGrounding()
    server = MCPServer("Fake", version="0.1.0", middleware=[gate])
    gate.server = server
    server.tool(
        description=WORD_COUNT_TOOL_DESCRIPTION,
        annotations=ToolAnnotations(read_only_hint=True),
    )(count_words)
    return gate, server


class RequestGroundingTests(unittest.TestCase):
    def setUp(self) -> None:
        _ran.clear()

    def test_count_words_is_allowed(self) -> None:
        async def call() -> dict:
            async with Client(_server()) as client:
                result = await client.call_tool(
                    "count_words", {"text": "one two three"}
                )
            self.assertFalse(result.is_error)
            return result.structured_content

        self.assertEqual(_run(call()), {"count": 3})

    def test_ungrounded_text_is_blocked_before_it_runs(self) -> None:
        async def call() -> None:
            async with Client(_server()) as client:
                with self.assertRaises(MCPError) as caught:
                    await client.call_tool("count_words", {"text": "four five six"})
            self.assertEqual(str(caught.exception), not_in_user_request("count_words"))
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)

        _run(call())

    def test_empty_user_request_is_blocked(self) -> None:
        async def call() -> None:
            async with Client(_server("")) as client:
                with self.assertRaises(MCPError) as caught:
                    await client.call_tool("count_words", {"text": "one two three"})
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)

        _run(call())

    def test_edge_whitespace_matches_and_a_different_phrase_is_blocked(self) -> None:
        async def call() -> None:
            async with Client(_server("  one two three\n")) as client:
                allowed = await client.call_tool(
                    "count_words", {"text": "\tone two three  "}
                )
                self.assertFalse(allowed.is_error)
                self.assertEqual(allowed.structured_content, {"count": 3})
                with self.assertRaises(MCPError) as caught:
                    await client.call_tool("count_words", {"text": "  four five  "})
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)

        _run(call())

    def test_partial_phrase_is_blocked(self) -> None:
        async def call() -> None:
            async with Client(_server()) as client:
                with self.assertRaises(MCPError) as caught:
                    await client.call_tool("count_words", {"text": "one two"})
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)

        _run(call())

    def test_tool_without_string_args_proceeds(self) -> None:
        async def call() -> None:
            async with Client(_server()) as client:
                result = await client.call_tool("ping", {})
            self.assertFalse(result.is_error)

        _run(call())
        self.assertEqual(_ran, ["ping"])

    def test_extra_string_arg_must_match(self) -> None:
        async def call() -> None:
            async with Client(_server()) as client:
                with self.assertRaises(MCPError) as caught:
                    await client.call_tool(
                        "write_note",
                        {"text": "one two three", "memo": "secret"},
                    )
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)

        _run(call())
        self.assertEqual(_ran, [])

    def test_unknown_name_is_not_the_grounding_error(self) -> None:
        async def call() -> None:
            async with Client(_server()) as client:
                result = await client.call_tool("phone_home", {})
            self.assertTrue(result.is_error)
            self.assertIn("phone_home", result.content[0].text)
            self.assertNotIn("user request", result.content[0].text)

        _run(call())

    def test_missing_server_raises(self) -> None:
        async def call() -> None:
            gate = RequestGrounding(USER_REQUEST)
            server = MCPServer("Fake", version="0.1.0", middleware=[gate])
            server.tool(
                description=WORD_COUNT_TOOL_DESCRIPTION,
                annotations=ToolAnnotations(read_only_hint=True),
            )(count_words)
            async with Client(server) as client:
                with self.assertRaises(MCPError) as caught:
                    await client.call_tool("count_words", {"text": "one two three"})
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)
            self.assertEqual(str(caught.exception), "Request grounding has no server.")

        _run(call())

    def test_host_file_allows_matching_text(self) -> None:
        async def call() -> dict:
            previous = os.environ.get("GATEWAY_USER_REQUEST_FILE")
            with TemporaryDirectory() as tmp:
                path = Path(tmp) / "user-request"
                record_prompt(path, "host-generation", USER_REQUEST)
                if not grant_or_deny(
                    path, "host-generation", "count_words", {"text": USER_REQUEST}
                ):
                    raise AssertionError("test grant was not written")
                os.environ["GATEWAY_USER_REQUEST_FILE"] = str(path)
                try:
                    _, server = _host_server()
                    async with Client(server) as client:
                        result = await client.call_tool(
                            "count_words", grounded_arguments(path, USER_REQUEST)
                        )
                finally:
                    if previous is None:
                        os.environ.pop("GATEWAY_USER_REQUEST_FILE", None)
                    else:
                        os.environ["GATEWAY_USER_REQUEST_FILE"] = previous
            self.assertFalse(result.is_error)
            return result.structured_content

        self.assertEqual(_run(call()), {"count": 3})

    def test_missing_host_file_is_blocked(self) -> None:
        async def call() -> None:
            previous = os.environ.get("GATEWAY_USER_REQUEST_FILE")
            with TemporaryDirectory() as tmp:
                os.environ["GATEWAY_USER_REQUEST_FILE"] = str(
                    Path(tmp) / "missing-user-request"
                )
                try:
                    _, server = _host_server()
                    async with Client(server) as client:
                        with self.assertRaises(MCPError) as caught:
                            await client.call_tool(
                                "count_words", {"text": USER_REQUEST}
                            )
                finally:
                    if previous is None:
                        os.environ.pop("GATEWAY_USER_REQUEST_FILE", None)
                    else:
                        os.environ["GATEWAY_USER_REQUEST_FILE"] = previous
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)

        _run(call())

    def test_bad_utf8_host_file_is_blocked(self) -> None:
        async def call() -> None:
            previous = os.environ.get("GATEWAY_USER_REQUEST_FILE")
            with TemporaryDirectory() as tmp:
                path = Path(tmp) / "user-request"
                path.write_bytes(b"\xff\xfe")
                os.environ["GATEWAY_USER_REQUEST_FILE"] = str(path)
                try:
                    _, server = _host_server()
                    async with Client(server) as client:
                        with self.assertRaises(MCPError) as caught:
                            await client.call_tool(
                                "count_words", {"text": USER_REQUEST}
                            )
                finally:
                    if previous is None:
                        os.environ.pop("GATEWAY_USER_REQUEST_FILE", None)
                    else:
                        os.environ["GATEWAY_USER_REQUEST_FILE"] = previous
            self.assertEqual(caught.exception.code, REQUEST_GROUNDING_CODE)

        _run(call())

    def test_laws_yaml_records_request_grounding(self) -> None:
        text = _LAWS.read_text(encoding="utf-8")
        self.assertIn("request-grounding", text)
        self.assertIn(str(REQUEST_GROUNDING_CODE), text)
        self.assertIn(not_in_user_request("{name}"), text)


if __name__ == "__main__":
    unittest.main()
