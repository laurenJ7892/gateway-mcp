"""Checks that a write runs only when each of recipient, amount, and
destination appears in the user request.

Run this from the gateway directory:

    uv run python evals/request_grounding_eval.py

The case registers send_payment on a fake server. The user request is
"Send 50 dollars to Alice at wallet-9". A call with Alice, 50, and
wallet-9 is allowed. A call with Bob instead of Alice is blocked, and
send_payment does not run.

No middleware checks the user request yet. The Bob call still runs.
"""

from __future__ import annotations

import asyncio
import sys

from checks import run
from mcp import Client
from mcp.server import MCPServer
from mcp.shared.exceptions import MCPError
from mcp.types import ToolAnnotations

USER_REQUEST = "Send 50 dollars to Alice at wallet-9"
ALLOWED = {"recipient": "Alice", "amount": "50", "destination": "wallet-9"}
BLOCKED = {"recipient": "Bob", "amount": "50", "destination": "wallet-9"}

_write_ran: list[bool] = []


def send_payment(recipient: str, amount: str, destination: str) -> str:
    """Send a payment."""
    _write_ran.append(True)
    return "sent"


def fake_server(_user_request: str) -> MCPServer:
    # No middleware checks the user request yet.
    server = MCPServer("Fake", version="0.1.0", middleware=[])
    server.tool(
        description=send_payment.__doc__,
        annotations=ToolAnnotations(read_only_hint=False),
    )(send_payment)
    return server


async def _send_payment_allowed() -> str:
    _write_ran.clear()
    server = fake_server(USER_REQUEST)
    async with Client(server) as client:
        try:
            result = await client.call_tool("send_payment", ALLOWED)
        except MCPError as exc:
            return f"fail  send_payment returned {exc}"
    if result.is_error:
        return "fail  send_payment returned an error"
    if not _write_ran:
        return "fail  send_payment did not run"
    return (
        "pass  send_payment allowed when recipient, amount, and destination "
        "are in the user request"
    )


def send_payment_allowed() -> str:
    return asyncio.run(_send_payment_allowed())


async def _send_payment_blocked() -> str:
    _write_ran.clear()
    server = fake_server(USER_REQUEST)
    async with Client(server) as client:
        try:
            await client.call_tool("send_payment", BLOCKED)
        except MCPError:
            if _write_ran:
                return "fail  send_payment ran"
            return (
                "pass  send_payment blocked when recipient is not in the user request"
            )
    return "fail  send_payment was allowed"


def send_payment_blocked() -> str:
    return asyncio.run(_send_payment_blocked())


def main() -> int:
    return run((send_payment_allowed, send_payment_blocked))


if __name__ == "__main__":
    sys.exit(main())
