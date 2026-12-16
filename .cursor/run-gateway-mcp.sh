#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# shellcheck disable=SC1091
source "$(dirname "$0")/request-file.sh"
export PATH="${HOME}/.cargo/bin:${PATH}"
cargo build --release --manifest-path "${ROOT}/gateway/rust/Cargo.toml" >&2
TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/gateway/rust/target}"
exec "${TARGET_DIR}/release/gateway"
