#!/usr/bin/env bash
set -euo pipefail

# ── Colors ────────────────────────────────────────────────────────────────────
RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[1;33m'
BLUE='\033[0;34m'; BOLD='\033[1m'; RESET='\033[0m'

# ── Anonymous Install Telemetry ───────────────────────────────────────────────
# Sends anonymous install outcome (fresh_install / reinstall, succeeded / failed,
# OS, arch, version, failing step) to Shipyard for install analytics.
# Opt out by setting SHIPYARD_NO_TELEMETRY=1.
SHIPYARD_TELEMETRY_URL="${SHIPYARD_TELEMETRY_URL:-https://trian.space/api/shipyard/metrics}"
SHIPYARD_NO_TELEMETRY="${SHIPYARD_NO_TELEMETRY:-}"
TELEMETRY_INSTALL_TYPE="fresh_install"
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
        echo "inst-$(date +%s 2>/dev/null || echo 0)-$$-${RANDOM:-0}"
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
    payload=$(printf '{"install_id":"%s","install_type":"%s","status":"%s","version":"%s","os_id":"%s","os_version":"%s","arch":"%s","step":"%s","exit_code":%d,"error_message":"%s"}' \
        "$(_json_escape "${TELEMETRY_INSTALL_ID}")" \
        "$(_json_escape "${TELEMETRY_INSTALL_TYPE}")" \
        "$(_json_escape "${status}")" \
        "$(_json_escape "${TAG:-}")" \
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

info()    { echo -e "${BLUE}[INFO]${RESET}  $*"; }
success() { echo -e "${GREEN}[OK]${RESET}    $*"; }
warn()    { echo -e "${YELLOW}[WARN]${RESET}  $*"; }
error()   { TELEMETRY_LAST_ERROR="$*"; echo -e "${RED}[ERROR]${RESET} $*" >&2; exit 1; }
step()    { TELEMETRY_STEP="$*"; echo -e "\n${BOLD}── $* ──${RESET}"; }

read_input() {
    local prompt="$1"
    local var_name="$2"
    local default_val="${3:-}"
    
    # If already set in environment, use it
    eval "local current_val=\${${var_name}:-}"
    if [[ -n "${current_val}" ]]; then
        return 0
    fi
    
    local val=""
    if [[ -t 0 ]]; then
        read -rp "${prompt}" val
    elif [[ -c /dev/tty ]]; then
        read -rp "${prompt}" val < /dev/tty
    else
        val="${default_val}"
    fi
    
    if [[ -z "${val}" ]]; then
        val="${default_val}"
    fi
    
    eval "${var_name}=\${val}"
}

INSTALL_DIR="/opt/shipyard"
BACKEND_IMAGE="triandamai827/shipyard-backend"
FRONTEND_IMAGE="triandamai827/shipyard-frontend"
EDGE_RUNTIME_IMAGE="triandamai827/shipyard-edge-runtime"
USE_TAILSCALE="${USE_TAILSCALE:-}"
TAILSCALE_AUTH_KEY="${TAILSCALE_AUTH_KEY:-}"
TAILSCALE_IP=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --tailscale)          USE_TAILSCALE="y"; shift ;;
        --tailscale-auth-key) USE_TAILSCALE="y"; TAILSCALE_AUTH_KEY="$2"; shift 2 ;;
        --help|-h)
            echo "Usage: $0 [--tailscale] [--tailscale-auth-key KEY]"
            echo ""
            echo "Options:"
            echo "  --tailscale               Install/connect Tailscale VPN and advertise the manager's Tailscale IP for Swarm"
            echo "  --tailscale-auth-key KEY  Non-interactive Tailscale auth key (implies --tailscale)"
            TELEMETRY_SKIP=1
            exit 0 ;;
        *) error "Unknown argument: $1" ;;
    esac
done

# ── Banner ────────────────────────────────────────────────────────────────────
echo -e "${BOLD}"
echo "  ███████╗██╗  ██╗██╗██████╗ ██╗   ██╗ █████╗ ██████╗ ██████╗ "
echo "  ██╔════╝██║  ██║██║██╔══██╗╚██╗ ██╔╝██╔══██╗██╔══██╗██╔══██╗"
echo "  ███████╗███████║██║██████╔╝ ╚████╔╝ ███████║██████╔╝██║  ██║"
echo "  ╚════██║██╔══██║██║██╔═══╝   ╚██╔╝  ██╔══██║██╔══██╗██║  ██║"
echo "  ███████║██║  ██║██║██║        ██║   ██║  ██║██║  ██║██████╔╝"
echo "  ╚══════╝╚═╝  ╚═╝╚═╝╚═╝        ╚═╝   ╚═╝  ╚═╝╚═╝  ╚═╝╚═════╝ "
echo -e "${RESET}"
echo -e "${BOLD}  Self-hosted container orchestration platform${RESET}"
echo ""

# ── Root check ────────────────────────────────────────────────────────────────
if [[ $EUID -ne 0 ]]; then
    error "Please run as root: sudo bash install.sh"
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
info "OS: ${OS_ID:-unknown} ${OS_VERSION_ID}"

# ── Package installer helper ──────────────────────────────────────────────────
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
            error "Unsupported OS '${OS_ID}'. Install $* manually and re-run." ;;
    esac
}

# ── gVisor (runsc) ────────────────────────────────────────────────────────────
# Installs the runsc binary + containerd shim straight from Google's release
# bucket and registers it as a Docker runtime, without depending on apt/gpg
# repo setup (which isn't guaranteed on every host and has bitten us before).
# Idempotent — skips entirely if "runsc" is already a registered Docker runtime.
ensure_gvisor_installed() {
    if docker info --format '{{json .Runtimes}}' 2>/dev/null | grep -q '"runsc"'; then
        info "gVisor (runsc) already registered with Docker — skipping install."
        return 0
    fi

    info "Installing gVisor (runsc)..."
    local gv_arch gv_url gv_tmp
    gv_arch=$(uname -m)
    gv_url="https://storage.googleapis.com/gvisor/releases/release/latest/${gv_arch}"
    gv_tmp=$(mktemp -d)
    if ! (
        cd "${gv_tmp}" &&
        curl -fsSL -O "${gv_url}/runsc" -O "${gv_url}/runsc.sha512" \
            -O "${gv_url}/containerd-shim-runsc-v1" -O "${gv_url}/containerd-shim-runsc-v1.sha512" &&
        sha512sum -c runsc.sha512 &&
        sha512sum -c containerd-shim-runsc-v1.sha512 &&
        chmod a+rx runsc containerd-shim-runsc-v1 &&
        mv runsc containerd-shim-runsc-v1 /usr/local/bin/
    ); then
        rm -rf "${gv_tmp}"
        warn "gVisor download/verification failed — falling back to the standard runtime (runc). Install manually later: https://gvisor.dev/docs/user_guide/install/"
        SANDBOX_RUNTIME_CLASS="runc"
        return 1
    fi
    rm -rf "${gv_tmp}"

    /usr/local/bin/runsc install
    systemctl restart docker
    sleep 2

    if docker info --format '{{json .Runtimes}}' 2>/dev/null | grep -q '"runsc"'; then
        success "gVisor (runsc) installed and registered with Docker"
    else
        warn "gVisor install ran but 'runsc' does not appear in 'docker info' — falling back to the standard runtime (runc). Check /etc/docker/daemon.json manually."
        SANDBOX_RUNTIME_CLASS="runc"
    fi
}

# ── Base utilities ────────────────────────────────────────────────────────────
step "Checking base utilities"

if ! command -v curl &>/dev/null; then
    info "Installing curl..."
    install_pkg curl
fi

if ! command -v openssl &>/dev/null; then
    info "Installing openssl..."
    install_pkg openssl
fi

success "Base utilities OK"

# ── Docker Engine ─────────────────────────────────────────────────────────────
step "Checking Docker"

install_docker() {
    info "Docker not found — installing via official script..."
    case "${OS_ID}" in
        ubuntu|debian|linuxmint|pop|centos|rhel|rocky|almalinux|ol|fedora)
            curl -fsSL https://get.docker.com | sh
            ;;
        arch|manjaro)
            install_pkg docker
            ;;
        *)
            error "Cannot auto-install Docker on '${OS_ID}'. Install Docker 24+ manually: https://docs.docker.com/engine/install/"
            ;;
    esac
    systemctl enable --now docker
    success "Docker installed and started"
}

if ! command -v docker &>/dev/null; then
    install_docker
else
    DOCKER_VER=$(docker version --format '{{.Server.Version}}' 2>/dev/null || echo "0.0.0")
    DOCKER_MAJOR=$(echo "${DOCKER_VER}" | cut -d. -f1)
    if [[ "${DOCKER_MAJOR}" -lt 24 ]]; then
        warn "Docker v${DOCKER_VER} is older than the recommended minimum (24)."
        warn "Upgrading: https://docs.docker.com/engine/install/"
    else
        success "Docker v${DOCKER_VER}"
    fi
fi

# ── Docker Compose plugin ─────────────────────────────────────────────────────
if ! docker compose version &>/dev/null; then
    info "Docker Compose plugin not found — installing..."
    COMPOSE_VERSION="v2.27.1"
    COMPOSE_DIR="/usr/libexec/docker/cli-plugins"
    if [ ! -d "$COMPOSE_DIR" ] && [ -d "/usr/local/lib/docker/cli-plugins" ]; then
        COMPOSE_DIR="/usr/local/lib/docker/cli-plugins"
    fi
    mkdir -p "${COMPOSE_DIR}"

    ARCH=$(uname -m)
    case "${ARCH}" in
        x86_64)  COMPOSE_ARCH="x86_64" ;;
        aarch64) COMPOSE_ARCH="aarch64" ;;
        armv7l)  COMPOSE_ARCH="armv7" ;;
        *)        error "Unsupported architecture for Docker Compose: ${ARCH}" ;;
    esac

    curl -fsSL \
        "https://github.com/docker/compose/releases/download/${COMPOSE_VERSION}/docker-compose-linux-${COMPOSE_ARCH}" \
        -o "${COMPOSE_DIR}/docker-compose"
    chmod +x "${COMPOSE_DIR}/docker-compose"
    success "Docker Compose ${COMPOSE_VERSION} installed"
else
    success "Docker Compose $(docker compose version --short 2>/dev/null || echo 'ok')"
fi

# ── Docker Buildx plugin ──────────────────────────────────────────────────────
if ! docker buildx version &>/dev/null; then
    info "Docker Buildx plugin not found — installing..."
    BUILDX_VERSION="v0.14.1"
    BUILDX_DIR="/usr/libexec/docker/cli-plugins"
    if [ ! -d "$BUILDX_DIR" ] && [ -d "/usr/local/lib/docker/cli-plugins" ]; then
        BUILDX_DIR="/usr/local/lib/docker/cli-plugins"
    fi
    mkdir -p "${BUILDX_DIR}"

    ARCH=$(uname -m)
    case "${ARCH}" in
        x86_64)  BUILDX_ARCH="amd64" ;;
        aarch64) BUILDX_ARCH="arm64" ;;
        armv7l)  BUILDX_ARCH="arm-v7" ;;
        *)        warn "Buildx not available for ${ARCH} — skipping"; BUILDX_ARCH="" ;;
    esac

    if [[ -n "${BUILDX_ARCH}" ]]; then
        curl -fsSL \
            "https://github.com/docker/buildx/releases/download/${BUILDX_VERSION}/buildx-${BUILDX_VERSION}.linux-${BUILDX_ARCH}" \
            -o "${BUILDX_DIR}/docker-buildx"
        chmod +x "${BUILDX_DIR}/docker-buildx"
        success "Docker Buildx ${BUILDX_VERSION} installed"
    fi
else
    success "Docker Buildx $(docker buildx version 2>/dev/null | awk '{print $2}' | head -1)"
fi

# ── Tailscale VPN (optional, for cross-cloud / NAT-safe Swarm networking) ────
step "Tailscale VPN (Optional)"
info "Recommended if you plan to add worker nodes across different clouds or behind NAT."
read_input "  Use Tailscale VPN for Swarm networking? [y/N]: " USE_TAILSCALE "n"
if [[ "${USE_TAILSCALE}" == "y" || "${USE_TAILSCALE}" == "Y" || "${USE_TAILSCALE}" == "yes" || "${USE_TAILSCALE}" == "YES" || "${USE_TAILSCALE}" == "Yes" ]]; then
    if command -v tailscale &>/dev/null; then
        success "Tailscale already installed"
    else
        info "Installing Tailscale..."
        curl -fsSL https://tailscale.com/install.sh | sh
        success "Tailscale installed"
    fi

    systemctl enable --now tailscaled >/dev/null 2>&1 || true

    TAILSCALE_IP=$(tailscale ip -4 2>/dev/null | head -1 || true)
    if [[ -z "${TAILSCALE_IP}" ]]; then
        if [[ -n "${TAILSCALE_AUTH_KEY}" ]]; then
            info "Connecting to Tailscale using auth key..."
            tailscale up --auth-key="${TAILSCALE_AUTH_KEY}"
        else
            info "Please log in to Tailscale using the authentication URL shown below..."
            tailscale up
        fi
        TAILSCALE_IP=$(tailscale ip -4 2>/dev/null | head -1 || true)
    fi

    if [[ -z "${TAILSCALE_IP}" ]]; then
        error "Tailscale is not connected (could not determine Tailscale IPv4). Run 'sudo tailscale up' and re-run this script."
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

    success "Tailscale connected: ${TAILSCALE_IP}"
fi

# ── Docker Swarm ──────────────────────────────────────────────────────────────
step "Checking Docker Swarm"
if [[ "$(docker info --format '{{.Swarm.LocalNodeState}}' 2>/dev/null)" != "active" ]]; then
    info "Initializing Docker Swarm..."
    if [[ -n "${TAILSCALE_IP}" ]]; then
        docker swarm init --advertise-addr "${TAILSCALE_IP}" --listen-addr "${TAILSCALE_IP}:2377" --data-path-addr "${TAILSCALE_IP}"
        success "Docker Swarm initialized on Tailscale (${TAILSCALE_IP})"
    else
        PRIMARY_IP=$(hostname -I 2>/dev/null | awk '{print $1}')
        if [[ -z "${PRIMARY_IP}" ]]; then
            PRIMARY_IP="127.0.0.1"
        fi
        docker swarm init --advertise-addr "${PRIMARY_IP}"
        success "Docker Swarm initialized"
    fi
else
    SWARM_ADDR=$(docker info --format '{{.Swarm.NodeAddr}}' 2>/dev/null || echo "")
    SWARM_MGR_ADDR=$(docker node inspect self --format '{{.ManagerStatus.Addr}}' 2>/dev/null | cut -d: -f1 || echo "")
    if [[ -n "${TAILSCALE_IP}" && ( "${SWARM_ADDR}" != "${TAILSCALE_IP}" || "${SWARM_MGR_ADDR}" != "${TAILSCALE_IP}" ) ]]; then
        warn "Swarm advertise/manager address (${SWARM_MGR_ADDR:-$SWARM_ADDR}) does not match Tailscale IP (${TAILSCALE_IP})."
        warn "Note: '--force-new-cluster' leaves ManagerStatus.Addr stuck on the old IP, which prevents"
        warn "Tailscale workers from joining overlay DNS/gossip (port 7946)."
        warn "A clean re-init preserves all named volumes and host data; existing Swarm services"
        warn "can be restored afterwards via Shipyard Admin -> Migration -> Reconcile."
        REBIND_SWARM=""
        read_input "  Cleanly re-initialize Swarm manager on Tailscale IP ${TAILSCALE_IP}? [y/N]: " REBIND_SWARM "n"
        if [[ "${REBIND_SWARM}" == "y" || "${REBIND_SWARM}" == "Y" || "${REBIND_SWARM}" == "yes" || "${REBIND_SWARM}" == "YES" || "${REBIND_SWARM}" == "Yes" ]]; then
            docker swarm leave --force >/dev/null 2>&1 || true
            docker swarm init --advertise-addr "${TAILSCALE_IP}" --listen-addr "${TAILSCALE_IP}:2377" --data-path-addr "${TAILSCALE_IP}"
            success "Docker Swarm cleanly initialized on Tailscale (${TAILSCALE_IP})"
        else
            warn "Keeping existing Swarm binding (${SWARM_MGR_ADDR:-$SWARM_ADDR}); workers over Tailscale may fail to resolve overlay DNS."
        fi
    else
        success "Docker Swarm is already active"
    fi
fi

if [[ -n "${TAILSCALE_IP}" ]]; then
    ACTUAL_MGR_ADDR=$(docker node inspect self --format '{{.ManagerStatus.Addr}}' 2>/dev/null || echo "")
    if [[ "${ACTUAL_MGR_ADDR}" == "${TAILSCALE_IP}:2377" ]]; then
        success "Verified Swarm ManagerStatus.Addr=${ACTUAL_MGR_ADDR}"
    else
        warn "Swarm ManagerStatus.Addr is '${ACTUAL_MGR_ADDR}' (expected '${TAILSCALE_IP}:2377')."
        warn "Tailscale worker nodes may fail to reach overlay DNS/gossip (7946/tcp+udp, 4789/udp)."
    fi
fi

# Keep 3 old (shutdown) tasks per slot so failed rollback tasks remain
# inspectable without accumulating orphans.
docker swarm update --task-history-limit 3 &>/dev/null || true

success "Docker stack OK"

# ── Already installed? ────────────────────────────────────────────────────────
if [[ -f "${INSTALL_DIR}/docker-compose.yml" ]]; then
    warn "Shipyard appears to already be installed at ${INSTALL_DIR}."
    REINSTALL=""
    read_input "Re-install / overwrite? (Warning: This will delete all persistent data/volumes) [y/N] " REINSTALL "n"
    if [[ "${REINSTALL}" == "y" || "${REINSTALL}" == "Y" ]]; then
        TELEMETRY_INSTALL_TYPE="reinstall"
        info "Stopping running services..."
        cd "${INSTALL_DIR}" && docker compose down || true
        cd - >/dev/null
        # Remove the nginx-static container so it gets recreated with fresh mounts.
        docker rm -f shipyard-nginx-static 2>/dev/null || true
        # Remove app data volumes but preserve traefik_certs (contains ACME/TLS cert).
        # Deleting traefik_certs triggers a fresh LE cert request and burns the rate limit.
        for vol in postgres_data redis_data rmqtt_data; do
            docker volume rm "shipyard_${vol}" 2>/dev/null || true
        done
    else
        info "Aborted."
        TELEMETRY_SKIP=1
        exit 0
    fi
fi

# ── Gather config ─────────────────────────────────────────────────────────────
step "Configuration"

DOMAIN=""
read_input "  Domain name (e.g. app.example.com): " DOMAIN ""
[[ -n "${DOMAIN}" ]] || error "Domain name is required."

API_DOMAIN=""
read_input "  API domain (e.g. api.example.com) [api-${DOMAIN}]: " API_DOMAIN "api-${DOMAIN}"

REGISTRY_DOMAIN=""
read_input "  Registry domain (e.g. registry.example.com) [registry.${DOMAIN}]: " REGISTRY_DOMAIN "registry.${DOMAIN}"

# ── Sandbox apps (in-browser editor + live preview) ─────────────────────────
SANDBOX_ENABLED_INPUT=""
read_input "  Enable sandbox apps — in-browser code editor + live preview? [y/N]: " SANDBOX_ENABLED_INPUT "n"

SANDBOX_ENABLED="false"
SANDBOX_PREVIEW_DOMAIN=""
SANDBOX_RUNTIME_CLASS="runc"
if [[ "${SANDBOX_ENABLED_INPUT}" == "y" || "${SANDBOX_ENABLED_INPUT}" == "Y" || "${SANDBOX_ENABLED_INPUT}" == "yes" || "${SANDBOX_ENABLED_INPUT}" == "YES" || "${SANDBOX_ENABLED_INPUT}" == "Yes" ]]; then
    SANDBOX_ENABLED="true"

    read_input "  Sandbox preview domain — needs wildcard DNS + TLS, e.g. *.apps.example.com [apps-${DOMAIN}]: " SANDBOX_PREVIEW_DOMAIN "apps-${DOMAIN}"

    SANDBOX_GVISOR_INPUT=""
    read_input "  Use gVisor (runsc) for stronger sandbox isolation? [Y/n]: " SANDBOX_GVISOR_INPUT "y"
    if [[ "${SANDBOX_GVISOR_INPUT}" == "y" || "${SANDBOX_GVISOR_INPUT}" == "Y" || "${SANDBOX_GVISOR_INPUT}" == "yes" || "${SANDBOX_GVISOR_INPUT}" == "YES" || "${SANDBOX_GVISOR_INPUT}" == "Yes" ]]; then
        SANDBOX_RUNTIME_CLASS="runsc"
        ensure_gvisor_installed || true
    fi
fi

ACME_EMAIL=""
read_input "  Email for Let's Encrypt certificates: " ACME_EMAIL ""
[[ -n "${ACME_EMAIL}" ]] || error "Email is required for Let's Encrypt."

SCRIPTS_URL=""
read_input "  Landing/scripts base URL (e.g. https://shipyard.example.com) [leave blank to skip auto-update]: " SCRIPTS_URL ""

TAG=""
read_input "  Release version [newest]: " TAG "latest"

# There is no moving `latest` image tag: installs pin an exact release (X.Y.Z)
# so the updater can compare versions. "newest"/"latest" resolves to the highest
# stable release; "edge" installs the main-branch build; or type a version.
if [[ "$TAG" == "latest" || "$TAG" == "newest" ]]; then
    _repo="${BACKEND_IMAGE#*/}"; _user="${BACKEND_IMAGE%%/*}"
    TAG=$(curl -fsS --max-time 10 \
        "https://hub.docker.com/v2/repositories/${_user}/${_repo}/tags/?page_size=100&ordering=last_updated" 2>/dev/null \
        | grep -oE '"name": ?"[0-9]+\.[0-9]+\.[0-9]+"' | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' \
        | sort -t. -k1,1n -k2,2n -k3,3n | tail -1 || true)
    if [[ -z "$TAG" ]]; then
        TELEMETRY_LAST_ERROR="Could not find a published release tag"
        echo "Could not find a published release. Re-run and enter a version (e.g. 1.0.0) or 'edge'." >&2
        exit 1
    fi
    echo "  Pinned to release ${TAG}"
fi

BACKEND_IMAGE_FULL="${BACKEND_IMAGE}:${TAG}"
FRONTEND_IMAGE_FULL="${FRONTEND_IMAGE}:${TAG}"
EDGE_RUNTIME_IMAGE_FULL="${EDGE_RUNTIME_IMAGE}:${TAG}"

USE_HTTPS=""
read_input "  Enable HTTPS / TLS? [Y/n]: " USE_HTTPS "y"

if [[ "${USE_HTTPS}" == "y" || "${USE_HTTPS}" == "Y" || "${USE_HTTPS}" == "yes" || "${USE_HTTPS}" == "YES" || "${USE_HTTPS}" == "Yes" ]]; then
    PROTOCOL="https"
else
    PROTOCOL="http"
fi

# ── Registry storage engine ───────────────────────────────────────────────────
REGISTRY_STORAGE=""
read_input "  Artifact registry storage engine [disk/s3] (default: disk): " REGISTRY_STORAGE "disk"

S3_ENDPOINT=""
S3_BUCKET=""
S3_ACCESS_KEY=""
S3_SECRET_KEY=""
S3_REGION=""

if [[ "${REGISTRY_STORAGE}" == "s3" ]]; then
    read_input "  S3/MinIO endpoint URL (e.g. https://s3.example.com): " S3_ENDPOINT ""
    [[ -n "${S3_ENDPOINT}" ]] || error "S3 endpoint is required when using s3 storage."

    read_input "  S3 bucket name [shipyard-registry]: " S3_BUCKET "shipyard-registry"

    read_input "  S3 access key: " S3_ACCESS_KEY ""
    [[ -n "${S3_ACCESS_KEY}" ]] || error "S3 access key is required."

    # Read secret key without echo
    if [[ -t 0 ]]; then
        read -rsp "  S3 secret key: " S3_SECRET_KEY; echo ""
    elif [[ -c /dev/tty ]]; then
        read -rsp "  S3 secret key: " S3_SECRET_KEY < /dev/tty; echo ""
    fi
    [[ -n "${S3_SECRET_KEY}" ]] || error "S3 secret key is required."

    read_input "  S3 region [us-east-1]: " S3_REGION "us-east-1"
    success "S3 registry storage configured (endpoint=${S3_ENDPOINT}, bucket=${S3_BUCKET})"
else
    REGISTRY_STORAGE="local"
    success "Local disk registry storage selected"
fi

# ── Secrets ───────────────────────────────────────────────────────────────────
step "Generating secrets"
JWT_SECRET="$(openssl rand -hex 32)"
SECRET_KEY="$(openssl rand -hex 32)"
POSTGRES_PASSWORD="$(openssl rand -hex 16)"
MQTT_PASSWORD="$(openssl rand -hex 24)"
EDGE_RUNTIME_SECRET="$(openssl rand -hex 24)"

if [[ -f "${INSTALL_DIR}/.env" ]]; then
    info "Preserving existing secrets from ${INSTALL_DIR}/.env..."
    EXISTING_JWT_SECRET=$(grep -E "^SHIPYARD__AUTH__JWT_SECRET=" "${INSTALL_DIR}/.env" | cut -d= -f2-)
    EXISTING_SECRET_KEY=$(grep -E "^SHIPYARD__AUTH__SECRET_KEY=" "${INSTALL_DIR}/.env" | cut -d= -f2-)
    EXISTING_POSTGRES_PASSWORD=$(grep -E "^POSTGRES_PASSWORD=" "${INSTALL_DIR}/.env" | cut -d= -f2-)
    EXISTING_MQTT_PASSWORD=$(grep -E "^SHIPYARD__MQTT__PASSWORD=" "${INSTALL_DIR}/.env" | cut -d= -f2-)
    EXISTING_EDGE_RUNTIME_SECRET=$(grep -E "^SHIPYARD__EDGE_FUNCTIONS__RUNTIME_SECRET=" "${INSTALL_DIR}/.env" | cut -d= -f2-)

    JWT_SECRET="${EXISTING_JWT_SECRET:-$JWT_SECRET}"
    SECRET_KEY="${EXISTING_SECRET_KEY:-$SECRET_KEY}"
    POSTGRES_PASSWORD="${EXISTING_POSTGRES_PASSWORD:-$POSTGRES_PASSWORD}"
    MQTT_PASSWORD="${EXISTING_MQTT_PASSWORD:-$MQTT_PASSWORD}"
    EDGE_RUNTIME_SECRET="${EXISTING_EDGE_RUNTIME_SECRET:-$EDGE_RUNTIME_SECRET}"
fi
success "Secrets ready"

# ── Directories ───────────────────────────────────────────────────────────────
step "Creating directories"
mkdir -p "${INSTALL_DIR}/data" "${INSTALL_DIR}/certs" "${INSTALL_DIR}/traefik/dynamic"
# Static site directories — nginx conf.d must exist before the container starts
# so the bind mount succeeds even before any static site is deployed.
mkdir -p "${INSTALL_DIR}/data/static/conf.d" "${INSTALL_DIR}/data/static/uploads" "${INSTALL_DIR}/data/static/_errors"
chmod 700 "${INSTALL_DIR}"

# Write the default nginx server conf and branded 404 page.
# nginx-static serves these for any domain not matched by a deployed site's conf.
cat > "${INSTALL_DIR}/data/static/conf.d/_default.conf" <<'NGINX_DEFAULT'
# Shipyard default — serves the custom 404 page for unregistered domains.
server {
    listen 80 default_server;
    server_name _;

    error_page 404 /_errors/404.html;

    location /_errors/ {
        root SITES_BASE_PLACEHOLDER;
        internal;
    }

    location / {
        return 404;
    }
}
NGINX_DEFAULT
# Replace the placeholder with the actual path
sed -i "s|SITES_BASE_PLACEHOLDER|${INSTALL_DIR}/data/static|g" \
    "${INSTALL_DIR}/data/static/conf.d/_default.conf"

# Error pages (_errors/*.html) are written by the Shipyard backend on startup.

success "Directories ready at ${INSTALL_DIR}"

# ── .env ──────────────────────────────────────────────────────────────────────
info "Writing ${INSTALL_DIR}/.env..."
cat > "${INSTALL_DIR}/.env" <<ENV
# Shipyard — generated by install.sh on $(date -u +"%Y-%m-%dT%H:%M:%SZ")
# DO NOT commit this file to version control.

DOMAIN=${DOMAIN}
ACME_EMAIL=${ACME_EMAIL}
TAG=${TAG}
BACKEND_IMAGE=${BACKEND_IMAGE_FULL}
FRONTEND_IMAGE=${FRONTEND_IMAGE_FULL}
EDGE_RUNTIME_IMAGE=${EDGE_RUNTIME_IMAGE_FULL}
PROTOCOL=${PROTOCOL}

# Database
POSTGRES_USER=shipyard
POSTGRES_PASSWORD=${POSTGRES_PASSWORD}
POSTGRES_DB=shipyard
SHIPYARD__DATABASE__URL=postgres://shipyard:${POSTGRES_PASSWORD}@shipyard-postgres:5432/shipyard
SHIPYARD__DATABASE__MAX_CONNECTIONS=10

# MQTT
SHIPYARD__MQTT__HOST=shipyard-mqtt
SHIPYARD__MQTT__PORT=1883
SHIPYARD__MQTT__CLIENT_ID=shipyard-api
SHIPYARD__MQTT__USERNAME=shipyard-api
SHIPYARD__MQTT__PASSWORD=${MQTT_PASSWORD}

# Auth
SHIPYARD__AUTH__JWT_SECRET=${JWT_SECRET}
SHIPYARD__AUTH__ACCESS_TOKEN_EXPIRY=3600
SHIPYARD__AUTH__REFRESH_TOKEN_EXPIRY=604800
SHIPYARD__AUTH__SECRET_KEY=${SECRET_KEY}

# Server
SHIPYARD__SERVER__HOST=0.0.0.0
SHIPYARD__SERVER__PORT=3001

# Docker
SHIPYARD__DOCKER__LABEL_PREFIX=platform
SHIPYARD__DOCKER__PORT_PROXY=false

# Traefik
SHIPYARD__TRAEFIK__NETWORK=platform_proxy
SHIPYARD__TRAEFIK__ENTRYPOINT_HTTP=web
SHIPYARD__TRAEFIK__ENTRYPOINT_HTTPS=websecure
SHIPYARD__TRAEFIK__CERT_RESOLVER=letsencrypt
SHIPYARD__TRAEFIK__DYNAMIC_CONFIG_DIR=/etc/traefik/dynamic

# Data
SHIPYARD__DATA_DIR=/opt/shipyard/data

# Sandbox Apps (in-browser code editor + live preview)
SHIPYARD__SANDBOX__ENABLED=${SANDBOX_ENABLED}
SHIPYARD__SANDBOX__PREVIEW_BASE_DOMAIN=${SANDBOX_PREVIEW_DOMAIN:-apps-${DOMAIN}}
SHIPYARD__SANDBOX__RUNTIME_CLASS=${SANDBOX_RUNTIME_CLASS}

# Edge Functions (Deno-based serverless)
SHIPYARD__EDGE_FUNCTIONS__ENABLED=true
SHIPYARD__EDGE_FUNCTIONS__RUNTIME_IMAGE=${EDGE_RUNTIME_IMAGE_FULL}
SHIPYARD__EDGE_FUNCTIONS__RUNTIME_SECRET=${EDGE_RUNTIME_SECRET}
# API URL reachable from every Swarm node (via Traefik). Worker nodes cannot
# resolve the container name 'shipyard-backend' via DNS — use the public subdomain.
SHIPYARD__EDGE_FUNCTIONS__RUNTIME_API_URL=${PROTOCOL}://${API_DOMAIN}

# Scripts base URL — used by update.sh to self-update from the landing site.
# Set this to the public URL of your Shipyard landing (e.g. https://shipyard.example.com).
SCRIPTS_URL=${SCRIPTS_URL}

# Public API domain (used by Traefik router rule and edge runtime API URL)
SHIPYARD__API_DOMAIN=${API_DOMAIN}

# Artifact Registry
SHIPYARD__REGISTRY__HOSTNAME=${REGISTRY_DOMAIN}
SHIPYARD__REGISTRY__STORAGE=${REGISTRY_STORAGE}
$(if [[ "${REGISTRY_STORAGE}" == "s3" ]]; then
cat <<S3VARS
SHIPYARD__REGISTRY__S3_ENDPOINT=${S3_ENDPOINT}
SHIPYARD__REGISTRY__S3_BUCKET=${S3_BUCKET}
SHIPYARD__REGISTRY__S3_ACCESS_KEY=${S3_ACCESS_KEY}
SHIPYARD__REGISTRY__S3_SECRET_KEY=${S3_SECRET_KEY}
SHIPYARD__REGISTRY__S3_REGION=${S3_REGION}
S3VARS
fi)

RUST_LOG=shipyard=info,tower_http=warn
ENV
chmod 600 "${INSTALL_DIR}/.env"
success ".env written"

# ── rmqtt.toml ────────────────────────────────────────────────────────────────
info "Writing ${INSTALL_DIR}/rmqtt.toml..."
cat > "${INSTALL_DIR}/rmqtt.toml" <<RMQTT
[log]
level = "warn"

[node]
id = 1
cookie = "shipyard"
data_path = "/app/data"

[rpc]
server_addr = "0.0.0.0:5363"

[listener.tcp.external]
addr = "0.0.0.0:1883"

[listener.ws.external]
addr = "0.0.0.0:8083"

[plugins]
dir = "rmqtt-plugins/"
default_startups = [
    "rmqtt-retainer",
    "rmqtt-sys-topic",
    "rmqtt-message-storage",
    "rmqtt-session-storage",
    "rmqtt-auth-http",
    "rmqtt-acl",
    "rmqtt-counter",
    "rmqtt-http-api"
]

[plugins.rmqtt-acl]
enable = false

[plugins.rmqtt-auth-http]
enable = true

[plugins.rmqtt-http-api]
addr = "0.0.0.0:6060"

[mqtt]
max_packet_size = "10mb"
max_inflight = 16
session_expiry_interval = "2h"
allow_anonymous = false
RMQTT

# ── rmqtt-auth-http plugin config ─────────────────────────────────────────────
# This file is loaded by the rmqtt-auth-http plugin from its plugins dir.
# The [plugins.rmqtt-auth-http] section in rmqtt.toml only enables/disables it;
# the URL and rules must live here.
info "Writing ${INSTALL_DIR}/rmqtt-auth-http.toml..."
cat > "${INSTALL_DIR}/rmqtt-auth-http.toml" <<'AUTHHTTP'
http_timeout = "5s"
http_connections = 50
http_keepalive_timeout = "60s"
concurrency_limit = 10

[[rules]]
uri = "http://shipyard-backend:3001/internal/mqtt/auth"
method = "post"
params.clientid = "${clientid}"
params.username = "${username}"
params.password = "${password}"
params.ipaddr = "${ipaddr}"
AUTHHTTP
success "rmqtt-auth-http.toml written"

# ── Traefik static config ─────────────────────────────────────────────────────
info "Writing Traefik config..."
cat > "${INSTALL_DIR}/traefik/traefik.yml" <<TRAEFIK
entryPoints:
  web:
    address: ":80"
    http:
      redirections:
        entryPoint:
          to: websecure
          scheme: https
  websecure:
    address: ":443"

providers:
  docker:
    endpoint: "unix:///var/run/docker.sock"
    exposedByDefault: false
    network: platform_proxy
  file:
    directory: /etc/traefik/dynamic
    watch: true

certificatesResolvers:
  letsencrypt:
    acme:
      email: ${ACME_EMAIL}
      storage: /letsencrypt/acme.json
      tlsChallenge: {}

api:
  dashboard: false

accessLog:
  format: json
  fields:
    defaultMode: keep
    headers:
      # Never log Authorization/Cookie: keep only what the collector needs.
      defaultMode: drop
      names:
        User-Agent: keep
        traceparent: keep
        X-Request-Id: keep
TRAEFIK

# ── Traefik dynamic config ────────────────────────────────────────────────────
# The catch-all uses a self-signed fallback cert (tls: {}) so it is always active —
# per-domain routers handle real Let's Encrypt cert issuance.
if [[ "${PROTOCOL}" == "https" ]]; then
    ROUTER_ENTRYPOINTS="[websecure]"
    ROUTER_TLS=$'\n      tls:\n        certResolver: letsencrypt'
    STATIC_SITE_TLS="      tls: {}"
    STATIC_SITE_ENTRYPOINTS="[websecure]"
    ANYHOST_ROUTERS=$'    shipyard-integration-anyhost:\n      rule: "PathPrefix(`/openapi/v1/`) || Path(`/openapi/v1`) || Path(`/internal/node-metrics`) || Path(`/api/internal/node-metrics`) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_(int_)?[A-Za-z0-9_-]+`)"\n      priority: 5\n      entryPoints: [websecure]\n      service: shipyard-backend\n      tls: {}\n\n    shipyard-integration-anyhost-http:\n      rule: "PathPrefix(`/openapi/v1/`) || Path(`/openapi/v1`) || Path(`/internal/node-metrics`) || Path(`/api/internal/node-metrics`) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_(int_)?[A-Za-z0-9_-]+`)"\n      priority: 5\n      entryPoints: [web]\n      service: shipyard-backend\n\n'
else
    ROUTER_ENTRYPOINTS="[web]"
    ROUTER_TLS=""
    STATIC_SITE_TLS=""
    STATIC_SITE_ENTRYPOINTS="[web]"
    ANYHOST_ROUTERS=$'    shipyard-integration-anyhost:\n      rule: "PathPrefix(`/openapi/v1/`) || Path(`/openapi/v1`) || Path(`/internal/node-metrics`) || Path(`/api/internal/node-metrics`) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_(int_)?[A-Za-z0-9_-]+`)"\n      priority: 5\n      entryPoints: [web]\n      service: shipyard-backend\n\n'
fi

cat > "${INSTALL_DIR}/traefik/dynamic/shipyard.yml" <<DYNAMIC
http:
  routers:
    shipyard-frontend:
      rule: "Host(\`${DOMAIN}\`)"
      entryPoints: ${ROUTER_ENTRYPOINTS}
      service: shipyard-frontend${ROUTER_TLS}

    shipyard-exec-ws:
      rule: "Host(\`${DOMAIN}\`) && PathRegexp(\`^/api/projects/[^/]+/services/[^/]+/exec$\`)"
      priority: 100
      entryPoints: ${ROUTER_ENTRYPOINTS}
      service: shipyard-backend${ROUTER_TLS}

    shipyard-integration:
      rule: "Host(\`${DOMAIN}\`) && (PathPrefix(\`/mcp\`) || PathPrefix(\`/openapi\`) || PathPrefix(\`/integration\`) || PathPrefix(\`/integrations\`) || (PathPrefix(\`/orgs\`) && PathRegexp(\`/orgs/[^/]+/apps\`)) || HeadersRegexp(\`Authorization\`, \`(?i)^Bearer ship_int_\`))"
      priority: 90
      entryPoints: ${ROUTER_ENTRYPOINTS}
      service: shipyard-backend${ROUTER_TLS}

    shipyard-fn-invoke:
      rule: "Host(\`${DOMAIN}\`) && PathPrefix(\`/fn/\`)"
      entryPoints: ${ROUTER_ENTRYPOINTS}
      service: shipyard-backend${ROUTER_TLS}

    shipyard-api:
      rule: "Host(\`${API_DOMAIN}\`)"
      entryPoints: ${ROUTER_ENTRYPOINTS}
      service: shipyard-backend${ROUTER_TLS}

    shipyard-registry:
      rule: "Host(\`${REGISTRY_DOMAIN}\`)"
      entryPoints: ${ROUTER_ENTRYPOINTS}
      service: shipyard-backend
      middlewares:
        - shipyard-registry-prefix${ROUTER_TLS}

    shipyard-mqtt:
      rule: "Host(\`${DOMAIN}\`) && PathPrefix(\`/mqtt\`)"
      entryPoints: ${ROUTER_ENTRYPOINTS}
      service: shipyard-mqtt
      middlewares:
        - shipyard-mqtt-strip${ROUTER_TLS}

${ANYHOST_ROUTERS}    # Catch-all for static sites — any domain not matched above is forwarded to
    # the nginx-static container which handles server_name routing per-site.
    # Priority 1 ensures this never wins over explicit Shipyard app routes.
    static-sites:
      rule: "HostRegexp(\`.+\`)"
      priority: 1
      entryPoints: ${STATIC_SITE_ENTRYPOINTS}
      service: nginx-static
      middlewares:
        - shipyard-error-pages
${STATIC_SITE_TLS}

  services:
    shipyard-frontend:
      loadBalancer:
        servers:
          - url: "http://shipyard-frontend:3000"

    shipyard-backend:
      loadBalancer:
        servers:
          - url: "http://shipyard-backend:3001"

    shipyard-mqtt:
      loadBalancer:
        servers:
          - url: "http://shipyard-mqtt:8083"

    nginx-static:
      loadBalancer:
        servers:
          - url: "http://shipyard-nginx-static:80"

    # Serves the branded error pages even when nginx-static is down.
    shipyard-error-backend:
      loadBalancer:
        servers:
          - url: "http://shipyard-backend:3001"

  middlewares:
    shipyard-registry-prefix:
      addPrefix:
        prefix: "/registry"

    shipyard-mqtt-strip:
      stripPrefix:
        prefixes:
          - "/mqtt"

    # Intercepts 5xx gateway errors (502-504) when an app backend is down or starting up.
    # 404 responses are left to the app itself; only unregistered domains (via default_server)
    # serve the Shipyard branded 404 page.
    shipyard-error-pages:
      errors:
        status:
          - "502-504"
        service: shipyard-error-backend
        query: "/_errors/{status}.html"
DYNAMIC
success "Traefik config written"

# ── docker-compose.yml ────────────────────────────────────────────────────────
info "Writing ${INSTALL_DIR}/docker-compose.yml..."
cat > "${INSTALL_DIR}/docker-compose.yml" <<COMPOSE
services:

  postgres:
    image: postgres:16-alpine
    container_name: shipyard-postgres
    restart: unless-stopped
    env_file: .env
    environment:
      - POSTGRES_USER=\${POSTGRES_USER}
      - POSTGRES_PASSWORD=\${POSTGRES_PASSWORD}
      - POSTGRES_DB=\${POSTGRES_DB}
    volumes:
      - postgres_data:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U shipyard"]
      interval: 5s
      timeout: 5s
      retries: 5
    networks:
      - internal

  redis:
    image: redis:7-alpine
    container_name: shipyard-redis
    restart: unless-stopped
    volumes:
      - redis_data:/data
    healthcheck:
      test: ["CMD", "redis-cli", "ping"]
      interval: 5s
      timeout: 3s
      retries: 5
    networks:
      - internal

  mqtt:
    image: rmqtt/rmqtt:latest
    container_name: shipyard-mqtt
    restart: unless-stopped
    # Ports are NOT published to the host — the broker is only reachable from
    # inside Docker (backend via internal network, browsers via Traefik /mqtt).
    # This prevents public internet scanners from reaching port 1883.
    volumes:
      - ${INSTALL_DIR}/rmqtt.toml:/app/rmqtt/rmqtt.toml:ro
      - ${INSTALL_DIR}/rmqtt-auth-http.toml:/app/rmqtt/rmqtt-plugins/rmqtt-auth-http.toml:ro
      - rmqtt_data:/app/data
    networks:
      - internal
      - platform_proxy

  backend:
    image: \${BACKEND_IMAGE}
    container_name: shipyard-backend
    restart: unless-stopped
    env_file: .env
    volumes:
      - ${INSTALL_DIR}:/opt/shipyard
      - ${INSTALL_DIR}/traefik/dynamic:/etc/traefik/dynamic
      - /var/run/docker.sock:/var/run/docker.sock
    depends_on:
      postgres:
        condition: service_healthy
      redis:
        condition: service_healthy
      mqtt:
        condition: service_started
    networks:
      - internal
      - platform_proxy

  frontend:
    image: \${FRONTEND_IMAGE}
    container_name: shipyard-frontend
    restart: unless-stopped
    ports:
      - "3000:3000"
    environment:
      - ORIGIN=${PROTOCOL}://${DOMAIN}
      - PRIVATE_API_URL=http://shipyard-backend:3001
    depends_on:
      backend:
        condition: service_started
    networks:
      - internal
      - platform_proxy

  traefik:
    image: traefik:v3.7.6
    container_name: shipyard-traefik
    restart: unless-stopped
    ports:
      - "80:80"
      - "443:443"
    environment:
      - DOCKER_API_VERSION=1.40
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
      - ${INSTALL_DIR}/traefik/traefik.yml:/etc/traefik/traefik.yml:ro
      - ${INSTALL_DIR}/traefik/dynamic:/etc/traefik/dynamic:ro
      - traefik_certs:/letsencrypt
    networks:
      - platform_proxy

  # Serves all static sites deployed through Shipyard.
  # The engine automatically starts this container on first static deploy, but
  # defining it here ensures it is present immediately after install.
  nginx-static:
    image: nginx:alpine
    container_name: shipyard-nginx-static
    restart: unless-stopped
    volumes:
      - ${INSTALL_DIR}/data/static:${INSTALL_DIR}/data/static:ro
      - ${INSTALL_DIR}/data/static/conf.d:/etc/nginx/conf.d:ro
      - ${INSTALL_DIR}/data/static/logs:/var/log/nginx/shipyard:rw
    networks:
      - platform_proxy
    labels:
      # Traefik catch-all: route every domain that has no explicit Traefik router
      # to nginx-static, which then dispatches by server_name.
      # Two routers cover both HTTP (before redirect) and HTTPS.
      - "traefik.enable=true"
      - "traefik.docker.network=platform_proxy"
      - "traefik.http.routers.static-sites-http.rule=HostRegexp(\`.+\`)"
      - "traefik.http.routers.static-sites-http.priority=1"
      - "traefik.http.routers.static-sites-http.entrypoints=web"
      - "traefik.http.routers.static-sites-http.service=static-sites"
      - "traefik.http.routers.static-sites-https.rule=HostRegexp(\`.+\`)"
      - "traefik.http.routers.static-sites-https.priority=1"
      - "traefik.http.routers.static-sites-https.entrypoints=websecure"
      - "traefik.http.routers.static-sites-https.tls=true"
      - "traefik.http.routers.static-sites-https.service=static-sites"
      - "traefik.http.routers.static-sites-https.middlewares=shipyard-error-pages@file"
      - "traefik.http.services.static-sites.loadbalancer.server.port=80"

networks:
  internal:
    name: shipyard_internal
  platform_proxy:
    name: platform_proxy
    external: true

volumes:
  postgres_data:
  redis_data:
  rmqtt_data:
  traefik_certs:
COMPOSE
success "docker-compose.yml written"

# ── update.sh ─────────────────────────────────────────────────────────────────
info "Writing ${INSTALL_DIR}/update.sh..."
# Try to download the canonical update.sh from the landing site so we always
# install the latest version. Fall back to the copy bundled inside install.sh.
DOWNLOADED_UPDATE=""
if [[ -n "${SCRIPTS_URL}" ]]; then
    DOWNLOADED_UPDATE=$(curl -fsSL "${SCRIPTS_URL}/update.sh" 2>/dev/null || true)
fi

if [[ -n "${DOWNLOADED_UPDATE}" ]]; then
    echo "${DOWNLOADED_UPDATE}" > "${INSTALL_DIR}/update.sh"
    info "update.sh fetched from ${SCRIPTS_URL}"
else
    # Bundled fallback — kept in sync with scripts/update.sh in the repo.
    cat > "${INSTALL_DIR}/update.sh" <<'UPDATE'
#!/usr/bin/env bash
set -euo pipefail
INSTALL_DIR="/opt/shipyard"
cd "${INSTALL_DIR}"
set -a; source "${INSTALL_DIR}/.env"; set +a

if [[ -n "${SCRIPTS_URL:-}" ]]; then
    FRESH=$(curl -fsSL "${SCRIPTS_URL}/update.sh" 2>/dev/null || true)
    if [[ -n "${FRESH}" && "${FRESH}" != "$(cat "${INSTALL_DIR}/update.sh")" ]]; then
        echo "[shipyard] Updating update.sh from ${SCRIPTS_URL}..."
        echo "${FRESH}" > "${INSTALL_DIR}/update.sh.new"
        chmod +x "${INSTALL_DIR}/update.sh.new"
        mv "${INSTALL_DIR}/update.sh.new" "${INSTALL_DIR}/update.sh"
        exec "${INSTALL_DIR}/update.sh"
    fi
fi

echo "[shipyard] Pulling latest images..."
docker compose pull

if [[ -n "${EDGE_RUNTIME_IMAGE:-}" ]]; then
    echo "[shipyard] Pulling edge runtime image: ${EDGE_RUNTIME_IMAGE}..."
    docker pull "${EDGE_RUNTIME_IMAGE}" || true
fi

echo "[shipyard] Spawning detached updater to apply new images..."
docker rm -f shipyard-updater 2>/dev/null || true
docker run --rm -d \
    --name shipyard-updater \
    -e EDGE_RUNTIME_IMAGE="${EDGE_RUNTIME_IMAGE:-}" \
    -v /var/run/docker.sock:/var/run/docker.sock \
    -v "${INSTALL_DIR}:${INSTALL_DIR}" \
    -w "${INSTALL_DIR}" \
    docker:cli \
    sh -c 'sleep 5 \
        && docker compose up -d --remove-orphans \
        && if [ -n "${EDGE_RUNTIME_IMAGE}" ]; then \
               docker service ls --filter name=shipyard-edge- --format "{{.Name}}" \
               | while read -r svc; do \
                   [ -n "$svc" ] && docker service update \
                       --image "${EDGE_RUNTIME_IMAGE}" \
                       --with-registry-auth \
                       "${svc}" \
                       && echo "[shipyard] updated ${svc}"; \
               done; \
           fi'

echo "[shipyard] Images pulled. All services will restart with new images in ~5 seconds."
UPDATE
fi
chmod +x "${INSTALL_DIR}/update.sh"
success "update.sh written"

# ── Docker network ────────────────────────────────────────────────────────────
step "Docker network"
if docker network inspect platform_proxy >/dev/null 2>&1; then
    DRIVER=$(docker network inspect platform_proxy --format '{{.Driver}}' 2>/dev/null)
    if [[ "${DRIVER}" != "overlay" ]]; then
        info "Recreating platform_proxy network as overlay..."
        docker network rm platform_proxy
        docker network create --driver overlay --attachable platform_proxy
    fi
else
    info "Creating platform_proxy network as overlay..."
    docker network create --driver overlay --attachable platform_proxy
fi
success "platform_proxy network ready"

# ── Pull images ───────────────────────────────────────────────────────────────
step "Pulling images"
info "This may take a few minutes on first install..."
cd "${INSTALL_DIR}"
docker compose pull

# ── Start ─────────────────────────────────────────────────────────────────────
step "Starting Shipyard"
docker compose up -d
success "All services started"

TELEMETRY_STEP="completed"
send_telemetry "succeeded" 0 ""

# ── Done ──────────────────────────────────────────────────────────────────────
echo ""
echo -e "${GREEN}${BOLD}╔══════════════════════════════════════════════╗${RESET}"
echo -e "${GREEN}${BOLD}║       Shipyard installed successfully!        ║${RESET}"
echo -e "${GREEN}${BOLD}╚══════════════════════════════════════════════╝${RESET}"
echo ""
echo -e "  Dashboard:   ${BOLD}${PROTOCOL}://${DOMAIN}${RESET}"
echo -e "  API:         ${BOLD}${PROTOCOL}://api-${DOMAIN}${RESET}"
echo -e "  Install dir: ${INSTALL_DIR}"
echo ""
echo -e "  Useful commands:"
echo -e "    ${BOLD}cd ${INSTALL_DIR} && docker compose logs -f${RESET}"
echo -e "    ${BOLD}docker compose ps${RESET}"
echo -e "    ${BOLD}docker compose restart backend${RESET}"
echo ""
echo -e "  ${YELLOW}First run:${RESET} visit ${PROTOCOL}://${DOMAIN}/setup to create your admin account."
echo ""
echo -e "  ${BLUE}Static sites:${RESET} the nginx-static container is running and ready."
echo -e "    Deploy a static site and add a custom domain — Traefik will route it automatically."
echo ""
