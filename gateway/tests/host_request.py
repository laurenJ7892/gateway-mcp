"""Temporary request file for GATEWAY_USER_REQUEST_FILE in live-server tests."""

from __future__ import annotations

import json
import os
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory

from gateway.request_store import GRANT_ARGUMENT, grant_or_deny, record_prompt

_GENERATION = "test-generation"


@contextmanager
def grounded_request(text: str, tool: str = "count_words") -> Iterator[Path]:
    """Point GATEWAY_USER_REQUEST_FILE at a prompt and one grant for `tool`."""
    previous = os.environ.get("GATEWAY_USER_REQUEST_FILE")
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "user-request"
        record_prompt(path, _GENERATION, text)
        if not grant_or_deny(path, _GENERATION, tool, {"text": text}):
            raise RuntimeError("test grant was not written")
        os.environ["GATEWAY_USER_REQUEST_FILE"] = str(path)
        try:
            yield path
        finally:
            if previous is None:
                os.environ.pop("GATEWAY_USER_REQUEST_FILE", None)
            else:
                os.environ["GATEWAY_USER_REQUEST_FILE"] = previous


def grounded_arguments(path: Path, text: str) -> dict[str, str]:
    """Return the tool arguments, including the grant token written for `path`."""
    store = json.loads(path.read_text(encoding="utf-8"))
    token = store["grants"][-1]["token"]
    if not isinstance(token, str) or not token:
        raise RuntimeError("test grant has no token")
    return {"text": text, GRANT_ARGUMENT: token}
