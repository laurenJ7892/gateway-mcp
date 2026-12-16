#!/usr/bin/env bash
# beforeSubmitPrompt records the prompt under its generation id.
# The hook prints {"continue":true} and exits 0. A failed write leaves that id unset.
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
# shellcheck disable=SC1091
source "$(dirname "$0")/../request-file.sh"

INPUT="$(cat)"
printf '%s' "${INPUT}" | "${GATEWAY_BIN}" submit || \
  printf 'write-user-request: submit failed\n' >&2
printf '%s\n' '{"continue":true}'
exit 0
