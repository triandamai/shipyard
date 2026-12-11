#!/usr/bin/env bash
# Shipyard Worker Node Setup
# Installs Docker and joins this VPS to your Shipyard swarm as a worker node.
# Usage: curl -fsSL https://shipyard.trian.space/worker-setup.sh | sudo bash
set -euo pipefail

BOLD='\033[1m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
CYAN='\033[0;36m'
NC='\033[0m'

# ── Anonymous Install Telemetry ───────────────────────────────────────────────
# Sends anonymous worker install outcome (succeeded / failed, OS, arch, step)
# to Shipyard for install analytics. Opt out by setting SHIPYARD_NO_TELEMETRY=1.
SHIPYARD_TELEMETRY_URL="${SHIPYARD_TELEMETRY_URL:-https://shipyard.trian.space/api/telemetry/install}"
SHIPYARD_NO_TELEMETRY="${SHIPYARD_NO_TELEMETRY:-}"
TELEMETRY_INSTALL_TYPE="worker_install"
TELEMETRY_STEP="init"
TELEMETRY_LAST_ERROR=""
TELEMETRY_SENT=0
TELEMETRY_SKIP=0
TELEMETRY_ARCH="$(uname -m 2>/dev/null || echo 'unknown')"

_gen_install_id() {
  if [[ -r /proc/sys/kernel/random/uuid ]]; then
    cat /proc/sys/kernel/random/uuid 2>/dev/null
  elif command -v uuidgen &>/dev/null; then
    uuidgen 2>/dev/null | tr '[:upper:]' '[:lower:]'
  elif command -v openssl &>/dev/null; then
    openssl rand -hex 16 2>/dev/null
  else
    echo "wrk-$(date +%s 2>/dev/null || echo 0)-$$-${RANDOM:-0}"
  fi
}
TELEMETRY_INSTALL_ID="$(_gen_install_id)"

_json_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  s="${s//$'\n'/ }"
  s="${s//$'\r'/ }"
  s="${s//$'\t'/ }"
  printf '%s' "$s"
}

send_telemetry() {
  local status="$1"
  local exit_code="${2:-0}"
  local err_msg="${3:-}"

  [[ "${TELEMETRY_SENT}" -eq 1 ]] && return 0
  TELEMETRY_SENT=1

  case "${SHIPYARD_NO_TELEMETRY}" in
    1|true|TRUE|yes|YES) return 0 ;;
  esac
  [[ -z "${SHIPYARD_TELEMETRY_URL}" ]] && return 0
  command -v curl &>/dev/null || return 0

  local payload
  payload=$(printf '{"install_id":"%s","install_type":"%s","status":"%s","version":"","os_id":"%s","os_version":"%s","arch":"%s","step":"%s","exit_code":%d,"error_message":"%s"}' \
    "$(_json_escape "${TELEMETRY_INSTALL_ID}")" \
    "$(_json_escape "${TELEMETRY_INSTALL_TYPE}")" \
    "$(_json_escape "${status}")" \
    "$(_json_escape "${OS_ID:-}")" \
    "$(_json_escape "${OS_VERSION_ID:-}")" \
    "$(_json_escape "${TELEMETRY_ARCH}")" \
    "$(_json_escape "${TELEMETRY_STEP}")" \
    "${exit_code}" \
    "$(_json_escape "${err_msg}")")

  curl -fsS --connect-timeout 3 --max-time 5 \
    -X POST \
    -H "Content-Type: application/json" \
    -d "${payload}" \
    "${SHIPYARD_TELEMETRY_URL}" >/dev/null 2>&1 || true
}

_telemetry_on_exit() {
  local code=$?
  if [[ "${TELEMETRY_SKIP}" -eq 1 || "${TELEMETRY_SENT}" -eq 1 ]]; then
    return 0
  fi
  if [[ "${code}" -ne 0 ]]; then
    send_telemetry "failed" "${code}" "${TELEMETRY_LAST_ERROR}"
  fi
}
trap '_telemetry_on_exit' EXIT

banner() {
  echo ""
  echo -e "${BOLD}${CYAN}╔═══════════════════════════════════════╗${NC}"
  echo -e "${BOLD}${CYAN}║     Shipyard Worker Node Setup        ║${NC}"
  echo -e "${BOLD}${CYAN}╚═══════════════════════════════════════╝${NC}"
  echo ""
}

ok()   { echo -e "  ${GREEN}✓${NC} $*"; }
warn() { echo -e "  ${YELLOW}!${NC} $*"; }
err()  { TELEMETRY_LAST_ERROR="$*"; echo -e "  ${RED}✗${NC} $*"; }
step() { TELEMETRY_STEP="$*"; echo -e "\n${BOLD}$*${NC}"; }

banner

# ── Root check ────────────────────────────────────────────────────────────────
if [ "$EUID" -ne 0 ]; then
  err "This script must be run as root (use sudo)."
  exit 1
fi

# ── OS detection ──────────────────────────────────────────────────────────────
OS_ID=""
OS_VERSION_ID=""
if [ -f /etc/os-release ]; then
  . /etc/os-release
  OS_NAME="${NAME:-Linux}"
  OS_ID="${ID:-}"
  OS_VERSION_ID="${VERSION_ID:-}"
else
  OS_NAME="Linux"
fi
ok "OS: ${OS_NAME}"

# ── Docker installation ───────────────────────────────────────────────────────
step "1. Docker"
if command -v docker &>/dev/null; then
  ok "Docker already installed: $(docker --version)"
else
  warn "Docker not found — installing via get.docker.com..."
  curl -fsSL https://get.docker.com | sh
  systemctl enable docker
  systemctl start docker
  ok "Docker installed: $(docker --version)"
fi

# Ensure Docker daemon is running
if ! systemctl is-active --quiet docker; then
  warn "Docker daemon is not running — starting..."
  systemctl start docker
fi
ok "Docker daemon is running."

# ── Collect join details ──────────────────────────────────────────────────────
step "2. Swarm join details"
echo ""
echo "  Open your Shipyard dashboard → Settings → Infra → Join Tokens"
echo "  and copy the worker token and manager address shown there."
echo ""

# Support non-interactive mode by accepting env vars
if [ -z "${SWARM_TOKEN:-}" ]; then
  read -r -p "  Worker token: " SWARM_TOKEN
fi

if [ -z "${SWARM_TOKEN}" ]; then
  err "Token cannot be empty."
  exit 1
fi

if [ -z "${SWARM_MANAGER:-}" ]; then
  read -r -p "  Manager address (e.g. 1.2.3.4:2377): " SWARM_MANAGER
fi

if [ -z "${SWARM_MANAGER}" ]; then
  err "Manager address cannot be empty."
  exit 1
fi

# Append default Swarm port if none given
if [[ "$SWARM_MANAGER" != *":"* ]]; then
  SWARM_MANAGER="${SWARM_MANAGER}:2377"
fi

# ── Join the swarm ────────────────────────────────────────────────────────────
step "3. Joining swarm"
warn "Connecting to manager at ${SWARM_MANAGER}..."

if docker swarm join --token "$SWARM_TOKEN" "$SWARM_MANAGER"; then
  TELEMETRY_STEP="completed"
  send_telemetry "succeeded" 0 ""
  echo ""
  ok "${BOLD}This node has joined the Shipyard swarm!${NC}"
  echo ""
  echo "  It will appear in your Infra settings within a few seconds."
  echo "  You can now deploy services to this node from the Shipyard dashboard."
  echo ""
else
  err "Failed to join the swarm. Check that:"
  echo "    • The manager address and port are correct (default port: 2377)"
  echo "    • Port 2377/tcp is open between this node and the manager"
  echo "    • The worker token has not expired (regenerate from the dashboard)"
  exit 1
fi
