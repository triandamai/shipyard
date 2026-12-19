#!/usr/bin/env bash
# Shipyard patch script — safe to run on a live installation.
# Preserves live domains from Traefik config, adds missing .env vars & routers,
# refreshes update.sh, and optionally upgrades images to the latest release.
set -euo pipefail

RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[1;33m'
BLUE='\033[0;34m'; BOLD='\033[1m'; RESET='\033[0m'

info()    { echo -e "${BLUE}[INFO]${RESET}  $*"; }
success() { echo -e "${GREEN}[OK]${RESET}    $*"; }
warn()    { echo -e "${YELLOW}[WARN]${RESET}  $*"; }
error()   { echo -e "${RED}[ERROR]${RESET} $*" >&2; exit 1; }

INSTALL_DIR="/opt/shipyard"
ENV_FILE="${INSTALL_DIR}/.env"
UPDATE_SCRIPT="${INSTALL_DIR}/update.sh"
TRAEFIK_DYNAMIC="${INSTALL_DIR}/traefik/dynamic/shipyard.yml"

TARGET_TAG=""
RUN_IMAGE_UPDATE="true"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --tag)
            [[ $# -ge 2 ]] || error "--tag requires a value (e.g. 0.0.57, newest, edge)"
            TARGET_TAG="$2"
            shift 2
            ;;
        --tag=*)
            TARGET_TAG="${1#*=}"
            shift
            ;;
        --no-update|--config-only)
            RUN_IMAGE_UPDATE="false"
            shift
            ;;
        -h|--help)
            cat <<'USAGE'
Usage: sudo bash patch.sh [options]

Options:
  --tag <ver|newest|edge>   Pin Shipyard images to a specific tag (default: latest stable, or keep edge)
  --no-update               Only patch .env, update.sh, and Traefik config; do not pull/restart images
  --config-only             Alias for --no-update
  -h, --help                Show this help message
USAGE
            exit 0
            ;;
        *)
            error "Unknown option: $1 (try --help)"
            ;;
    esac
done

[[ $EUID -ne 0 ]] && error "Please run as root: sudo bash patch.sh"
[[ -f "${ENV_FILE}" ]] || error "No .env found at ${ENV_FILE} — is Shipyard installed?"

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
        warn "gVisor download/verification failed — falling back to the standard runtime (runc) in .env. Install manually later: https://gvisor.dev/docs/user_guide/install/"
        sed -i "s/^SHIPYARD__SANDBOX__RUNTIME_CLASS=.*/SHIPYARD__SANDBOX__RUNTIME_CLASS=runc/" "${ENV_FILE}"
        return 1
    fi
    rm -rf "${gv_tmp}"

    /usr/local/bin/runsc install
    systemctl restart docker
    sleep 2

    if docker info --format '{{json .Runtimes}}' 2>/dev/null | grep -q '"runsc"'; then
        success "gVisor (runsc) installed and registered with Docker"
    else
        warn "gVisor install ran but 'runsc' does not appear in 'docker info' — falling back to the standard runtime (runc) in .env. Check /etc/docker/daemon.json manually."
        sed -i "s/^SHIPYARD__SANDBOX__RUNTIME_CLASS=.*/SHIPYARD__SANDBOX__RUNTIME_CLASS=runc/" "${ENV_FILE}"
    fi
}

# ── Source existing .env ───────────────────────────────────────────────────────
set -a; source "${ENV_FILE}"; set +a

# ── Interactive prompt helper ──────────────────────────────────────────────────
# Usage: prompt_input "Prompt text: " VAR_NAME "default_value"
# Reads from /dev/tty so it works even when the script is piped via curl | bash.
prompt_input() {
    local prompt="$1"
    local var_name="$2"
    local default="$3"
    local input=""
    if [[ -t 0 ]]; then
        read -rp "${prompt}" input
    elif [[ -c /dev/tty ]]; then
        read -rp "${prompt}" input < /dev/tty
    fi
    [[ -z "${input}" ]] && input="${default}"
    printf -v "${var_name}" '%s' "${input}"
}

# ── Append missing env vars ────────────────────────────────────────────────────
info "Checking .env for missing vars..."

append_if_missing() {
    local key="$1"
    local value="$2"
    if ! grep -qE "^${key}=" "${ENV_FILE}"; then
        echo "${key}=${value}" >> "${ENV_FILE}"
        success "Added ${key} to .env"
    else
        info "${key} already set — skipping"
    fi
}

upsert_env() {
    local key="$1"
    local value="$2"
    local tmp
    tmp=$(mktemp)
    if grep -qE "^${key}=" "${ENV_FILE}"; then
        awk -v k="${key}" -v v="${value}" '
            index($0, k "=") == 1 { print k "=" v; next }
            { print }
        ' "${ENV_FILE}" > "${tmp}"
        mv "${tmp}" "${ENV_FILE}"
    else
        rm -f "${tmp}"
        echo "${key}=${value}" >> "${ENV_FILE}"
    fi
}

# Read Host(`...`) for a named router from an existing Traefik dynamic YAML file.
extract_router_host() {
    local file="$1"
    local router="$2"
    [[ -f "${file}" ]] || return 0
    awk -v target="${router}:" '
        /^[[:space:]]*routers:[[:space:]]*$/ { in_routers = 1; next }
        in_routers && /^  [^[:space:]#]/ { in_routers = 0; in_target = 0 }
        in_routers && $1 == target { in_target = 1; next }
        in_target && /^    [^[:space:]#]/ { in_target = 0 }
        in_target && /Host\(`/ {
            s = $0
            sub(/^.*Host\(`/, "", s)
            sub(/`\).*$/, "", s)
            if (s != "" && s !~ /[\*\+]/) {
                print s
                exit
            }
        }
    ' "${file}"
}

# Prefer live hostnames from existing shipyard.yml so custom/migrated domains
# are never overwritten by stale .env values.
EXISTING_FRONTEND_DOMAIN=$(extract_router_host "${TRAEFIK_DYNAMIC}" "shipyard-frontend" || true)
EXISTING_API_DOMAIN=$(extract_router_host "${TRAEFIK_DYNAMIC}" "shipyard-api" || true)
EXISTING_REGISTRY_DOMAIN=$(extract_router_host "${TRAEFIK_DYNAMIC}" "shipyard-registry" || true)

if [[ -n "${EXISTING_FRONTEND_DOMAIN}" && "${DOMAIN:-}" != "${EXISTING_FRONTEND_DOMAIN}" ]]; then
    info "Preserving live DOMAIN='${EXISTING_FRONTEND_DOMAIN}' from ${TRAEFIK_DYNAMIC}"
    upsert_env "DOMAIN" "${EXISTING_FRONTEND_DOMAIN}"
    DOMAIN="${EXISTING_FRONTEND_DOMAIN}"
fi
if [[ -n "${EXISTING_API_DOMAIN}" && "${SHIPYARD__API_DOMAIN:-}" != "${EXISTING_API_DOMAIN}" ]]; then
    info "Preserving live SHIPYARD__API_DOMAIN='${EXISTING_API_DOMAIN}' from ${TRAEFIK_DYNAMIC}"
    upsert_env "SHIPYARD__API_DOMAIN" "${EXISTING_API_DOMAIN}"
    SHIPYARD__API_DOMAIN="${EXISTING_API_DOMAIN}"
fi
if [[ -n "${EXISTING_REGISTRY_DOMAIN}" && "${SHIPYARD__REGISTRY__HOSTNAME:-}" != "${EXISTING_REGISTRY_DOMAIN}" ]]; then
    info "Preserving live SHIPYARD__REGISTRY__HOSTNAME='${EXISTING_REGISTRY_DOMAIN}' from ${TRAEFIK_DYNAMIC}"
    upsert_env "SHIPYARD__REGISTRY__HOSTNAME" "${EXISTING_REGISTRY_DOMAIN}"
    SHIPYARD__REGISTRY__HOSTNAME="${EXISTING_REGISTRY_DOMAIN}"
fi

# Derive DOCKERHUB_USERNAME from existing BACKEND_IMAGE if available.
EXISTING_BACKEND_IMAGE="${BACKEND_IMAGE:-}"
DOCKERHUB_USER=""
if [[ -n "${EXISTING_BACKEND_IMAGE}" ]]; then
    DOCKERHUB_USER=$(echo "${EXISTING_BACKEND_IMAGE}" | cut -d/ -f1)
fi
DOCKERHUB_USER="${DOCKERHUB_USER:-triandamai827}"

TAG_VALUE="${TAG:-latest}"

append_if_missing "SHIPYARD__TRAEFIK__DYNAMIC_CONFIG_DIR" "/etc/traefik/dynamic"
append_if_missing "EDGE_RUNTIME_IMAGE" "${DOCKERHUB_USER}/shipyard-edge-runtime:${TAG_VALUE}"
# SHIPYARD__EDGE_FUNCTIONS__RUNTIME_IMAGE is what the backend reads for create_runtime_service.
# EDGE_RUNTIME_IMAGE (no prefix) is only used by update.sh for docker pull / swarm update.
append_if_missing "SHIPYARD__EDGE_FUNCTIONS__RUNTIME_IMAGE" "${DOCKERHUB_USER}/shipyard-edge-runtime:${TAG_VALUE}"
append_if_missing "SHIPYARD__EDGE_FUNCTIONS__RUNTIME_SECRET" "$(openssl rand -hex 24)"
append_if_missing "SCRIPTS_URL" ""

# Sandbox apps (in-browser code editor + live preview). Defaults match the
# backend's own built-in defaults (disabled, standard runtime) — this only
# makes them visible/discoverable in .env, it never force-enables the
# feature on an existing deployment. To turn it on, edit these three values
# and restart the backend: set ENABLED=true, point PREVIEW_BASE_DOMAIN at a
# domain you control with wildcard DNS pointed at this host, and (only if
# gVisor is installed here) set RUNTIME_CLASS=runsc for stronger isolation.
append_if_missing "SHIPYARD__SANDBOX__ENABLED" "false"
append_if_missing "SHIPYARD__SANDBOX__PREVIEW_BASE_DOMAIN" "apps-${DOMAIN:-example.com}"
append_if_missing "SHIPYARD__SANDBOX__RUNTIME_CLASS" "runc"

# If this deployment already wants gVisor (set here or in an earlier manual
# edit), make sure it's actually installed — this is what silently breaks
# sandbox apps with "unknown or invalid runtime name: runsc" otherwise.
if [[ "${SHIPYARD__SANDBOX__RUNTIME_CLASS:-runc}" == "runsc" ]]; then
    ensure_gvisor_installed || true
fi

# API URL used by edge runtime Swarm services on worker nodes to reach the backend.
# Worker nodes can't resolve the container name 'shipyard-backend' — must use Traefik.
DETECTED_PROTOCOL="${PROTOCOL:-https}"
DETECTED_DOMAIN="${DOMAIN:-}"

# ── New vars introduced in registry refactor ───────────────────────────────────
# Prompt for API and registry domains if not already set.
# Skip the prompt if the var is already present in .env (idempotent re-runs).

NEEDS_API_DOMAIN=false
NEEDS_REGISTRY_DOMAIN=false
grep -qE "^SHIPYARD__API_DOMAIN=" "${ENV_FILE}"       || NEEDS_API_DOMAIN=true
grep -qE "^SHIPYARD__REGISTRY__HOSTNAME=" "${ENV_FILE}" || NEEDS_REGISTRY_DOMAIN=true

if [[ "${NEEDS_API_DOMAIN}" == "true" || "${NEEDS_REGISTRY_DOMAIN}" == "true" ]]; then
    echo ""
    info "New domains are required for this patch."
    echo -e "  Current app domain: ${BOLD}${DETECTED_DOMAIN:-<unknown>}${RESET}"
    echo ""
fi

if [[ "${NEEDS_API_DOMAIN}" == "true" ]]; then
    PATCH_API_DOMAIN=""
    prompt_input "  API domain (e.g. api.${DETECTED_DOMAIN:-example.com}) [api-${DETECTED_DOMAIN:-example.com}]: " \
        PATCH_API_DOMAIN "api-${DETECTED_DOMAIN:-example.com}"
    [[ -n "${PATCH_API_DOMAIN}" ]] || error "API domain is required."
    echo "SHIPYARD__API_DOMAIN=${PATCH_API_DOMAIN}" >> "${ENV_FILE}"
    success "Added SHIPYARD__API_DOMAIN=${PATCH_API_DOMAIN}"
else
    PATCH_API_DOMAIN="${SHIPYARD__API_DOMAIN:-}"
    info "SHIPYARD__API_DOMAIN already set to '${PATCH_API_DOMAIN}' — skipping"
fi

if [[ "${NEEDS_REGISTRY_DOMAIN}" == "true" ]]; then
    PATCH_REGISTRY_DOMAIN=""
    prompt_input "  Registry domain (e.g. registry.${DETECTED_DOMAIN:-example.com}) [registry.${DETECTED_DOMAIN:-example.com}]: " \
        PATCH_REGISTRY_DOMAIN "registry.${DETECTED_DOMAIN:-example.com}"
    [[ -n "${PATCH_REGISTRY_DOMAIN}" ]] || error "Registry domain is required."
    echo "SHIPYARD__REGISTRY__HOSTNAME=${PATCH_REGISTRY_DOMAIN}" >> "${ENV_FILE}"
    success "Added SHIPYARD__REGISTRY__HOSTNAME=${PATCH_REGISTRY_DOMAIN}"
else
    PATCH_REGISTRY_DOMAIN="${SHIPYARD__REGISTRY__HOSTNAME:-}"
    info "SHIPYARD__REGISTRY__HOSTNAME already set to '${PATCH_REGISTRY_DOMAIN}' — skipping"
fi

# ── Registry storage backend ───────────────────────────────────────────────────
NEEDS_REGISTRY_STORAGE=false
grep -qE "^SHIPYARD__REGISTRY__STORAGE=" "${ENV_FILE}" || NEEDS_REGISTRY_STORAGE=true

if [[ "${NEEDS_REGISTRY_STORAGE}" == "true" ]]; then
    echo ""
    info "Configure the artifact registry storage backend."
    echo -e "  ${BOLD}local${RESET}  — store artifacts on this server's disk (default, simplest)"
    echo -e "  ${BOLD}s3${RESET}     — store artifacts in an S3-compatible bucket (AWS S3, MinIO, R2 …)"
    echo ""
    REGISTRY_STORAGE_INPUT=""
    prompt_input "  Storage backend [local]: " REGISTRY_STORAGE_INPUT "local"
    case "${REGISTRY_STORAGE_INPUT}" in
        s3|S3)
            REGISTRY_STORAGE_INPUT="s3"
            echo ""
            info "Enter S3 credentials. Leave endpoint blank to use AWS S3."

            REGISTRY_S3_ENDPOINT=""
            prompt_input "  S3 endpoint URL (blank = AWS S3, e.g. https://s3.amazonaws.com): " \
                REGISTRY_S3_ENDPOINT ""

            REGISTRY_S3_BUCKET=""
            while [[ -z "${REGISTRY_S3_BUCKET}" ]]; do
                prompt_input "  S3 bucket name: " REGISTRY_S3_BUCKET ""
                [[ -z "${REGISTRY_S3_BUCKET}" ]] && warn "Bucket name is required."
            done

            REGISTRY_S3_ACCESS_KEY=""
            while [[ -z "${REGISTRY_S3_ACCESS_KEY}" ]]; do
                prompt_input "  S3 access key ID: " REGISTRY_S3_ACCESS_KEY ""
                [[ -z "${REGISTRY_S3_ACCESS_KEY}" ]] && warn "Access key is required."
            done

            REGISTRY_S3_SECRET_KEY=""
            while [[ -z "${REGISTRY_S3_SECRET_KEY}" ]]; do
                prompt_input "  S3 secret access key: " REGISTRY_S3_SECRET_KEY ""
                [[ -z "${REGISTRY_S3_SECRET_KEY}" ]] && warn "Secret key is required."
            done

            REGISTRY_S3_REGION=""
            prompt_input "  S3 region [us-east-1]: " REGISTRY_S3_REGION "us-east-1"
            [[ -z "${REGISTRY_S3_REGION}" ]] && REGISTRY_S3_REGION="us-east-1"

            echo "SHIPYARD__REGISTRY__STORAGE=s3"             >> "${ENV_FILE}"
            echo "SHIPYARD__REGISTRY__S3_BUCKET=${REGISTRY_S3_BUCKET}"         >> "${ENV_FILE}"
            echo "SHIPYARD__REGISTRY__S3_ACCESS_KEY=${REGISTRY_S3_ACCESS_KEY}" >> "${ENV_FILE}"
            echo "SHIPYARD__REGISTRY__S3_SECRET_KEY=${REGISTRY_S3_SECRET_KEY}" >> "${ENV_FILE}"
            echo "SHIPYARD__REGISTRY__S3_REGION=${REGISTRY_S3_REGION}"         >> "${ENV_FILE}"
            if [[ -n "${REGISTRY_S3_ENDPOINT}" ]]; then
                echo "SHIPYARD__REGISTRY__S3_ENDPOINT=${REGISTRY_S3_ENDPOINT}" >> "${ENV_FILE}"
            fi
            success "Registry storage set to S3 (bucket: ${REGISTRY_S3_BUCKET})"
            ;;
        *)
            echo "SHIPYARD__REGISTRY__STORAGE=local" >> "${ENV_FILE}"
            success "Registry storage set to local disk"
            ;;
    esac
else
    info "SHIPYARD__REGISTRY__STORAGE already set to '${SHIPYARD__REGISTRY__STORAGE:-local}' — skipping"
    # If storage is s3, also fill in any missing S3 vars interactively.
    if [[ "${SHIPYARD__REGISTRY__STORAGE:-local}" == "s3" ]]; then
        MISSING_S3=false
        grep -qE "^SHIPYARD__REGISTRY__S3_BUCKET="      "${ENV_FILE}" || MISSING_S3=true
        grep -qE "^SHIPYARD__REGISTRY__S3_ACCESS_KEY="  "${ENV_FILE}" || MISSING_S3=true
        grep -qE "^SHIPYARD__REGISTRY__S3_SECRET_KEY="  "${ENV_FILE}" || MISSING_S3=true
        if [[ "${MISSING_S3}" == "true" ]]; then
            echo ""
            warn "Registry storage is s3 but some S3 credentials are missing. Prompting now."
            if ! grep -qE "^SHIPYARD__REGISTRY__S3_ENDPOINT=" "${ENV_FILE}"; then
                REGISTRY_S3_ENDPOINT=""
                prompt_input "  S3 endpoint URL (blank = AWS S3): " REGISTRY_S3_ENDPOINT ""
                [[ -n "${REGISTRY_S3_ENDPOINT}" ]] && echo "SHIPYARD__REGISTRY__S3_ENDPOINT=${REGISTRY_S3_ENDPOINT}" >> "${ENV_FILE}"
            fi
            if ! grep -qE "^SHIPYARD__REGISTRY__S3_BUCKET=" "${ENV_FILE}"; then
                REGISTRY_S3_BUCKET=""
                while [[ -z "${REGISTRY_S3_BUCKET}" ]]; do
                    prompt_input "  S3 bucket name: " REGISTRY_S3_BUCKET ""
                    [[ -z "${REGISTRY_S3_BUCKET}" ]] && warn "Bucket name is required."
                done
                echo "SHIPYARD__REGISTRY__S3_BUCKET=${REGISTRY_S3_BUCKET}" >> "${ENV_FILE}"
            fi
            if ! grep -qE "^SHIPYARD__REGISTRY__S3_ACCESS_KEY=" "${ENV_FILE}"; then
                REGISTRY_S3_ACCESS_KEY=""
                while [[ -z "${REGISTRY_S3_ACCESS_KEY}" ]]; do
                    prompt_input "  S3 access key ID: " REGISTRY_S3_ACCESS_KEY ""
                    [[ -z "${REGISTRY_S3_ACCESS_KEY}" ]] && warn "Access key is required."
                done
                echo "SHIPYARD__REGISTRY__S3_ACCESS_KEY=${REGISTRY_S3_ACCESS_KEY}" >> "${ENV_FILE}"
            fi
            if ! grep -qE "^SHIPYARD__REGISTRY__S3_SECRET_KEY=" "${ENV_FILE}"; then
                REGISTRY_S3_SECRET_KEY=""
                while [[ -z "${REGISTRY_S3_SECRET_KEY}" ]]; do
                    prompt_input "  S3 secret access key: " REGISTRY_S3_SECRET_KEY ""
                    [[ -z "${REGISTRY_S3_SECRET_KEY}" ]] && warn "Secret key is required."
                done
                echo "SHIPYARD__REGISTRY__S3_SECRET_KEY=${REGISTRY_S3_SECRET_KEY}" >> "${ENV_FILE}"
            fi
            if ! grep -qE "^SHIPYARD__REGISTRY__S3_REGION=" "${ENV_FILE}"; then
                REGISTRY_S3_REGION=""
                prompt_input "  S3 region [us-east-1]: " REGISTRY_S3_REGION "us-east-1"
                [[ -z "${REGISTRY_S3_REGION}" ]] && REGISTRY_S3_REGION="us-east-1"
                echo "SHIPYARD__REGISTRY__S3_REGION=${REGISTRY_S3_REGION}" >> "${ENV_FILE}"
            fi
        fi
    fi
fi

# SHIPYARD__EDGE_FUNCTIONS__RUNTIME_API_URL: keep aligned with the live API domain.
if [[ -n "${PATCH_API_DOMAIN}" ]]; then
    if [[ -n "${EXISTING_API_DOMAIN}" ]]; then
        upsert_env "SHIPYARD__EDGE_FUNCTIONS__RUNTIME_API_URL" "${DETECTED_PROTOCOL}://${PATCH_API_DOMAIN}"
    else
        append_if_missing "SHIPYARD__EDGE_FUNCTIONS__RUNTIME_API_URL" "${DETECTED_PROTOCOL}://${PATCH_API_DOMAIN}"
    fi
else
    warn "API domain unknown — skipping SHIPYARD__EDGE_FUNCTIONS__RUNTIME_API_URL"
    warn "Add it manually: SHIPYARD__EDGE_FUNCTIONS__RUNTIME_API_URL=https://<api-domain>"
fi

# Re-source so new vars are available below.
set -a; source "${ENV_FILE}"; set +a

# ── Write new update.sh ────────────────────────────────────────────────────────
info "Writing new ${UPDATE_SCRIPT}..."

# If SCRIPTS_URL is set, try fetching the canonical copy first.
FETCHED=""
if [[ -n "${SCRIPTS_URL:-}" ]]; then
    FETCHED=$(curl -fsSL "${SCRIPTS_URL}/update.sh" 2>/dev/null || true)
fi

if [[ -n "${FETCHED}" ]]; then
    echo "${FETCHED}" > "${UPDATE_SCRIPT}"
    success "update.sh fetched from ${SCRIPTS_URL}"
else
    cat > "${UPDATE_SCRIPT}" <<'UPDATE'
#!/usr/bin/env bash
set -euo pipefail
INSTALL_DIR="/opt/shipyard"
cd "${INSTALL_DIR}"
set -a; source "${INSTALL_DIR}/.env"; set +a

# Self-update from landing site if SCRIPTS_URL is configured.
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

# Check gVisor (runsc) is present if the config wants it
if [[ "${SHIPYARD__SANDBOX__RUNTIME_CLASS:-runc}" == "runsc" ]]; then
    if ! docker info --format '{{json .Runtimes}}' 2>/dev/null | grep -q '"runsc"'; then
        echo "[shipyard] WARNING: SHIPYARD__SANDBOX__RUNTIME_CLASS=runsc but gVisor is not"
        echo "[shipyard]          registered with Docker on this host. Sandbox apps will fail"
        echo "[shipyard]          to start until you run 'sudo bash patch.sh' on the host"
        echo "[shipyard]          (not inside this container) to install it."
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
    success "update.sh written from bundled copy"
fi

chmod +x "${UPDATE_SCRIPT}"

# ── Remove old per-domain edge Traefik config files ───────────────────────────
# Edge function domain configs migrated from per-domain files (edge-domain-*.yml)
# to per-service files ({slug}.yml). Old files must be removed or Traefik will
# keep routing on the deleted domains.
OLD_EDGE_FILES=("${INSTALL_DIR}"/traefik/dynamic/edge-domain-*.yml)
if [[ -e "${OLD_EDGE_FILES[0]}" ]]; then
    rm -f "${INSTALL_DIR}"/traefik/dynamic/edge-domain-*.yml
    success "Removed old per-domain edge Traefik config files"
else
    info "No old edge-domain-*.yml files found — skipping"
fi

# Ensure Traefik accessLog JSON is configured for observability
TRAEFIK_STATIC="${INSTALL_DIR}/traefik/traefik.yml"
if [[ -f "${TRAEFIK_STATIC}" ]] && ! grep -q "accessLog" "${TRAEFIK_STATIC}"; then
    info "Enabling Traefik accessLog in ${TRAEFIK_STATIC}..."
    cat >> "${TRAEFIK_STATIC}" <<'EOF'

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
EOF
fi

# Older installs logged every request header (Authorization, Cookie) to
# Traefik's stdout. Switch the accessLog headers block to drop-by-default,
# keeping only User-Agent (app dormancy), traceparent and X-Request-Id.
if [[ -f "${TRAEFIK_STATIC}" ]] && awk '
    /^accessLog:/ { inlog = 1; next }
    /^[^[:space:]#]/ { inlog = 0 }
    inlog && /^    headers:/ { inh = 1; next }
    inlog && inh && /^      defaultMode:[[:space:]]*keep/ { found = 1 }
    END { exit found ? 0 : 1 }
' "${TRAEFIK_STATIC}"; then
    info "Restricting Traefik accessLog header logging in ${TRAEFIK_STATIC} (restart Traefik to apply)..."
    cp "${TRAEFIK_STATIC}" "${TRAEFIK_STATIC}.bak.$(date +%Y%m%d%H%M%S)"
    awk '
        /^accessLog:/ { inlog = 1; print; next }
        /^[^[:space:]#]/ { inlog = 0; inh = 0 }
        inlog && /^    headers:/ { inh = 1; print; next }
        inlog && inh && /^    [^[:space:]]/ { inh = 0 }
        inlog && inh && /^      defaultMode:/ { print "      defaultMode: drop"; next }
        inlog && inh && /^        (User-Agent|traceparent|X-Request-Id):/ { next }
        inlog && inh && /^      names:/ {
            print
            print "        User-Agent: keep"
            print "        traceparent: keep"
            print "        X-Request-Id: keep"
            next
        }
        { print }
    ' "${TRAEFIK_STATIC}" > "${TRAEFIK_STATIC}.tmp"
    # A headers block without a names: list gets one after defaultMode.
    if ! grep -q "^        User-Agent: keep" "${TRAEFIK_STATIC}.tmp"; then
        awk '
            /^accessLog:/ { inlog = 1 }
            /^[^[:space:]#]/ && !/^accessLog:/ { inlog = 0 }
            { print }
            inlog && /^      defaultMode: drop/ {
                print "      names:"
                print "        User-Agent: keep"
                print "        traceparent: keep"
                print "        X-Request-Id: keep"
            }
        ' "${TRAEFIK_STATIC}.tmp" > "${TRAEFIK_STATIC}.tmp2" && mv "${TRAEFIK_STATIC}.tmp2" "${TRAEFIK_STATIC}.tmp"
    fi
    mv "${TRAEFIK_STATIC}.tmp" "${TRAEFIK_STATIC}"
fi

# ── Rewrite shipyard.yml with updated Traefik config ─────────────────────────
# Re-source .env first so the new/preserved vars set above are available.
set -a; source "${ENV_FILE}"; set +a

# Gather the values we need — prefer live values from existing shipyard.yml, then .env.
T_DOMAIN="${EXISTING_FRONTEND_DOMAIN:-${DOMAIN:-}}"
T_API_DOMAIN="${EXISTING_API_DOMAIN:-${PATCH_API_DOMAIN:-${SHIPYARD__API_DOMAIN:-}}}"
[[ -z "${T_API_DOMAIN}" && -n "${T_DOMAIN}" ]] && T_API_DOMAIN="api-${T_DOMAIN}"
T_REGISTRY_DOMAIN="${EXISTING_REGISTRY_DOMAIN:-${PATCH_REGISTRY_DOMAIN:-${SHIPYARD__REGISTRY__HOSTNAME:-}}}"
[[ -z "${T_REGISTRY_DOMAIN}" && -n "${T_DOMAIN}" ]] && T_REGISTRY_DOMAIN="registry.${T_DOMAIN}"
T_ENTRYPOINT_HTTPS="${SHIPYARD__TRAEFIK__ENTRYPOINT_HTTPS:-websecure}"
T_ENTRYPOINT_HTTP="${SHIPYARD__TRAEFIK__ENTRYPOINT_HTTP:-web}"
T_CERT_RESOLVER="${SHIPYARD__TRAEFIK__CERT_RESOLVER:-letsencrypt}"
T_PROTOCOL="${PROTOCOL:-https}"
if [[ "${T_PROTOCOL}" == "https" ]]; then
    T_ROUTER_EP="${T_ENTRYPOINT_HTTPS}"
    T_ROUTER_TLS=$'\n      tls:\n        certResolver: '"${T_CERT_RESOLVER}"
    T_STATIC_EP="${T_ENTRYPOINT_HTTPS}"
    T_STATIC_TLS="      tls: {}"
    T_ANYHOST_ROUTERS=$'    shipyard-integration-anyhost:\n      rule: "PathPrefix(`/openapi/v1/`) || Path(`/openapi/v1`) || Path(`/internal/node-metrics`) || Path(`/api/internal/node-metrics`) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_(int_)?[A-Za-z0-9_-]+`)"\n      priority: 5\n      entryPoints: ['"${T_ENTRYPOINT_HTTPS}"$']\n      service: shipyard-backend\n      tls: {}\n\n    shipyard-integration-anyhost-http:\n      rule: "PathPrefix(`/openapi/v1/`) || Path(`/openapi/v1`) || Path(`/internal/node-metrics`) || Path(`/api/internal/node-metrics`) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_(int_)?[A-Za-z0-9_-]+`)"\n      priority: 5\n      entryPoints: ['"${T_ENTRYPOINT_HTTP}"$']\n      service: shipyard-backend\n'
else
    T_ROUTER_EP="${T_ENTRYPOINT_HTTP}"
    T_ROUTER_TLS=""
    T_STATIC_EP="${T_ENTRYPOINT_HTTP}"
    T_STATIC_TLS=""
    T_ANYHOST_ROUTERS=$'    shipyard-integration-anyhost:\n      rule: "PathPrefix(`/openapi/v1/`) || Path(`/openapi/v1`) || Path(`/internal/node-metrics`) || Path(`/api/internal/node-metrics`) || HeadersRegexp(`Authorization`, `(?i)^Bearer ship_(int_)?[A-Za-z0-9_-]+`)"\n      priority: 5\n      entryPoints: ['"${T_ENTRYPOINT_HTTP}"$']\n      service: shipyard-backend\n'
fi

if [[ -z "${T_DOMAIN}" ]]; then
    warn "DOMAIN not set — skipping shipyard.yml rewrite (Traefik config unchanged)"
elif [[ -z "${T_API_DOMAIN}" || -z "${T_REGISTRY_DOMAIN}" ]]; then
    warn "Could not determine API/registry domain — skipping shipyard.yml rewrite"
else
    info "Rewriting ${TRAEFIK_DYNAMIC} with updated routers (exec-ws, integration, anyhost, registry, API)..."
    # Back up the existing file before overwriting.
    cp "${TRAEFIK_DYNAMIC}" "${TRAEFIK_DYNAMIC}.bak.$(date +%Y%m%d%H%M%S)" 2>/dev/null || true

    cat > "${TRAEFIK_DYNAMIC}" <<TRAEFIK_CONF
http:
  routers:
    shipyard-frontend:
      rule: "Host(\`${T_DOMAIN}\`)"
      entryPoints: [${T_ROUTER_EP}]
      service: shipyard-frontend${T_ROUTER_TLS}

    shipyard-exec-ws:
      rule: "Host(\`${T_DOMAIN}\`) && PathRegexp(\`^/api/projects/[^/]+/services/[^/]+/exec$\`)"
      priority: 100
      entryPoints: [${T_ROUTER_EP}]
      service: shipyard-backend${T_ROUTER_TLS}

    shipyard-integration:
      rule: "Host(\`${T_DOMAIN}\`) && (PathPrefix(\`/mcp\`) || PathPrefix(\`/openapi\`) || PathPrefix(\`/integration\`) || PathPrefix(\`/integrations\`) || (PathPrefix(\`/orgs\`) && PathRegexp(\`/orgs/[^/]+/apps\`)) || HeadersRegexp(\`Authorization\`, \`(?i)^Bearer ship_int_\`))"
      priority: 90
      entryPoints: [${T_ROUTER_EP}]
      service: shipyard-backend${T_ROUTER_TLS}

    shipyard-api:
      rule: "Host(\`${T_API_DOMAIN}\`)"
      entryPoints: [${T_ROUTER_EP}]
      service: shipyard-backend${T_ROUTER_TLS}

    shipyard-registry:
      rule: "Host(\`${T_REGISTRY_DOMAIN}\`)"
      entryPoints: [${T_ROUTER_EP}]
      service: shipyard-backend
      middlewares:
        - shipyard-registry-prefix${T_ROUTER_TLS}

    shipyard-fn-invoke:
      rule: "Host(\`${T_DOMAIN}\`) && PathPrefix(\`/fn/\`)"
      entryPoints: [${T_ROUTER_EP}]
      service: shipyard-backend${T_ROUTER_TLS}

    shipyard-mqtt:
      rule: "Host(\`${T_DOMAIN}\`) && PathPrefix(\`/mqtt\`)"
      entryPoints: [${T_ROUTER_EP}]
      service: shipyard-mqtt
      middlewares:
        - shipyard-mqtt-strip${T_ROUTER_TLS}

${T_ANYHOST_ROUTERS}
    static-sites:
      rule: "HostRegexp(\`.+\`)"
      priority: 1
      entryPoints: [${T_STATIC_EP}]
      service: nginx-static
      middlewares:
        - shipyard-error-pages
${T_STATIC_TLS}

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
TRAEFIK_CONF

    success "shipyard.yml rewritten — Traefik will hot-reload automatically"
    info "  Dashboard domain: ${T_DOMAIN}"
    info "  API domain:       ${T_API_DOMAIN}"
    info "  Registry domain:  ${T_REGISTRY_DOMAIN}"
    info "  Backup saved to:  ${TRAEFIK_DYNAMIC}.bak.*"
fi

# ── Upgrade Shipyard images & restart stack ──────────────────────────────────
if [[ "${RUN_IMAGE_UPDATE}" == "true" ]]; then
    RESOLVED_TAG=""
    if [[ -n "${TARGET_TAG}" && "${TARGET_TAG}" != "newest" && "${TARGET_TAG}" != "latest" ]]; then
        RESOLVED_TAG="${TARGET_TAG}"
    elif [[ -z "${TARGET_TAG}" && "${TAG:-}" == "edge" ]]; then
        RESOLVED_TAG="edge"
    else
        info "Resolving latest published Shipyard release from Docker Hub..."
        RESOLVED_TAG=$(curl -fsS --max-time 10 \
            "https://hub.docker.com/v2/repositories/${DOCKERHUB_USER}/shipyard-backend/tags/?page_size=100&ordering=last_updated" 2>/dev/null \
            | grep -oE '"name": ?"[0-9]+\.[0-9]+\.[0-9]+"' | grep -oE '[0-9]+\.[0-9]+\.[0-9]+' \
            | sort -t. -k1,1n -k2,2n -k3,3n | tail -1 || true)
        if [[ -z "${RESOLVED_TAG}" ]]; then
            warn "Could not reach Docker Hub — keeping current TAG='${TAG:-edge}'"
            RESOLVED_TAG="${TAG:-edge}"
        fi
    fi

    info "Updating Shipyard images to tag '${RESOLVED_TAG}'..."
    upsert_env "TAG" "${RESOLVED_TAG}"
    upsert_env "BACKEND_IMAGE" "${DOCKERHUB_USER}/shipyard-backend:${RESOLVED_TAG}"
    upsert_env "FRONTEND_IMAGE" "${DOCKERHUB_USER}/shipyard-frontend:${RESOLVED_TAG}"
    upsert_env "EDGE_RUNTIME_IMAGE" "${DOCKERHUB_USER}/shipyard-edge-runtime:${RESOLVED_TAG}"
    upsert_env "SHIPYARD__EDGE_FUNCTIONS__RUNTIME_IMAGE" "${DOCKERHUB_USER}/shipyard-edge-runtime:${RESOLVED_TAG}"

    set -a; source "${ENV_FILE}"; set +a

    info "Pulling images and restarting stack..."
    (cd "${INSTALL_DIR}" && docker compose pull && docker compose up -d --remove-orphans)
    if [[ -n "${EDGE_RUNTIME_IMAGE:-}" ]]; then
        docker pull "${EDGE_RUNTIME_IMAGE}" || warn "Edge runtime pull failed — will retry on next update"
        docker service ls --filter name=shipyard-edge- --format "{{.Name}}" 2>/dev/null \
            | while read -r svc; do
                if [[ -n "${svc}" ]]; then
                    docker service update --image "${EDGE_RUNTIME_IMAGE}" --with-registry-auth "${svc}" \
                        && success "Updated edge service ${svc}" \
                        || warn "Could not update edge service ${svc}"
                fi
            done
    fi
    success "Stack updated to '${RESOLVED_TAG}'"
else
    info "Skipping image pull/restart (--no-update specified)"
    if [[ -n "${EDGE_RUNTIME_IMAGE:-}" ]]; then
        info "Pulling edge runtime image: ${EDGE_RUNTIME_IMAGE}..."
        docker pull "${EDGE_RUNTIME_IMAGE}" || warn "Pull failed — will retry on next update"
    fi
fi

# ── Done ──────────────────────────────────────────────────────────────────────
# Re-source one final time so summary reflects all newly written vars.
set -a; source "${ENV_FILE}"; set +a

echo ""
echo -e "${GREEN}${BOLD}Patch applied successfully.${RESET}"
echo ""
echo -e "  ${BOLD}API domain${RESET}           = ${SHIPYARD__API_DOMAIN:-<not set>}"
echo -e "  ${BOLD}Registry domain${RESET}      = ${SHIPYARD__REGISTRY__HOSTNAME:-<not set>}"
echo -e "  ${BOLD}Registry storage${RESET}     = ${SHIPYARD__REGISTRY__STORAGE:-local}"
if [[ "${SHIPYARD__REGISTRY__STORAGE:-local}" == "s3" ]]; then
echo -e "  ${BOLD}S3 endpoint${RESET}          = ${SHIPYARD__REGISTRY__S3_ENDPOINT:-<AWS default>}"
echo -e "  ${BOLD}S3 bucket${RESET}            = ${SHIPYARD__REGISTRY__S3_BUCKET:-<not set>}"
echo -e "  ${BOLD}S3 region${RESET}            = ${SHIPYARD__REGISTRY__S3_REGION:-us-east-1}"
echo -e "  ${BOLD}S3 access key${RESET}        = ${SHIPYARD__REGISTRY__S3_ACCESS_KEY:+<set>}${SHIPYARD__REGISTRY__S3_ACCESS_KEY:-<not set>}"
fi
echo -e "  ${BOLD}Edge runtime image${RESET}   = ${EDGE_RUNTIME_IMAGE:-<not set>}"
echo -e "  ${BOLD}Runtime API URL${RESET}      = ${SHIPYARD__EDGE_FUNCTIONS__RUNTIME_API_URL:-<not set>}"
echo -e "  ${BOLD}SCRIPTS_URL${RESET}          = ${SCRIPTS_URL:-<not set>}"
echo ""
if [[ -z "${SCRIPTS_URL:-}" ]]; then
    warn "SCRIPTS_URL is empty — update.sh will not self-update automatically."
    warn "Set it in ${ENV_FILE} to enable auto-updates:"
    warn "  SCRIPTS_URL=https://<your-landing-domain>"
fi
echo ""
echo -e "  ${BOLD}Next steps:${RESET}"
echo -e "    1. Point DNS for ${SHIPYARD__REGISTRY__HOSTNAME:-registry.<domain>} → this server"
echo -e "    2. Point DNS for ${SHIPYARD__API_DOMAIN:-api-<domain>} → this server (if not already)"
echo -e "    3. Run ${BOLD}${INSTALL_DIR}/update.sh${RESET} to restart containers with new images"
echo ""
