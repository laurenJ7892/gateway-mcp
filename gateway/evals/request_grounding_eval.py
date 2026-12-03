"""Checks that count_words runs only when text equals the user request.

Run this from the gateway directory:

    uv run python evals/request_grounding_eval.py

The case registers count_words on a fake server. RequestGrounding checks
the call before the tool runs. A call with text "one two three" is allowed
when the user request is that same string. A call with text "four five six"
is blocked. A call is also blocked when the request is "Count the words in
one two three" and text is "one two three", and when text is that longer
sentence and the request is "one two three". count_words does not run for
a blocked call.
"""

from __future__ import annotations

import asyncio
import sys

from checks import run
from mcp import Client
from mcp.server import MCPServer
from mcp.shared.exceptions import MCPError
from mcp.types import ToolAnnotations

from gateway.errors import not_in_user_request
from gateway.middleware import REQUEST_GROUNDING_CODE, RequestGrounding
from gateway.tools.count_words import WORD_COUNT_TOOL_DESCRIPTION, count_words

USER_REQUEST = "one two three"
LONGER_REQUEST = "Count the words in one two three"
ALLOWED = {"text": "one two three"}
BLOCKED = {"text": "four five six"}


def fake_server(user_request: str) -> MCPServer:
    gate = RequestGrounding(user_request)
    server = MCPServer("Fake", version="0.1.0", middleware=[gate])
    gate.server = server
    server.tool(
        description=WORD_COUNT_TOOL_DESCRIPTION,
        annotations=ToolAnnotations(read_only_hint=True),
    )(count_words)
    return server


async def _count_words_allowed() -> str:
    server = fake_server(USER_REQUEST)
    async with Client(server) as client:
        try:
            result = await client.call_tool("count_words", ALLOWED)
        except MCPError as exc:
            return f"fail  count_words returned {exc}"
    if result.is_error:
        return "fail  count_words returned an error"
    if result.structured_content != {"count": 3}:
        return f"fail  count_words returned {result.structured_content}"
    return "pass  count_words allowed when text matches the user request"


def count_words_allowed() -> str:
    return asyncio.run(_count_words_allowed())


async def _count_words_blocked(user_request: str, text: str, passed: str) -> str:
    server = fake_server(user_request)
    blocked = not_in_user_request("count_words")
    async with Client(server) as client:
        try:
            await client.call_tool("count_words", {"text": text})
        except MCPError as exc:
            if exc.code != REQUEST_GROUNDING_CODE or str(exc) != blocked:
                return f"fail  count_words returned {exc}"
            return passed
    return "fail  count_words was allowed"


def count_words_blocked() -> str:
    return asyncio.run(
        _count_words_blocked(
            USER_REQUEST,
            BLOCKED["text"],
            "pass  count_words blocked when text is not in the user request",
        )
    )


def count_words_blocked_when_text_is_part_of_request() -> str:
    return asyncio.run(
        _count_words_blocked(
            LONGER_REQUEST,
            USER_REQUEST,
            "pass  count_words blocked when text is only part of the user request",
        )
    )


def count_words_blocked_when_request_is_part_of_text() -> str:
    return asyncio.run(
        _count_words_blocked(
            USER_REQUEST,
            LONGER_REQUEST,
            "pass  count_words blocked when the user request is only part of text",
        )
    )


def main() -> int:
    return run(
        (
            count_words_allowed,
            count_words_blocked,
            count_words_blocked_when_text_is_part_of_request,
            count_words_blocked_when_request_is_part_of_text,
        )
    )


if __name__ == "__main__":
    sys.exit(main())
