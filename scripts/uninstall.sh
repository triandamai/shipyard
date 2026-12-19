#!/usr/bin/env bash
# ─────────────────────────────────────────────────────────────────────────────
#  Shipyard — Uninstall Script
#
#  Stops and removes Shipyard services, containers, networks, and optionally
#  persistent data, Docker Swarm membership, Shipyard images, and gVisor.
#
#  Usage:
#    Interactive (recommended):
#      curl -fsSL https://<your-shipyard>/uninstall.sh | sudo bash
#
#    Non-interactive manager uninstall (keep data):
#      sudo bash uninstall.sh --yes --keep-data
#
#    Full manager purge (DESTRUCTIVE — deletes all databases, certs & data):
#      sudo bash uninstall.sh --yes --purge-data --leave-swarm --remove-images
#
#    Worker node uninstall:
#      sudo bash uninstall.sh --worker --yes
# ─────────────────────────────────────────────────────────────────────────────
set -euo pipefail

# ── Colors ────────────────────────────────────────────────────────────────────
RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[1;33m'
BLUE='\033[0;34m'; BOLD='\033[1m'; RESET='\033[0m'

info()    { echo -e "${BLUE}[INFO]${RESET}  $*"; }
success() { echo -e "${GREEN}[OK]${RESET}    $*"; }
warn()    { echo -e "${YELLOW}[WARN]${RESET}  $*"; }
error()   { echo -e "${RED}[ERROR]${RESET} $*" >&2; exit 1; }
step()    { echo -e "\n${BOLD}── $* ──${RESET}"; }

# ── Defaults ──────────────────────────────────────────────────────────────────
INSTALL_DIR="/opt/shipyard"
WORKER_MODE=0
KEEP_DATA=0
PURGE_DATA=0
LEAVE_SWARM=0
REMOVE_IMAGES=0
REMOVE_GVISOR=0
ASSUME_YES=0
DRY_RUN=0

usage() {
    cat <<EOF
Usage: $(basename "$0") [OPTIONS]

Uninstall Shipyard from a manager or worker VPS.

Options:
  --dir <PATH>      Shipyard install directory (default: /opt/shipyard)
  --worker          Uninstall a worker node only (leaves Docker Swarm + optional cleanup)
  --keep-data       Keep Docker volumes and install directory (default when interactive)
  --purge-data      Delete Docker volumes and install directory (DESTRUCTIVE)
  --leave-swarm     Leave Docker Swarm (docker swarm leave --force)
  --remove-images   Remove Shipyard Docker images (triandamai827/shipyard-*)
  --remove-gvisor   Remove gVisor binaries (runsc, containerd-shim-runsc-v1)
  -y, --yes         Skip interactive confirmation prompts
  --dry-run         Print actions without modifying anything (no root required)
  -h, --help        Show this help message and exit

Examples:
  sudo bash uninstall.sh --dry-run --yes --keep-data
  sudo bash uninstall.sh --yes --purge-data --leave-swarm --remove-images
  sudo bash uninstall.sh --worker --yes
EOF
}

# ── Parse arguments ───────────────────────────────────────────────────────────
while [[ $# -gt 0 ]]; do
    case "$1" in
        --dir)
            [[ $# -ge 2 ]] || error "--dir requires a path argument"
            INSTALL_DIR="$2"
            shift 2
            ;;
        --dir=*)
            INSTALL_DIR="${1#*=}"
            shift
            ;;
        --worker)         WORKER_MODE=1; shift ;;
        --keep-data)      KEEP_DATA=1; shift ;;
        --purge-data)     PURGE_DATA=1; shift ;;
        --leave-swarm)    LEAVE_SWARM=1; shift ;;
        --remove-images)  REMOVE_IMAGES=1; shift ;;
        --remove-gvisor)  REMOVE_GVISOR=1; shift ;;
        -y|--yes)         ASSUME_YES=1; shift ;;
        --dry-run)        DRY_RUN=1; shift ;;
        -h|--help)        usage; exit 0 ;;
        *)                error "Unknown option: $1 (run with --help for usage)" ;;
    esac
done

if [[ "${KEEP_DATA}" -eq 1 && "${PURGE_DATA}" -eq 1 ]]; then
    error "Cannot pass both --keep-data and --purge-data."
fi

# ── Helpers ───────────────────────────────────────────────────────────────────
read_input() {
    local prompt="$1"
    local var_name="$2"
    local default_val="${3:-}"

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

    printf -v "${var_name}" '%s' "${val}"
}

is_yes() {
    local v="${1:-n}"
    [[ "${v}" == "y" || "${v}" == "Y" || "${v}" == "yes" || "${v}" == "YES" || "${v}" == "Yes" ]]
}

run_cmd() {
    if [[ "${DRY_RUN}" -eq 1 ]]; then
        echo -e "${YELLOW}[dry-run]${RESET} $*"
        return 0
    fi
    "$@"
}

validate_install_dir() {
    local dir="${1%/}"
    [[ -n "${dir}" ]] || error "Refusing to delete empty install directory."
    [[ "${dir}" == /* ]] || error "Install directory must be an absolute path: ${dir}"
    case "${dir}" in
        /|/opt|/var|/etc|/home|/root|/usr|/bin|/sbin|/lib|/lib64|/tmp|/boot|/dev|/proc|/sys)
            error "Refusing to delete unsafe directory: ${dir}"
            ;;
    esac
}

remove_gvisor() {
    step "Removing gVisor (runsc)"
    if [[ "${DRY_RUN}" -eq 1 ]]; then
        echo -e "${YELLOW}[dry-run]${RESET} rm -f /usr/local/bin/runsc /usr/local/bin/containerd-shim-runsc-v1"
        warn "Remember to remove the \"runsc\" runtime entry from /etc/docker/daemon.json and run: systemctl restart docker"
        return 0
    fi
    rm -f /usr/local/bin/runsc /usr/local/bin/containerd-shim-runsc-v1
    success "Removed gVisor binaries from /usr/local/bin/"
    warn "If \"runsc\" is configured in /etc/docker/daemon.json, remove that entry and run: systemctl restart docker"
}

remove_shipyard_images() {
    step "Removing Shipyard Docker images"
    if [[ "${DRY_RUN}" -eq 1 ]]; then
        echo -e "${YELLOW}[dry-run]${RESET} docker images --format '{{.Repository}}:{{.Tag}}' | grep '^triandamai827/shipyard-' | xargs -r docker rmi -f"
        return 0
    fi
    if ! command -v docker &>/dev/null; then
        warn "Docker not found — skipping image removal."
        return 0
    fi
    local imgs
    imgs=$(docker images --format '{{.Repository}}:{{.Tag}}' 2>/dev/null | grep '^triandamai827/shipyard-' || true)
    if [[ -n "${imgs}" ]]; then
        echo "${imgs}" | xargs -r docker rmi -f || true
        success "Removed Shipyard Docker images"
    else
        info "No triandamai827/shipyard-* images found."
    fi
}

# ── Root check ────────────────────────────────────────────────────────────────
if [[ "${DRY_RUN}" -eq 0 && $EUID -ne 0 ]]; then
    error "Please run as root: sudo bash uninstall.sh (or pass --dry-run to preview)"
fi

# ── Banner ────────────────────────────────────────────────────────────────────
echo -e "${BOLD}"
echo "  Shipyard Uninstaller"
echo -e "${RESET}"
if [[ "${DRY_RUN}" -eq 1 ]]; then
    warn "Dry-run mode enabled — no changes will be made."
fi
if [[ "${WORKER_MODE}" -eq 1 ]]; then
    info "Mode: worker node"
else
    info "Mode: manager node (dir: ${INSTALL_DIR})"
fi

# ── Interactive prompts ───────────────────────────────────────────────────────
if [[ "${ASSUME_YES}" -eq 0 ]]; then
    CONFIRM=""
    read_input "Proceed with uninstalling Shipyard? [y/N]: " CONFIRM "n"
    if ! is_yes "${CONFIRM}"; then
        info "Aborted. Nothing was changed."
        exit 0
    fi

    if [[ "${WORKER_MODE}" -eq 0 && "${KEEP_DATA}" -eq 0 && "${PURGE_DATA}" -eq 0 ]]; then
        PURGE_ANS=""
        read_input "Also delete persistent volumes and ${INSTALL_DIR}? (DESTRUCTIVE) [y/N]: " PURGE_ANS "n"
        if is_yes "${PURGE_ANS}"; then
            PURGE_DATA=1
        else
            KEEP_DATA=1
        fi
    fi

    if [[ "${WORKER_MODE}" -eq 0 && "${LEAVE_SWARM}" -eq 0 ]]; then
        SWARM_ANS=""
        read_input "Leave Docker Swarm on this host? [y/N]: " SWARM_ANS "n"
        if is_yes "${SWARM_ANS}"; then
            LEAVE_SWARM=1
        fi
    fi

    if [[ "${REMOVE_IMAGES}" -eq 0 ]]; then
        IMG_ANS=""
        read_input "Remove Shipyard Docker images (triandamai827/shipyard-*)? [y/N]: " IMG_ANS "n"
        if is_yes "${IMG_ANS}"; then
            REMOVE_IMAGES=1
        fi
    fi
else
    if [[ "${WORKER_MODE}" -eq 0 && "${KEEP_DATA}" -eq 0 && "${PURGE_DATA}" -eq 0 ]]; then
        KEEP_DATA=1
    fi
fi

# ── Worker uninstall ──────────────────────────────────────────────────────────
if [[ "${WORKER_MODE}" -eq 1 ]]; then
    step "Leaving Docker Swarm"
    if [[ "${DRY_RUN}" -eq 1 ]]; then
        echo -e "${YELLOW}[dry-run]${RESET} docker swarm leave --force"
    elif command -v docker &>/dev/null; then
        docker swarm leave --force 2>/dev/null || warn "Node is not part of an active Swarm."
        success "Left Docker Swarm"
    else
        warn "Docker not found — skipping swarm leave."
    fi

    if [[ "${REMOVE_IMAGES}" -eq 1 ]]; then
        remove_shipyard_images
    fi

    if [[ "${REMOVE_GVISOR}" -eq 1 ]]; then
        remove_gvisor
    fi

    echo ""
    success "Worker node cleanup complete."
    exit 0
fi

# ── Manager uninstall ─────────────────────────────────────────────────────────
if [[ "${PURGE_DATA}" -eq 1 ]]; then
    validate_install_dir "${INSTALL_DIR}"
fi

# 1. Remove Swarm services deployed by Shipyard
step "Removing Shipyard Swarm services"
if [[ "${DRY_RUN}" -eq 1 ]]; then
    echo -e "${YELLOW}[dry-run]${RESET} docker service ls --filter 'label=platform.managed=true' -q | xargs -r docker service rm"
    echo -e "${YELLOW}[dry-run]${RESET} docker service ls --filter 'label=shipyard.managed=true' -q | xargs -r docker service rm"
    echo -e "${YELLOW}[dry-run]${RESET} docker service rm shipyard-node-metrics"
    echo -e "${YELLOW}[dry-run]${RESET} docker service ls --filter 'name=shipyard-edge-' -q | xargs -r docker service rm"
elif command -v docker &>/dev/null; then
    docker service ls --filter "label=platform.managed=true" -q 2>/dev/null | xargs -r docker service rm || true
    docker service ls --filter "label=shipyard.managed=true" -q 2>/dev/null | xargs -r docker service rm || true
    docker service rm shipyard-node-metrics 2>/dev/null || true
    docker service ls --filter "name=shipyard-edge-" -q 2>/dev/null | xargs -r docker service rm || true
    success "Swarm services removed"
else
    warn "Docker not found — skipping Swarm service removal."
fi

# 2. Stop Docker Compose stack
step "Stopping Shipyard Compose stack"
if [[ "${DRY_RUN}" -eq 1 ]]; then
    if [[ "${PURGE_DATA}" -eq 1 ]]; then
        echo -e "${YELLOW}[dry-run]${RESET} (cd ${INSTALL_DIR} && docker compose down -v)"
    else
        echo -e "${YELLOW}[dry-run]${RESET} (cd ${INSTALL_DIR} && docker compose down)"
    fi
elif [[ -f "${INSTALL_DIR}/docker-compose.yml" ]]; then
    if [[ "${PURGE_DATA}" -eq 1 ]]; then
        (cd "${INSTALL_DIR}" && docker compose down -v) || true
    else
        (cd "${INSTALL_DIR}" && docker compose down) || true
    fi
    success "Compose stack stopped"
else
    warn "No docker-compose.yml found at ${INSTALL_DIR} — skipping compose down."
fi

# 3. Remove any stray core Shipyard containers
step "Removing stray Shipyard containers"
CORE_CONTAINERS=(
    shipyard-backend
    shipyard-frontend
    shipyard-postgres
    shipyard-redis
    shipyard-mqtt
    shipyard-traefik
    shipyard-nginx-static
    shipyard-updater
)
if [[ "${DRY_RUN}" -eq 1 ]]; then
    echo -e "${YELLOW}[dry-run]${RESET} docker rm -f ${CORE_CONTAINERS[*]}"
elif command -v docker &>/dev/null; then
    docker rm -f "${CORE_CONTAINERS[@]}" 2>/dev/null || true
    success "Core containers removed"
fi

# 4. Optional data purge (volumes + INSTALL_DIR)
if [[ "${PURGE_DATA}" -eq 1 ]]; then
    step "Purging persistent volumes and ${INSTALL_DIR}"
    CORE_VOLUMES=(
        shipyard_postgres_data
        shipyard_redis_data
        shipyard_rmqtt_data
        shipyard_traefik_certs
    )
    if [[ "${DRY_RUN}" -eq 1 ]]; then
        echo -e "${YELLOW}[dry-run]${RESET} docker volume rm ${CORE_VOLUMES[*]}"
        echo -e "${YELLOW}[dry-run]${RESET} rm -rf ${INSTALL_DIR}"
    else
        if command -v docker &>/dev/null; then
            docker volume rm "${CORE_VOLUMES[@]}" 2>/dev/null || true
        fi
        if [[ -d "${INSTALL_DIR}" ]]; then
            rm -rf "${INSTALL_DIR}"
        fi
        success "Persistent volumes and ${INSTALL_DIR} removed"
    fi
else
    info "Preserving Docker volumes and ${INSTALL_DIR} (--keep-data)."
fi

# 5. Remove Shipyard networks
step "Removing Shipyard networks"
if [[ "${DRY_RUN}" -eq 1 ]]; then
    echo -e "${YELLOW}[dry-run]${RESET} docker network rm platform_proxy shipyard_internal"
elif command -v docker &>/dev/null; then
    docker network rm platform_proxy shipyard_internal 2>/dev/null || true
    success "Networks removed"
fi

# 6. Optional: leave Docker Swarm
if [[ "${LEAVE_SWARM}" -eq 1 ]]; then
    step "Leaving Docker Swarm"
    if [[ "${DRY_RUN}" -eq 1 ]]; then
        echo -e "${YELLOW}[dry-run]${RESET} docker swarm leave --force"
    elif command -v docker &>/dev/null; then
        docker swarm leave --force 2>/dev/null || warn "Host is not part of an active Swarm."
        success "Left Docker Swarm"
    fi
fi

# 7. Optional: remove Shipyard images
if [[ "${REMOVE_IMAGES}" -eq 1 ]]; then
    remove_shipyard_images
fi

# 8. Optional: remove gVisor
if [[ "${REMOVE_GVISOR}" -eq 1 ]]; then
    remove_gvisor
fi

echo ""
if [[ "${DRY_RUN}" -eq 1 ]]; then
    success "Dry-run complete — no changes were made."
else
    success "Shipyard uninstall complete."
fi
