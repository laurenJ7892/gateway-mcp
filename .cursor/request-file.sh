# The server wrapper and the hooks source this file so they share one path.
REQUEST_DIR="${HOME}/.cursor/agent-trust-gateway"
export GATEWAY_USER_REQUEST_FILE="${REQUEST_DIR}/user-request"
mkdir -p "${REQUEST_DIR}"
chmod 700 "${REQUEST_DIR}" || true
if [ -z "${ROOT:-}" ]; then
  ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fi
GATEWAY_BIN="${CARGO_TARGET_DIR:-${ROOT}/gateway/rust/target}/release/gateway"
