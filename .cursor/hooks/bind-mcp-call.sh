#!/usr/bin/env bash
# preToolUse writes one grant and adds its token to the call.
# A crash exits non-zero. hooks.json sets failClosed so the tool does not run.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
# shellcheck disable=SC1091
source "$(dirname "$0")/../request-file.sh"
INPUT="$(cat)"
printf '%s' "${INPUT}" | "${GATEWAY_BIN}" bind
