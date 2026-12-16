#!/usr/bin/env bash
# stop removes one generation and its grants. Other generations stay.
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
# shellcheck disable=SC1091
source "$(dirname "$0")/../request-file.sh"
INPUT="$(cat)"
printf '%s' "${INPUT}" | "${GATEWAY_BIN}" clear || \
  printf 'clear-generation: clear failed\n' >&2
printf '%s\n' '{}'
exit 0
