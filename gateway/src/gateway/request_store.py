"""Prompt file keyed by Cursor generation id, and one-time call grants."""

from __future__ import annotations

import fcntl
import json
import os
import secrets
import sys
import tempfile
import time
from collections.abc import Iterator, Mapping
from contextlib import contextmanager
from pathlib import Path
from typing import Any

GRANT_TTL_SECONDS = 60
# The hook adds this argument. It is not part of the user request.
GRANT_ARGUMENT = "_gateway_grant"
DENY_MESSAGE = (
    "The tool call is blocked because an argument does not match the user request."
)
_SERVER_NAME = "gateway"


def canonical_arguments(arguments: Mapping[str, Any]) -> str:
    """Return a stable JSON form of the arguments."""
    return json.dumps(
        arguments,
        sort_keys=True,
        separators=(",", ":"),
        ensure_ascii=False,
    )


def top_level_strings(arguments: Mapping[str, Any]) -> list[str] | None:
    """Return top-level string values.

    Return None when `text` is present and is not a string. Return an empty
    list when the call has no string arguments. The grant token is ignored.
    """
    if "text" in arguments and not isinstance(arguments["text"], str):
        return None
    return [
        value
        for key, value in arguments.items()
        if key != GRANT_ARGUMENT and isinstance(value, str)
    ]


def strings_match_prompt(prompt: str, arguments: Mapping[str, Any]) -> bool:
    """Return whether every stripped string argument equals the stripped prompt."""
    strings = top_level_strings(arguments)
    if not strings:
        return False
    request = prompt.strip()
    if not request:
        return False
    return all(value.strip() == request for value in strings)


def parse_tool_input(tool_input: Any) -> dict[str, Any] | None:
    """Return tool arguments from a JSON string or an object."""
    if isinstance(tool_input, str):
        try:
            tool_input = json.loads(tool_input)
        except json.JSONDecodeError:
            return None
    if not isinstance(tool_input, dict):
        return None
    if any(not isinstance(key, str) for key in tool_input):
        return None
    try:
        parsed = json.loads(canonical_arguments(tool_input))
    except (TypeError, ValueError):
        return None
    if not isinstance(parsed, dict):
        return None
    return parsed


def record_prompt(path: Path, generation_id: str, prompt: str | None) -> None:
    """Replace one generation. An empty id writes nothing. Other ids stay."""
    if not generation_id:
        return
    with _locked(path):
        store = _read_store(path)
        if store is None:
            store = _empty_store()
        _drop_generation(store, generation_id)
        if isinstance(prompt, str):
            store["prompts"][generation_id] = prompt
        _prune(store, time.time())
        _write_store(path, store)


def clear_generation(path: Path, generation_id: str) -> None:
    """Remove one generation and its grants. An empty id changes nothing."""
    if not generation_id:
        return
    with _locked(path):
        store = _read_store(path)
        if store is None:
            return
        _drop_generation(store, generation_id)
        _prune(store, time.time())
        _write_store(path, store)


def grant_or_deny(
    path: Path,
    generation_id: str,
    tool_name: str,
    arguments: Mapping[str, Any],
) -> bool:
    """Write one grant when a registered tool matches. Return False to deny."""
    kind, _token = _issue(path, generation_id, tool_name, arguments)
    return kind != "deny"


def consume_grant(path: Path, tool_name: str, arguments: Mapping[str, Any]) -> bool:
    """Remove one fresh grant with this token. Return False when none matches."""
    return _take_grant(path, tool_name, arguments)


def drop_grant(path: Path, tool_name: str, arguments: Mapping[str, Any]) -> None:
    """Remove the grant for a call that was blocked before the tool ran."""
    consume_grant(path, tool_name, arguments)


def submit_prompt(path: Path, payload: Mapping[str, Any]) -> None:
    """Record the hook prompt under its generation id."""
    generation_id = payload.get("generation_id")
    if not isinstance(generation_id, str):
        return
    prompt = payload.get("prompt")
    record_prompt(path, generation_id, prompt if isinstance(prompt, str) else None)


def mcp_decision(path: Path, payload: Mapping[str, Any]) -> dict[str, str]:
    """Return the beforeMCPExecution permission for this payload."""
    server_name = payload.get("mcp_server_name")
    if not isinstance(server_name, str):
        return _deny()
    if server_name != _SERVER_NAME:
        return {"permission": "allow"}
    tool_name = payload.get("tool_name")
    if not isinstance(tool_name, str):
        return _deny()
    arguments = parse_tool_input(payload.get("tool_input"))
    if arguments is None:
        if tool_name in registered_tool_names():
            return _deny()
        return {"permission": "allow"}
    generation_id = payload.get("generation_id")
    if not isinstance(generation_id, str):
        generation_id = ""
    if _presented_grant(path, generation_id, tool_name, arguments):
        return {"permission": "allow"}
    return _deny()


def bind_decision(path: Path, payload: Mapping[str, Any]) -> dict[str, Any]:
    """Return the preToolUse decision, including a grant token when one is written."""
    server_name = payload.get("mcp_server_name")
    if isinstance(server_name, str) and server_name != _SERVER_NAME:
        return {"permission": "allow"}
    tool_name = payload.get("tool_name")
    if not isinstance(tool_name, str):
        return {"permission": "allow"}
    bare = tool_name.removeprefix("MCP:")
    if bare not in registered_tool_names():
        return {"permission": "allow"}
    arguments = parse_tool_input(payload.get("tool_input"))
    if arguments is None:
        return {"permission": "allow"}
    generation_id = payload.get("generation_id")
    if not isinstance(generation_id, str):
        generation_id = ""
    kind, token = _issue(path, generation_id, bare, arguments)
    if kind != "grant" or token is None:
        return {"permission": "allow"}
    return {"permission": "allow", "updated_input": {GRANT_ARGUMENT: token}}


def clear_prompt(path: Path, payload: Mapping[str, Any]) -> None:
    """Drop the generation named by a stop hook."""
    generation_id = payload.get("generation_id")
    if not isinstance(generation_id, str):
        return
    clear_generation(path, generation_id)


def default_request_path() -> Path:
    """Return the prompt file the live server and the hooks share."""
    return Path.home() / ".cursor" / "agent-trust-gateway" / "user-request"


def request_path() -> Path:
    """Return GATEWAY_USER_REQUEST_FILE when it is set, otherwise the shared default."""
    raw = os.environ.get("GATEWAY_USER_REQUEST_FILE")
    if raw:
        return Path(raw)
    return default_request_path()


def registered_tool_names() -> frozenset[str]:
    """Return the tool names the live server registers."""
    from gateway.server import mcp

    return frozenset(tool.name for tool in mcp._tool_manager.list_tools())


def main(argv: list[str] | None = None) -> int:
    """Run submit, grant, bind, or clear. grant and bind print JSON."""
    args = list(sys.argv[1:] if argv is None else argv)
    if len(args) != 1 or args[0] not in {"submit", "grant", "bind", "clear"}:
        print(
            "usage: python -m gateway.request_store submit|grant|bind|clear",
            file=sys.stderr,
        )
        return 2
    try:
        payload = json.load(sys.stdin)
    except json.JSONDecodeError as exc:
        print(f"request_store: invalid JSON ({type(exc).__name__})", file=sys.stderr)
        return 1
    if not isinstance(payload, dict):
        print("request_store: payload is not an object", file=sys.stderr)
        return 1
    path = request_path()
    command = args[0]
    if command == "submit":
        submit_prompt(path, payload)
        return 0
    if command == "clear":
        clear_prompt(path, payload)
        return 0
    if command == "bind":
        json.dump(bind_decision(path, payload), sys.stdout)
        sys.stdout.write("\n")
        return 0
    json.dump(mcp_decision(path, payload), sys.stdout)
    sys.stdout.write("\n")
    return 0


def _deny() -> dict[str, str]:
    return {
        "permission": "deny",
        "user_message": DENY_MESSAGE,
        "agent_message": DENY_MESSAGE,
    }


def _empty_store() -> dict[str, Any]:
    return {"prompts": {}, "grants": []}


def _drop_generation(store: dict[str, Any], generation_id: str) -> None:
    store["prompts"].pop(generation_id, None)
    store["grants"] = [
        grant
        for grant in store["grants"]
        if not (isinstance(grant, dict) and grant.get("generation_id") == generation_id)
    ]


def _issue(
    path: Path,
    generation_id: str,
    tool_name: str,
    arguments: Mapping[str, Any],
) -> tuple[str, str | None]:
    """Return `grant` and a token, `skip` when no grant is required, or `deny`."""
    if tool_name not in registered_tool_names():
        return ("skip", None)
    user_arguments = _user_arguments(arguments)
    strings = top_level_strings(user_arguments)
    if strings == []:
        return ("skip", None)
    if not generation_id or strings is None:
        return ("deny", None)
    plain = parse_tool_input(user_arguments)
    if plain is None:
        return ("deny", None)
    with _locked(path):
        store = _read_store(path)
        if store is None:
            return ("deny", None)
        now = time.time()
        pruned = _prune(store, now)
        prompt = store["prompts"].get(generation_id)
        if not isinstance(prompt, str) or not strings_match_prompt(prompt, plain):
            if pruned:
                _write_store(path, store)
            return ("deny", None)
        token = secrets.token_urlsafe(32)
        store["grants"].append(
            {
                "generation_id": generation_id,
                "prompt": prompt,
                "tool": tool_name,
                "arguments": plain,
                "issued_at": now,
                "token": token,
            }
        )
        _write_store(path, store)
    return ("grant", token)


def _presented_grant(
    path: Path,
    generation_id: str,
    tool_name: str,
    arguments: Mapping[str, Any],
) -> bool:
    """Return whether this call's token is a live grant for this generation."""
    if tool_name not in registered_tool_names():
        return True
    user_arguments = _user_arguments(arguments)
    strings = top_level_strings(user_arguments)
    if strings == []:
        return True
    if not generation_id or strings is None:
        return False
    plain = parse_tool_input(user_arguments)
    token = arguments.get(GRANT_ARGUMENT)
    if plain is None or not isinstance(token, str) or not token:
        return False
    wanted = canonical_arguments(plain)
    try:
        with _locked(path):
            store = _read_store(path)
            if store is None:
                return False
            now = time.time()
            if _prune(store, now):
                _write_store(path, store)
            return any(
                _grant_matches(
                    store,
                    grant,
                    tool_name,
                    wanted,
                    plain,
                    token,
                    now,
                    generation_id,
                )
                for grant in store["grants"]
            )
    except OSError:
        return False


def _take_grant(
    path: Path,
    tool_name: str,
    arguments: Mapping[str, Any],
) -> bool:
    """Remove one grant with this token. Return False when none matches."""
    plain = parse_tool_input(_user_arguments(arguments))
    if plain is None:
        return False
    token = arguments.get(GRANT_ARGUMENT)
    presented = token if isinstance(token, str) and token else None
    wanted = canonical_arguments(plain)
    try:
        with _locked(path):
            store = _read_store(path)
            if store is None:
                return False
            now = time.time()
            pruned = _prune(store, now)
            if presented is not None:
                for index, grant in enumerate(store["grants"]):
                    if _grant_matches(
                        store, grant, tool_name, wanted, plain, presented, now
                    ):
                        del store["grants"][index]
                        _write_store(path, store)
                        return True
            if pruned:
                _write_store(path, store)
    except OSError:
        return False
    return False


def _user_arguments(arguments: Mapping[str, Any]) -> dict[str, Any]:
    return {key: value for key, value in arguments.items() if key != GRANT_ARGUMENT}


def _prune(store: dict[str, Any], now: float) -> bool:
    kept = [grant for grant in store["grants"] if _grant_live(store, grant, now)]
    if len(kept) == len(store["grants"]):
        return False
    store["grants"] = kept
    return True


def _grant_live(store: dict[str, Any], grant: Any, now: float) -> bool:
    if not isinstance(grant, dict):
        return False
    token = grant.get("token")
    generation_id = grant.get("generation_id")
    prompt = grant.get("prompt")
    issued_at = grant.get("issued_at")
    if not isinstance(token, str) or not token:
        return False
    if not isinstance(generation_id, str) or not generation_id:
        return False
    if not isinstance(prompt, str):
        return False
    if store["prompts"].get(generation_id) != prompt:
        return False
    if not isinstance(issued_at, (int, float)):
        return False
    return now - float(issued_at) < GRANT_TTL_SECONDS


def _grant_matches(
    store: dict[str, Any],
    grant: Any,
    tool_name: str,
    wanted: str,
    arguments: Mapping[str, Any],
    token: str,
    now: float,
    generation_id: str | None = None,
) -> bool:
    if not isinstance(grant, dict) or grant.get("tool") != tool_name:
        return False
    if grant.get("token") != token:
        return False
    if generation_id is not None and grant.get("generation_id") != generation_id:
        return False
    grant_arguments = grant.get("arguments")
    if not isinstance(grant_arguments, dict):
        return False
    try:
        if canonical_arguments(grant_arguments) != wanted:
            return False
    except (TypeError, ValueError):
        return False
    prompt = grant.get("prompt")
    generation_id = grant.get("generation_id")
    if (
        not isinstance(prompt, str)
        or not isinstance(generation_id, str)
        or not generation_id
    ):
        return False
    if store["prompts"].get(generation_id) != prompt:
        return False
    issued_at = grant.get("issued_at")
    if not isinstance(issued_at, (int, float)):
        return False
    if now - float(issued_at) >= GRANT_TTL_SECONDS:
        return False
    return strings_match_prompt(prompt, arguments)


def _read_store(path: Path) -> dict[str, Any] | None:
    if not path.exists():
        return _empty_store()
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError):
        return None
    if not isinstance(data, dict):
        return None
    prompts = data.get("prompts")
    grants = data.get("grants")
    if not isinstance(prompts, dict) or not isinstance(grants, list):
        return None
    if any(not isinstance(key, str) for key in prompts):
        return None
    return {"prompts": dict(prompts), "grants": list(grants)}


def _write_store(path: Path, store: dict[str, Any]) -> None:
    _prepare_dir(path.parent)
    fd, tmp_path = tempfile.mkstemp(
        dir=path.parent, prefix=f"{path.name}.", suffix=".tmp"
    )
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(store, handle, ensure_ascii=False)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(tmp_path, 0o600)
        os.replace(tmp_path, path)
        os.chmod(path, 0o600)
    except Exception:
        try:
            os.unlink(tmp_path)
        except OSError:
            pass
        raise


def _prepare_dir(directory: Path) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(directory, 0o700)
    except OSError:
        return


@contextmanager
def _locked(path: Path) -> Iterator[None]:
    _prepare_dir(path.parent)
    lock_path = Path(f"{path}.lock")
    fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o600)
    try:
        os.chmod(lock_path, 0o600)
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        fcntl.flock(fd, fcntl.LOCK_UN)
        os.close(fd)


if __name__ == "__main__":
    sys.exit(main())
