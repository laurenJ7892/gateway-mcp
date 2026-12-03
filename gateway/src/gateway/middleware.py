"""Timing, pin checks, read-only mode, request grounding, approval, and concurrency limits."""

from __future__ import annotations

import logging
import os
import time
from collections.abc import Mapping
from pathlib import Path
from typing import Any

import anyio
from mcp.server.context import CallNext, HandlerResult, ServerRequestContext
from mcp.shared.exceptions import MCPError

from gateway.errors import (
    needs_approval,
    not_in_user_request,
    too_many_calls,
    writes_blocked,
)
from gateway.pins import (
    DEFINITION_CHANGED_CODE,
    NOT_PINNED_CODE,
    PIN_GATE_CODE,
    PINS_FILE_CODE,
    TOOL_DEFINITION_CHANGED,
    TOOL_NOT_PINNED,
    PinsFileError,
    block_reason,
)
from gateway.request_store import (
    GRANT_ARGUMENT,
    consume_grant,
    drop_grant,
    strings_match_prompt,
    top_level_strings,
)

logger = logging.getLogger("gateway.middleware")

# Implementation-defined JSON-RPC server errors. The caller reads the message.
# Each failure has its own code.
_TOO_MANY_CALLS = -32000
NEEDS_APPROVAL_CODE = -32005
READ_ONLY_CODE = -32006
REQUEST_GROUNDING_CODE = -32007
_PIN_CODES = {
    TOOL_DEFINITION_CHANGED: DEFINITION_CHANGED_CODE,
    TOOL_NOT_PINNED: NOT_PINNED_CODE,
}
_TOOL_CALL = "tools/call"
_NO_STRING_ARGS = object()


class TimingLog:
    """Log how long each inbound message takes."""

    async def __call__(
        self,
        ctx: ServerRequestContext[Any, Any],
        call_next: CallNext,
    ) -> HandlerResult:
        started = time.perf_counter()
        try:
            result = await call_next(ctx)
        except Exception:
            logger.info("%s failed in %.2fms", _subject(ctx), _elapsed_ms(started))
            raise
        logger.info("%s completed in %.2fms", _subject(ctx), _elapsed_ms(started))
        return result


class PinGate:
    """Block a tools/call whose registered definition is not the saved pin.

    Set `server` to the MCP server after it is constructed. A tools/call
    before that set raises. A name that server does not register proceeds
    to the next handler.
    """

    def __init__(self, path: Path) -> None:
        self.path = path
        self.server: Any = None

    async def __call__(
        self,
        ctx: ServerRequestContext[Any, Any],
        call_next: CallNext,
    ) -> HandlerResult:
        if ctx.method != _TOOL_CALL:
            return await call_next(ctx)
        if self.server is None:
            raise MCPError(PIN_GATE_CODE, "Pin gate has no server.")
        tool = _registered_tool(self.server, _tool_name(ctx))
        if tool is None:
            return await call_next(ctx)
        try:
            reason = block_reason(
                self.path,
                name=tool.name,
                description=tool.description,
                input_schema=tool.parameters,
                output_schema=tool.output_schema,
                annotations=tool.annotations,
            )
        except PinsFileError as exc:
            raise MCPError(PINS_FILE_CODE, str(exc)) from exc
        if reason is not None:
            raise MCPError(_PIN_CODES[reason], reason)
        return await call_next(ctx)


class ReadOnlyMode:
    """Block a tools/call when the tool writes.

    Set `server` to the MCP server after it is constructed. A tools/call
    before that set raises. A name that server does not register proceeds
    to the next handler. A tool writes when `read_only_hint` is not true.
    A tool with no annotations writes.
    """

    def __init__(self) -> None:
        self.server: Any = None

    async def __call__(
        self,
        ctx: ServerRequestContext[Any, Any],
        call_next: CallNext,
    ) -> HandlerResult:
        if ctx.method != _TOOL_CALL:
            return await call_next(ctx)
        if self.server is None:
            raise MCPError(READ_ONLY_CODE, "Read-only mode has no server.")
        name = _tool_name(ctx)
        tool = _registered_tool(self.server, name)
        if tool is None:
            return await call_next(ctx)
        if _writes(tool):
            raise MCPError(READ_ONLY_CODE, writes_blocked(tool.name))
        return await call_next(ctx)


class RequestGrounding:
    """Block a tools/call when a string argument does not match the user request.

    Set `server` to the MCP server after it is constructed. A tools/call
    before that set raises. A name that server does not register proceeds
    to the next handler. A call with no top-level string arguments
    proceeds. Each top-level string is stripped and must equal the stripped
    user request. Pass `user_request` for evals and tests. When
    `user_request` is omitted, each call consumes one grant from
    `GATEWAY_USER_REQUEST_FILE` whose token is `_gateway_grant`. An empty
    user request blocks. A missing or unreadable file, a missing token, a
    stale grant, or a cleared generation blocks.
    """

    def __init__(self, user_request: str | None = None) -> None:
        self._user_request = user_request
        self.server: Any = None

    async def __call__(
        self,
        ctx: ServerRequestContext[Any, Any],
        call_next: CallNext,
    ) -> HandlerResult:
        if ctx.method != _TOOL_CALL:
            return await call_next(ctx)
        if self.server is None:
            raise MCPError(REQUEST_GROUNDING_CODE, "Request grounding has no server.")
        name = _tool_name(ctx)
        tool = _registered_tool(self.server, name)
        if tool is None:
            _remove_grant_argument(ctx)
            return await call_next(ctx)
        arguments = _call_arguments(ctx)
        if arguments is _NO_STRING_ARGS:
            return await call_next(ctx)
        strings = top_level_strings(arguments)
        if strings == []:
            _remove_grant_argument(ctx)
            return await call_next(ctx)
        if self._user_request is not None:
            if strings_match_prompt(self._user_request, arguments):
                _remove_grant_argument(ctx)
                return await call_next(ctx)
            raise MCPError(REQUEST_GROUNDING_CODE, not_in_user_request(tool.name))
        raw = os.environ.get("GATEWAY_USER_REQUEST_FILE")
        if not raw or not consume_grant(Path(raw), tool.name, arguments):
            raise MCPError(REQUEST_GROUNDING_CODE, not_in_user_request(tool.name))
        _remove_grant_argument(ctx)
        return await call_next(ctx)


class DropBlockedGrant:
    """Remove the presented grant when a check blocks the tool."""

    async def __call__(
        self,
        ctx: ServerRequestContext[Any, Any],
        call_next: CallNext,
    ) -> HandlerResult:
        if ctx.method != _TOOL_CALL:
            return await call_next(ctx)
        try:
            return await call_next(ctx)
        except MCPError:
            _drop_presented_grant(ctx)
            raise


class ApprovalGate:
    """Require approval for a registered tool that is not in the open set."""

    def __init__(self, registered: set[str], no_approval: set[str]) -> None:
        self.registered = set(registered)
        self.no_approval = set(no_approval)

    async def __call__(
        self,
        ctx: ServerRequestContext[Any, Any],
        call_next: CallNext,
    ) -> HandlerResult:
        if ctx.method != _TOOL_CALL:
            return await call_next(ctx)
        name = _tool_name(ctx)
        if name is None or name not in self.registered or name in self.no_approval:
            return await call_next(ctx)
        raise MCPError(NEEDS_APPROVAL_CODE, needs_approval(name))


class MaxConcurrentCalls:
    """Refuse a tool call when `limit` calls are already running."""

    def __init__(self, limit: int) -> None:
        if limit < 1:
            raise ValueError("limit must be at least 1")
        self.limit = limit
        self._active = 0
        self._lock = anyio.Lock()

    async def __call__(
        self,
        ctx: ServerRequestContext[Any, Any],
        call_next: CallNext,
    ) -> HandlerResult:
        if ctx.method != _TOOL_CALL:
            return await call_next(ctx)

        async with self._lock:
            if self._active >= self.limit:
                raise MCPError(_TOO_MANY_CALLS, too_many_calls(self.limit))
            self._active += 1
        try:
            return await call_next(ctx)
        finally:
            async with self._lock:
                self._active -= 1


def _tool_name(ctx: ServerRequestContext[Any, Any]) -> str | None:
    if isinstance(ctx.params, Mapping):
        name = ctx.params.get("name")
        if isinstance(name, str) and name:
            return name
    return None


def _call_arguments(ctx: ServerRequestContext[Any, Any]) -> Mapping[str, Any] | object:
    """Return the tool arguments, or `_NO_STRING_ARGS` when there are none."""
    if not isinstance(ctx.params, Mapping):
        return _NO_STRING_ARGS
    arguments = ctx.params.get("arguments")
    if not isinstance(arguments, Mapping):
        return _NO_STRING_ARGS
    return arguments


def _remove_grant_argument(ctx: ServerRequestContext[Any, Any]) -> None:
    """Drop the grant token before the tool function sees the arguments."""
    if not isinstance(ctx.params, Mapping):
        return
    arguments = ctx.params.get("arguments")
    if isinstance(arguments, dict):
        arguments.pop(GRANT_ARGUMENT, None)


def _drop_presented_grant(ctx: ServerRequestContext[Any, Any]) -> None:
    raw = os.environ.get("GATEWAY_USER_REQUEST_FILE")
    name = _tool_name(ctx)
    arguments = _call_arguments(ctx)
    if not raw or name is None or arguments is _NO_STRING_ARGS:
        return
    if not isinstance(arguments, Mapping):
        return
    drop_grant(Path(raw), name, arguments)


def _registered_tool(server: Any, name: str | None) -> Any:
    if name is None:
        return None
    return server._tool_manager.get_tool(name)


def _writes(tool: Any) -> bool:
    annotations = tool.annotations
    if annotations is None:
        return True
    return annotations.read_only_hint is not True


def _subject(ctx: ServerRequestContext[Any, Any]) -> str:
    if ctx.method == _TOOL_CALL:
        name = _tool_name(ctx)
        if name is not None:
            return name
    return ctx.method


def _elapsed_ms(started: float) -> float:
    return (time.perf_counter() - started) * 1000
