#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  Shipyard — Worker Node Setup
#
#  Sets up Docker on a fresh VPS and joins it to an existing Shipyard swarm.
#  Optionally configures registry credentials so the worker can pull private
#  images without extra steps.
#
#  Usage:
#    Interactive (recommended):
#      curl -fsSL https://<your-shipyard>/worker-setup.sh | sudo bash
#
#    Non-interactive (CI / automation):
#      sudo bash worker-setup.sh \
#        --token  SWMTKN-1-abc...xyz \
#        --manager 192.168.1.10:2377 \
#        [--advertise-addr 192.168.1.11] \
#        [--tailscale] [--tailscale-auth-key tskey-auth-...]
#
#  Required firewall ports between manager & worker nodes:
#    - 2377/tcp          Swarm cluster management
#    - 7946/tcp & udp    Container network discovery (gossip)
#    - 4789/udp          Overlay network traffic (VXLAN)
# ─────────────────────────────────────────────────────────────────────────────
set -euo pipefail

# ── Colors ────────────────────────────────────────────────────────────────────
RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[1;33m'
BLUE='\033[0;34m'; CYAN='\033[0;36m'; BOLD='\033[1m'; DIM='\033[2m'; RESET='\033[0m'

# ── Anonymous Install Telemetry ───────────────────────────────────────────────
# Sends anonymous worker install outcome (succeeded / failed, OS, arch, step)
# to Shipyard for install analytics. Opt out by setting SHIPYARD_NO_TELEMETRY=1.
SHIPYARD_TELEMETRY_URL="${SHIPYARD_TELEMETRY_URL:-https://trian.space/api/shipyard/metrics}"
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

ok()   { echo -e "  ${GREEN}✔${RESET}  $*"; }
warn() { echo -e "  ${YELLOW}!${RESET}  $*"; }
err()  { TELEMETRY_LAST_ERROR="$*"; echo -e "  ${RED}✖${RESET}  $*" >&2; exit 1; }
info() { echo -e "  ${CYAN}›${RESET}  $*"; }
step() { TELEMETRY_STEP="$*"; echo -e "\n${BOLD}${BLUE}── $* ──${RESET}\n"; }
dim()  { echo -e "  ${DIM}$*${RESET}"; }

# ── Read from /dev/tty so it works when piped via curl | bash ────────────────
ask() {
    local prompt="$1"
    local var_name="$2"
    local default_val="${3:-}"
    local secret="${4:-no}"

    eval "local cur=\${${var_name}:-}"
    if [[ -n "$cur" ]]; then return 0; fi

    local val=""
    local tty="/dev/tty"
    [[ ! -c "$tty" ]] && tty="/dev/stdin"

    if [[ "$secret" == "yes" ]]; then
        read -rsp "  ${YELLOW}?${RESET}  ${prompt} " val < "$tty"
        echo ""
    else
        read -rp "  ${YELLOW}?${RESET}  ${prompt} " val < "$tty"
    fi

    val="${val:-$default_val}"
    eval "${var_name}=\${val}"
}

yn() {
    local prompt="$1"
    local var_name="$2"
    local default="${3:-n}"
    ask "${prompt} [y/N]:" "$var_name" "$default"
    eval "local v=\${${var_name}:-n}"
    [[ "${v,,}" == "y" || "${v,,}" == "yes" ]]
}

# ── Argument parsing ──────────────────────────────────────────────────────────
SWARM_TOKEN=""
MANAGER_ADDR=""
ADVERTISE_ADDR=""
USE_TAILSCALE="${USE_TAILSCALE:-}"
TAILSCALE_AUTH_KEY="${TAILSCALE_AUTH_KEY:-}"
TAILSCALE_IP=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --token)              SWARM_TOKEN="$2"; shift 2 ;;
        --manager)            MANAGER_ADDR="$2"; shift 2 ;;
        --advertise-addr)     ADVERTISE_ADDR="$2"; shift 2 ;;
        --tailscale)          USE_TAILSCALE="y"; shift ;;
        --tailscale-auth-key) USE_TAILSCALE="y"; TAILSCALE_AUTH_KEY="$2"; shift 2 ;;
        --help|-h)
            echo "Usage: $0 [--token SWMTKN-...] [--manager HOST:2377] [--advertise-addr IP] [--tailscale] [--tailscale-auth-key KEY]"
            echo ""
            echo "Options:"
            echo "  --tailscale               Install/connect Tailscale VPN and advertise this worker's Tailscale IP"
            echo "  --tailscale-auth-key KEY  Non-interactive Tailscale auth key (implies --tailscale)"
            echo ""
            echo "Required firewall ports between Swarm nodes (not needed publicly when using --tailscale):"
            echo "  2377/tcp (management), 7946/tcp+udp (gossip), 4789/udp (overlay VXLAN)"
            TELEMETRY_SKIP=1
            exit 0 ;;
        *) err "Unknown argument: $1" ;;
    esac
done

# ── Banner ────────────────────────────────────────────────────────────────────
echo ""
echo -e "${BOLD}  ┌──────────────────────────────────────────────────┐${RESET}"
echo -e "${BOLD}  │  ⚓  Shipyard — Worker Node Setup                 │${RESET}"
echo -e "${BOLD}  └──────────────────────────────────────────────────┘${RESET}"
dim "Swarm ports required between nodes: 2377/tcp, 7946/tcp+udp, 4789/udp"
echo ""
dim "This script installs Docker, configures registry credentials,"
dim "and joins this machine to your Shipyard swarm as a worker node."
echo ""

# ── Root check ────────────────────────────────────────────────────────────────
if [[ $EUID -ne 0 ]]; then
    err "Please run as root:  sudo bash $0"
fi

# ── Detect OS ─────────────────────────────────────────────────────────────────
OS_ID=""
OS_VERSION_ID=""
if [[ -f /etc/os-release ]]; then
    # shellcheck source=/dev/null
    source /etc/os-release
    OS_ID="${ID:-}"
    OS_VERSION_ID="${VERSION_ID:-}"
fi

install_pkg() {
    case "${OS_ID}" in
        ubuntu|debian|linuxmint|pop)
            apt-get install -y -q "$@" ;;
        centos|rhel|rocky|almalinux|ol)
            dnf install -y "$@" 2>/dev/null || yum install -y "$@" ;;
        fedora)
            dnf install -y "$@" ;;
        arch|manjaro)
            pacman -Sy --noconfirm "$@" ;;
        *)
            warn "Unknown OS — trying apt-get"
            apt-get install -y -q "$@" ;;
    esac
}

# ─────────────────────────────────────────────────────────────────────────────
step "Step 1 — Docker"

if command -v docker &>/dev/null; then
    DOCKER_VER=$(docker --version 2>/dev/null | grep -oP '\d+\.\d+' | head -1 || echo "?")
    ok "Docker ${DOCKER_VER} already installed"
else
    info "Docker not found — installing via get.docker.com..."
    install_pkg curl ca-certificates >/dev/null 2>&1 || true
    curl -fsSL https://get.docker.com | sh >/dev/null 2>&1
    systemctl enable --now docker >/dev/null 2>&1 || true
    ok "Docker installed"
fi

# Ensure current user's socket is accessible (needed if not root at runtime)
if ! docker info &>/dev/null; then
    err "Docker daemon is not running. Start it with: systemctl start docker"
fi
ok "Docker daemon is reachable"

# ─────────────────────────────────────────────────────────────────────────────
step "Step 2 — Tailscale VPN (Optional)"

dim "Recommended when manager and worker are on different clouds or behind NAT."
dim "Tailscale encrypts Swarm traffic and avoids exposing ports 2377/7946/4789 publicly."
echo ""

if yn "Use Tailscale VPN for Swarm networking?" USE_TAILSCALE "n"; then
    if command -v tailscale &>/dev/null; then
        ok "Tailscale already installed"
    else
        info "Installing Tailscale..."
        install_pkg curl ca-certificates >/dev/null 2>&1 || true
        curl -fsSL https://tailscale.com/install.sh | sh
        ok "Tailscale installed"
    fi

    systemctl enable --now tailscaled >/dev/null 2>&1 || true

    TAILSCALE_IP=$(tailscale ip -4 2>/dev/null | head -1 || true)
    if [[ -z "$TAILSCALE_IP" ]]; then
        if [[ -n "$TAILSCALE_AUTH_KEY" ]]; then
            info "Connecting to Tailscale using auth key..."
            tailscale up --auth-key="$TAILSCALE_AUTH_KEY"
        else
            info "Please log in to Tailscale using the authentication URL shown below..."
            tailscale up
        fi
        TAILSCALE_IP=$(tailscale ip -4 2>/dev/null | head -1 || true)
    fi

    if [[ -z "$TAILSCALE_IP" ]]; then
        err "Tailscale is not connected (could not determine Tailscale IPv4). Run 'sudo tailscale up' and retry."
    fi

    if command -v ufw &>/dev/null && ufw status 2>/dev/null | grep -qi "Status: active"; then
        ufw allow in on tailscale0 >/dev/null 2>&1 || true
    fi
    if command -v iptables &>/dev/null; then
        iptables -C INPUT -i tailscale0 -j ACCEPT >/dev/null 2>&1 || iptables -I INPUT -i tailscale0 -j ACCEPT >/dev/null 2>&1 || true
    fi
    if command -v firewall-cmd &>/dev/null && firewall-cmd --state >/dev/null 2>&1; then
        firewall-cmd --zone=trusted --add-interface=tailscale0 --permanent >/dev/null 2>&1 || true
        firewall-cmd --reload >/dev/null 2>&1 || true
    fi
    if command -v systemctl &>/dev/null; then
        mkdir -p /etc/systemd/system/docker.service.d
        cat > /etc/systemd/system/docker.service.d/tailscale-after.conf <<'DROPIN'
[Unit]
After=tailscaled.service
Wants=tailscaled.service
DROPIN
        systemctl daemon-reload >/dev/null 2>&1 || true
    fi

    ok "Tailscale connected: ${TAILSCALE_IP}"
    if [[ -z "$ADVERTISE_ADDR" ]]; then
        ADVERTISE_ADDR="$TAILSCALE_IP"
    fi
fi

# ─────────────────────────────────────────────────────────────────────────────
step "Step 3 — Swarm Connection Details"

dim "You can find these on your Shipyard dashboard:"
dim "Settings › Infrastructure › Join Tokens"
echo ""

if [[ -n "$TAILSCALE_IP" ]]; then
    ask "Manager Tailscale address (e.g. 100.x.y.z:2377):" MANAGER_ADDR
else
    ask "Manager address (e.g. 192.168.1.10:2377):" MANAGER_ADDR
fi
[[ -z "$MANAGER_ADDR" ]] && err "Manager address is required"

ask "Worker join token (SWMTKN-1-...):" SWARM_TOKEN
[[ -z "$SWARM_TOKEN" ]] && err "Join token is required"

# ─────────────────────────────────────────────────────────────────────────────
step "Step 4 — Registry Credentials"

dim "Workers pull images directly from registries. Configure credentials"
dim "here so private images work without extra steps after joining."
echo ""

# ── Docker Hub ────────────────────────────────────────────────────────────────
DO_DOCKERHUB=""
if yn "Configure Docker Hub (docker.io)?" DO_DOCKERHUB; then
    ask "Docker Hub username:" DH_USER
    ask "Docker Hub password / access token:" DH_PASS "yes"
    if echo "$DH_PASS" | docker login registry-1.docker.io -u "$DH_USER" --password-stdin 2>/dev/null; then
        ok "Logged in to Docker Hub"
    else
        warn "Docker Hub login failed — skipping (you can retry later with: docker login)"
    fi
fi

# ── GitHub Container Registry ─────────────────────────────────────────────────
DO_GHCR=""
if yn "Configure GitHub Container Registry (ghcr.io)?" DO_GHCR; then
    dim "  Use a GitHub Personal Access Token (PAT) with 'read:packages' scope."
    dim "  Create one at: github.com/settings/tokens"
    echo ""
    ask "GitHub username:" GH_USER
    ask "GitHub PAT (ghp_...):" GH_TOKEN "yes"
    if echo "$GH_TOKEN" | docker login ghcr.io -u "$GH_USER" --password-stdin 2>/dev/null; then
        ok "Logged in to ghcr.io"
    else
        warn "ghcr.io login failed — skipping (you can retry later with: docker login ghcr.io)"
    fi
fi

# ── Custom Registry ───────────────────────────────────────────────────────────
DO_CUSTOM=""
if yn "Configure a custom/self-hosted registry?" DO_CUSTOM; then
    ask "Registry URL (e.g. registry.example.com):" CUSTOM_REG_URL
    ask "Username:" CUSTOM_REG_USER
    ask "Password / token:" CUSTOM_REG_PASS "yes"
    if echo "$CUSTOM_REG_PASS" | docker login "$CUSTOM_REG_URL" -u "$CUSTOM_REG_USER" --password-stdin 2>/dev/null; then
        ok "Logged in to $CUSTOM_REG_URL"
    else
        warn "Login to $CUSTOM_REG_URL failed — skipping"
    fi
fi

# ─────────────────────────────────────────────────────────────────────────────
step "Step 5 — Joining the Swarm"

# Leave existing swarm if any
SWARM_STATE=$(docker info --format '{{.Swarm.LocalNodeState}}' 2>/dev/null || echo "inactive")
if [[ "$SWARM_STATE" == "active" ]]; then
    warn "This node is already in a swarm — leaving first..."
    docker swarm leave --force >/dev/null 2>&1
    ok "Left previous swarm"
fi

if [[ -z "$ADVERTISE_ADDR" && -t 0 ]]; then
    ask "Advertise IP for this worker (optional; press Enter for auto-detect):" ADVERTISE_ADDR ""
fi

JOIN_ARGS=(--token "$SWARM_TOKEN")
if [[ -n "$ADVERTISE_ADDR" ]]; then
    JOIN_ARGS+=(--advertise-addr "$ADVERTISE_ADDR" --data-path-addr "$ADVERTISE_ADDR")
    info "Using --advertise-addr ${ADVERTISE_ADDR} --data-path-addr ${ADVERTISE_ADDR}"
fi

if [[ "$MANAGER_ADDR" == *:* ]]; then
    MANAGER_HOST="${MANAGER_ADDR%:*}"
    MANAGER_PORT="${MANAGER_ADDR##*:}"
else
    MANAGER_HOST="$MANAGER_ADDR"
    MANAGER_PORT="2377"
fi

_probe_tcp() {
    local host="$1" port="$2"
    if command -v timeout &>/dev/null; then
        timeout 5 bash -c "exec 3<>/dev/tcp/${host}/${port}" >/dev/null 2>&1
    elif command -v nc &>/dev/null; then
        nc -z -w 5 "$host" "$port" >/dev/null 2>&1
    else
        return 0
    fi
}

if [[ -n "$TAILSCALE_IP" ]]; then
    if [[ ! "$MANAGER_HOST" =~ ^100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\. && ! "$MANAGER_HOST" =~ \.ts\.net$ ]]; then
        warn "Manager host '${MANAGER_HOST}' does not look like a Tailscale IP (100.64.0.0/10) or .ts.net hostname."
        warn "Ensure you pass the manager's Tailscale IP so overlay gossip/VXLAN stay on the mesh."
    fi
    if command -v tailscale &>/dev/null; then
        info "Verifying Tailscale peer connectivity to ${MANAGER_HOST}..."
        if tailscale ping --timeout=5s -c 1 "$MANAGER_HOST" >/dev/null 2>&1; then
            ok "Tailscale peer ${MANAGER_HOST} is reachable"
        else
            err "Cannot reach manager '${MANAGER_HOST}' over Tailscale.
      • Verify both nodes are logged into the same tailnet ('tailscale status')
      • Verify Tailscale ACLs allow traffic between manager and worker
      • Verify the manager address is its Tailscale IP (run 'tailscale ip -4' on manager)"
        fi
    fi
fi

info "Checking Swarm TCP port ${MANAGER_HOST}:${MANAGER_PORT} (management)..."
if _probe_tcp "$MANAGER_HOST" "$MANAGER_PORT"; then
    ok "Manager TCP ${MANAGER_PORT} reachable"
else
    err "Cannot reach ${MANAGER_HOST}:${MANAGER_PORT} (Swarm management port).
      • Verify port ${MANAGER_PORT}/tcp is open between worker and manager
      • If using Tailscale, confirm the manager's Swarm listens on its Tailscale IP"
fi

info "Checking Swarm TCP port ${MANAGER_HOST}:7946 (overlay DNS/gossip)..."
if _probe_tcp "$MANAGER_HOST" 7946; then
    ok "Manager TCP 7946 (overlay DNS/gossip) reachable"
else
    err "Cannot reach ${MANAGER_HOST}:7946 (Swarm overlay DNS/gossip port).
      • Blocked port 7946 breaks cross-node DNS between worker containers and manager services
      • Open 7946/tcp+udp and 4789/udp between nodes (or allow tailscale0 on both nodes)"
fi

info "Connecting to manager at ${MANAGER_ADDR}..."
if docker swarm join "${JOIN_ARGS[@]}" "$MANAGER_ADDR"; then
    ok "Joined swarm successfully"
else
    err "Failed to join swarm. Check that:
      • The manager address is reachable from this node
      • Ports 2377/tcp (management), 7946/tcp+udp (gossip), 4789/udp (overlay VXLAN) are open between nodes
      • Multi-homed or IPv6 VPS hosts specify --advertise-addr <public-or-private-IP>
      • The join token is correct and has not expired"
fi

# ─────────────────────────────────────────────────────────────────────────────
step "Step 6 — Verification"

sleep 3
NODE_ID=$(docker info --format '{{.Swarm.NodeID}}' 2>/dev/null || echo "")
NODE_ADDR=$(docker info --format '{{.Swarm.NodeAddr}}' 2>/dev/null || echo "")
REMOTE_MGRS=$(docker info --format '{{range .Swarm.RemoteManagers}}{{.Addr}} {{end}}' 2>/dev/null || echo "")

if [[ -n "$NODE_ID" ]]; then
    ok "Node ID         : ${NODE_ID}"
    ok "Node addr       : ${NODE_ADDR}"
    ok "Remote managers : ${REMOTE_MGRS}"
    ok "Status          : active worker"
else
    warn "Could not read node info — run 'docker info' to verify"
fi

if [[ -n "$TAILSCALE_IP" ]]; then
    if [[ -n "$NODE_ADDR" && "$NODE_ADDR" != "$TAILSCALE_IP" ]]; then
        warn "Worker NodeAddr (${NODE_ADDR}) does not match Tailscale IP (${TAILSCALE_IP})."
    fi
    for mgr_entry in $REMOTE_MGRS; do
        mgr_ip="${mgr_entry%:*}"
        is_ts_cgnat=0
        [[ "$mgr_ip" =~ ^100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\. ]] && is_ts_cgnat=1
        is_mismatch=0
        if [[ "$MANAGER_HOST" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ && "$mgr_ip" != "$MANAGER_HOST" ]]; then
            is_mismatch=1
        fi
        if [[ "$is_ts_cgnat" -eq 0 || "$is_mismatch" -eq 1 ]]; then
            warn "Manager advertised '${mgr_entry}' instead of '${MANAGER_HOST}' over Tailscale!"
            warn "This breaks overlay DNS/gossip (port 7946) so worker containers cannot resolve manager services."
            warn "Fix on manager: leave Swarm cleanly and re-init with:"
            warn "  docker swarm leave --force"
            warn "  docker swarm init --advertise-addr <MANAGER_TS_IP> --listen-addr <MANAGER_TS_IP>:2377 --data-path-addr <MANAGER_TS_IP>"
            warn "Then restore services via Shipyard Admin -> Migration -> Reconcile and re-run worker-setup.sh."
        fi
    done
fi

if command -v journalctl &>/dev/null; then
    GOSSIP_ERR=$(journalctl -u docker --since "30 seconds ago" --no-pager 2>/dev/null | grep -E "Failed to join memberlist|Error in joining gossip cluster" | tail -n 3 || true)
    if [[ -n "$GOSSIP_ERR" ]]; then
        warn "Swarm overlay gossip errors detected right after joining:"
        echo "$GOSSIP_ERR" | while IFS= read -r line; do
            warn "  $line"
        done
        warn "Worker containers may fail to resolve manager service hostnames until gossip peering succeeds."
    else
        ok "No overlay gossip errors detected"
    fi
fi

TELEMETRY_STEP="completed"
send_telemetry "succeeded" 0 ""

# ─────────────────────────────────────────────────────────────────────────────
echo ""
echo -e "  ${BOLD}${GREEN}Worker node is ready!${RESET}"
echo ""
dim "  The manager will start scheduling containers here automatically."
dim "  Check this node in Shipyard:  Settings › Infrastructure › Swarm Nodes"
echo ""
