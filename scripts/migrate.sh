#!/usr/bin/env bash
# Shipyard PaaS — CLI Server Migration Tool
# Supports full server snapshots (export), zero-guess 2-pass SSH cutover (sync),
# bundle restoration (restore), and cluster verification (verify).
set -euo pipefail

SHIPYARD_DIR="${SHIPYARD_DIR:-/opt/shipyard}"
DATA_DIR="${DATA_DIR:-}"
OUTPUT_FILE=""
INPUT_FILE=""
TARGET_HOST=""
SSH_PORT=22
SSH_KEY=""
PASSPHRASE=""
INCLUDE_ENV=0
INCLUDE_REGISTRY=0
API_URL=""
API_TOKEN=""
STOP_APPS=0
DRY_RUN=0
FORCE=0
CONFIRM_DECOMMISSION=0
PURGE_DATA=0
OVERWRITE_PLATFORM_CONFIG=0

usage() {
  cat <<'EOF'
Shipyard Server Migration CLI

Usage:
  migrate.sh <subcommand> [options]

Subcommands:
  export        Export encrypted snapshot (Postgres + data volumes/static/edge + manifest)
  sync          Fast 2-pass SSH migration to a target VPS (live rsync -> maintenance -> final delta; non-destructive on origin)
  restore       Restore a snapshot bundle onto this Shipyard host
  verify        Verify Postgres, Docker Swarm, Traefik, SECRET_KEY, and /health readiness
  decommission  Gracefully retire this origin server AFTER cutover (takes final safety dump; preserves data unless --purge-data)
  help          Show this help output

Options:
  --dir <path>            Shipyard installation directory (default: /opt/shipyard)
  --output <file>         Output bundle path for export (default: ./shipyard-migration-<ts>.tar.gz[.enc])
  --input <file>          Input bundle path for restore
  --target <user@host>    Target SSH destination for sync (e.g. root@203.0.113.10)
  --ssh-port <port>       Target SSH port (default: 22)
  --ssh-key <path>        Path to SSH private key
  --passphrase <pass>     Encrypt/decrypt bundle using OpenSSL AES-256-CBC PBKDF2
  --include-env           Include .env (contains SECRET_KEY & DB credentials) in archive
  --include-registry      Include local registry storage directory in export/sync
  --api-url <url>         Shipyard API base URL (e.g. http://127.0.0.1:3001) for maintenance/reconcile calls
  --api-token <jwt>       Superadmin Bearer token for /api/admin/migration/* calls
  --stop-apps             Pause running app containers during Pass 2 (auto-restored on failure)
  --dry-run                    Preview actions without mutating local/remote state
  --overwrite-platform-config  Replace target traefik/dynamic/shipyard.yml & host configs (off by default)
  --force                      Bypass SECRET_KEY mismatch guard or second purge prompt
  --confirm-decommission  Skip interactive DECOMMISSION prompt for scripted retirement
  --purge-data            Also remove Docker volumes and DATA_DIR during decommission (DANGEROUS; off by default)

Examples:
  # 1. Export full encrypted snapshot (including .env)
  ./scripts/migrate.sh export --dir /opt/shipyard --include-env --passphrase "long-strong-passphrase"

  # 2. 2-pass SSH cutover from old server to new server (origin stays safe on disk)
  ./scripts/migrate.sh sync --dir /opt/shipyard --target root@new-vps.example.com --include-env

  # 3. Restore snapshot on a fresh host
  ./scripts/migrate.sh restore --dir /opt/shipyard --input shipyard-migration.tar.gz.enc --passphrase "long-strong-passphrase"

  # 4. Verify cluster readiness before DNS cutover
  ./scripts/migrate.sh verify --dir /opt/shipyard

  # 5. Gracefully retire origin server only after DNS cutover is verified
  ./scripts/migrate.sh decommission --dir /opt/shipyard
EOF
}

log()  { printf '\033[1;34m[migrate]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[warn]\033[0m    %s\n' "$*" >&2; }
err()  { printf '\033[1;31m[error]\033[0m   %s\n' "$*" >&2; exit 1; }

if [[ $# -lt 1 ]]; then
  usage
  exit 1
fi

SUBCMD="$1"
shift || true

if [[ "$SUBCMD" == "help" || "$SUBCMD" == "--help" || "$SUBCMD" == "-h" ]]; then
  usage
  exit 0
fi

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dir)                  SHIPYARD_DIR="$2"; shift 2 ;;
    --output)               OUTPUT_FILE="$2"; shift 2 ;;
    --input)                INPUT_FILE="$2"; shift 2 ;;
    --target)               TARGET_HOST="$2"; shift 2 ;;
    --ssh-port)             SSH_PORT="$2"; shift 2 ;;
    --ssh-key)              SSH_KEY="$2"; shift 2 ;;
    --passphrase)           PASSPHRASE="$2"; shift 2 ;;
    --include-env)          INCLUDE_ENV=1; shift ;;
    --include-registry)     INCLUDE_REGISTRY=1; shift ;;
    --api-url)              API_URL="$2"; shift 2 ;;
    --api-token)            API_TOKEN="$2"; shift 2 ;;
    --stop-apps)            STOP_APPS=1; shift ;;
    --dry-run)                   DRY_RUN=1; shift ;;
    --overwrite-platform-config) OVERWRITE_PLATFORM_CONFIG=1; shift ;;
    --force)                     FORCE=1; shift ;;
    --confirm-decommission) CONFIRM_DECOMMISSION=1; shift ;;
    --purge-data)           PURGE_DATA=1; shift ;;
    --help|-h)              usage; exit 0 ;;
    *)                      err "Unknown option: $1" ;;
  esac
done

ENV_FILE="${SHIPYARD_DIR}/.env"
if [[ -f "$ENV_FILE" ]]; then
  set -a
  # shellcheck disable=SC1090
  source "$ENV_FILE"
  set +a
fi

DATA_DIR="${DATA_DIR:-${SHIPYARD_DIR}/data}"
PG_USER="${POSTGRES_USER:-shipyard}"
PG_DB="${POSTGRES_DB:-shipyard}"
PG_CONTAINER="${POSTGRES_CONTAINER:-shipyard-postgres}"
SECRET_FP="missing"
if [[ -n "${SECRET_KEY:-}" ]]; then
  SECRET_FP=$(printf '%s' "$SECRET_KEY" | sha256sum | awk '{print substr($1,1,16)}')
fi

ssh_opts=(-p "$SSH_PORT" -o BatchMode=no -o StrictHostKeyChecking=accept-new)
if [[ -n "$SSH_KEY" ]]; then
  ssh_opts+=(-i "$SSH_KEY")
fi

pg_dump_cmd() {
  local dest="$1"
  if docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "$PG_CONTAINER"; then
    docker exec "$PG_CONTAINER" pg_dump -U "$PG_USER" -d "$PG_DB" --format=custom --no-owner --no-acl > "$dest"
  elif command -v pg_dump >/dev/null 2>&1 && [[ -n "${DATABASE_URL:-}" ]]; then
    pg_dump --format=custom --no-owner --no-acl --dbname="$DATABASE_URL" --file="$dest"
  else
    err "Neither running container '${PG_CONTAINER}' nor local pg_dump+DATABASE_URL available."
  fi
}

pg_restore_cmd() {
  local src="$1"
  if docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "$PG_CONTAINER"; then
    docker exec -i "$PG_CONTAINER" pg_restore -U "$PG_USER" -d "$PG_DB" --clean --if-exists --no-owner --no-acl < "$src"
  elif command -v pg_restore >/dev/null 2>&1 && [[ -n "${DATABASE_URL:-}" ]]; then
    pg_restore --clean --if-exists --no-owner --no-acl --dbname="$DATABASE_URL" "$src"
  else
    err "Neither running container '${PG_CONTAINER}' nor local pg_restore+DATABASE_URL available."
  fi
}

set_maintenance_state() {
  local enabled="$1"
  if [[ "$DRY_RUN" == "1" ]]; then
    log "[dry-run] Would set maintenance_mode=${enabled}"
    return 0
  fi
  if [[ -n "$API_URL" && -n "$API_TOKEN" ]]; then
    curl -fsS -X POST "${API_URL%/}/api/admin/migration/maintenance" \
      -H "Authorization: Bearer ${API_TOKEN}" \
      -H "Content-Type: application/json" \
      -d "{\"enabled\":${enabled},\"reason\":\"CLI migration\"}" >/dev/null && return 0
  fi
  if docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "$PG_CONTAINER"; then
    docker exec "$PG_CONTAINER" psql -U "$PG_USER" -d "$PG_DB" -c \
      "INSERT INTO system_config (key, value, updated_at) VALUES ('maintenance_mode', '{\"enabled\":${enabled}}'::jsonb, NOW()) ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = NOW();" >/dev/null
    warn "Updated maintenance_mode=${enabled} in DB; restart shipyard-backend or use API token if API is already running."
  else
    warn "Could not toggle maintenance_mode (no API token and no running postgres container)."
  fi
}

cmd_export() {
  local ts
  ts="$(date -u +%Y%m%d_%H%M%S)"
  if [[ -z "$OUTPUT_FILE" ]]; then
    if [[ -n "$PASSPHRASE" ]]; then
      OUTPUT_FILE="./shipyard-migration-${ts}.tar.gz.enc"
    else
      OUTPUT_FILE="./shipyard-migration-${ts}.tar.gz"
    fi
  fi

  if [[ "$DRY_RUN" == "1" ]]; then
    log "[dry-run] Would export ${SHIPYARD_DIR} (data=${DATA_DIR}, include_env=${INCLUDE_ENV}, include_registry=${INCLUDE_REGISTRY}) -> ${OUTPUT_FILE}"
    return 0
  fi

  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN

  log "Dumping PostgreSQL database (${PG_DB})..."
  pg_dump_cmd "${tmp}/shipyard.dump"

  cat > "${tmp}/manifest.json" <<JSON
{
  "format": "shipyard-cli-v1",
  "created_at": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "secret_key_fingerprint": "${SECRET_FP}",
  "include_env": ${INCLUDE_ENV},
  "include_registry": ${INCLUDE_REGISTRY}
}
JSON

  mkdir -p "${tmp}/files/data"
  if [[ -d "$DATA_DIR" ]]; then
    log "Copying data directory (${DATA_DIR})..."
    local excludes=("--exclude=migrations" "--exclude=migrations/*")
    if [[ "$INCLUDE_REGISTRY" != "1" ]]; then
      excludes+=("--exclude=registry" "--exclude=registry/*")
    fi
    if command -v rsync >/dev/null 2>&1; then
      rsync -aHAX "${excludes[@]}" "${DATA_DIR}/" "${tmp}/files/data/"
    else
      tar -C "$DATA_DIR" --exclude=migrations $( [[ "$INCLUDE_REGISTRY" != "1" ]] && echo "--exclude=registry" ) -cf - . | tar -C "${tmp}/files/data" -xf -
    fi
  fi

  for extra in traefik traefik.yml rmqtt.toml docker-compose.yml; do
    if [[ -e "${SHIPYARD_DIR}/${extra}" ]]; then
      cp -a "${SHIPYARD_DIR}/${extra}" "${tmp}/files/"
    fi
  done

  if [[ "$INCLUDE_ENV" == "1" && -f "$ENV_FILE" ]]; then
    cp -a "$ENV_FILE" "${tmp}/files/.env"
  fi

  local raw_tar="${tmp}/bundle.tar.gz"
  log "Packaging archive..."
  tar -C "$tmp" -czf "$raw_tar" manifest.json shipyard.dump files

  if [[ -n "$PASSPHRASE" ]]; then
    log "Encrypting archive with AES-256-CBC PBKDF2..."
    openssl enc -aes-256-cbc -pbkdf2 -iter 200000 -salt -in "$raw_tar" -out "$OUTPUT_FILE" -pass "pass:${PASSPHRASE}"
  else
    mv "$raw_tar" "$OUTPUT_FILE"
  fi

  sha256sum "$OUTPUT_FILE" > "${OUTPUT_FILE}.sha256"
  log "Export complete: ${OUTPUT_FILE} (sha256 saved to ${OUTPUT_FILE}.sha256)"
  if [[ "$INCLUDE_ENV" != "1" ]]; then
    warn "SECRET_KEY fingerprint=${SECRET_FP} — ensure target server .env has the matching SECRET_KEY (or re-run with --include-env)."
  fi
}

cmd_sync() {
  [[ -n "$TARGET_HOST" ]] || err "--target user@host is required for sync"
  command -v rsync >/dev/null 2>&1 || err "rsync is required on both source and target hosts for sync"

  local rsync_rsh="ssh -p ${SSH_PORT} -o StrictHostKeyChecking=accept-new"
  if [[ -n "$SSH_KEY" ]]; then
    rsync_rsh="${rsync_rsh} -i ${SSH_KEY}"
  fi

  log "=== Pass 1/2: Live background pre-sync (no downtime) ==="
  local excludes=(--exclude=migrations --exclude=backups)
  if [[ "$INCLUDE_REGISTRY" != "1" ]]; then
    excludes+=(--exclude=registry)
  fi

  if [[ "$DRY_RUN" == "1" ]]; then
    log "[dry-run] Would rsync ${DATA_DIR}/ -> ${TARGET_HOST}:${SHIPYARD_DIR}/data/ (live Pass 1)"
  else
    ssh "${ssh_opts[@]}" "$TARGET_HOST" "mkdir -p '${SHIPYARD_DIR}/data' '${SHIPYARD_DIR}/migration-staging'"
    rsync -aHAX --numeric-ids -e "$rsync_rsh" "${excludes[@]}" "${DATA_DIR}/" "${TARGET_HOST}:${SHIPYARD_DIR}/data/"
    if [[ "$OVERWRITE_PLATFORM_CONFIG" == "1" ]]; then
      for extra in traefik traefik.yml rmqtt.toml; do
        if [[ -e "${SHIPYARD_DIR}/${extra}" ]]; then
          rsync -aHAX -e "$rsync_rsh" "${SHIPYARD_DIR}/${extra}" "${TARGET_HOST}:${SHIPYARD_DIR}/"
        fi
      done
    else
      if [[ -d "${SHIPYARD_DIR}/traefik" ]]; then
        rsync -aHAX --exclude=shipyard.yml --exclude=shipyard.yaml --exclude=traefik.yml -e "$rsync_rsh" "${SHIPYARD_DIR}/traefik/" "${TARGET_HOST}:${SHIPYARD_DIR}/traefik/"
      fi
      for extra in traefik.yml rmqtt.toml; do
        if [[ -e "${SHIPYARD_DIR}/${extra}" ]]; then
          rsync -aHAX --ignore-existing -e "$rsync_rsh" "${SHIPYARD_DIR}/${extra}" "${TARGET_HOST}:${SHIPYARD_DIR}/"
        fi
      done
    fi
    if [[ "$INCLUDE_ENV" == "1" && -f "$ENV_FILE" ]]; then
      rsync -a -e "$rsync_rsh" "$ENV_FILE" "${TARGET_HOST}:${SHIPYARD_DIR}/.env"
    fi
  fi

  log "=== Pass 2/2: Cutover freeze -> delta rsync -> Postgres dump & remote restore ==="
  local sync_prev_maint="false"
  if docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "$PG_CONTAINER"; then
    local cur_maint
    cur_maint=$(docker exec "$PG_CONTAINER" psql -U "$PG_USER" -d "$PG_DB" -tAc \
      "SELECT COALESCE(value->>'enabled', value::text) FROM system_config WHERE key = 'maintenance_mode' LIMIT 1;" 2>/dev/null || echo "false")
    if [[ "$cur_maint" == "true" ]]; then
      sync_prev_maint="true"
    fi
  fi

  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN

  rollback_origin_sync() {
    local rc=$?
    trap - ERR
    warn "Pass 2 failed (exit=${rc}); restoring origin server state so nothing is broken..."
    if [[ -f "${tmp}/origin_replicas.txt" ]]; then
      while IFS=: read -r sid srep; do
        [[ -n "$sid" && -n "$srep" ]] && docker service scale "${sid}=${srep}" >/dev/null 2>&1 || true
      done < "${tmp}/origin_replicas.txt"
      log "Restored scaled origin Swarm services back to prior replica counts."
    fi
    if [[ "$sync_prev_maint" == "false" ]]; then
      set_maintenance_state "false"
      log "Reverted origin maintenance_mode back to false."
    fi
    warn "Origin server files and database were NOT deleted or corrupted."
    exit "$rc"
  }

  if [[ "$DRY_RUN" != "1" ]]; then
    trap 'rollback_origin_sync' ERR
  fi

  set_maintenance_state "true"

  if [[ "$STOP_APPS" == "1" ]]; then
    if [[ "$DRY_RUN" == "1" ]]; then
      log "[dry-run] Would record current replica counts and scale platform Swarm services to 0 for Pass 2"
    else
      log "Recording current replica counts and pausing platform Swarm services for clean DB volume quiesce..."
      : > "${tmp}/origin_replicas.txt"
      while read -r sid srep; do
        [[ -n "$sid" ]] || continue
        echo "${sid}:${srep}" >> "${tmp}/origin_replicas.txt"
        if [[ "$srep" != "0" ]]; then
          docker service scale "${sid}=0" >/dev/null || true
        fi
      done < <(docker service ls --filter "label=platform.managed=true" --format '{{.ID}} {{.Replicas}}' 2>/dev/null | awk '{split($2,a,"/"); print $1, a[2]}')
    fi
  fi

  if [[ "$DRY_RUN" == "1" ]]; then
    log "[dry-run] Would delta rsync --delete + pg_dump + remote restore on ${TARGET_HOST} (leaving origin data intact)"
    return 0
  fi

  rsync -aHAX --numeric-ids --delete -e "$rsync_rsh" "${excludes[@]}" "${DATA_DIR}/" "${TARGET_HOST}:${SHIPYARD_DIR}/data/"
  pg_dump_cmd "${tmp}/shipyard.dump"
  rsync -a -e "$rsync_rsh" "${tmp}/shipyard.dump" "${TARGET_HOST}:${SHIPYARD_DIR}/migration-staging/shipyard.dump"

  ssh "${ssh_opts[@]}" "$TARGET_HOST" "bash -s" -- "$SHIPYARD_DIR" "$PG_CONTAINER" "$PG_USER" "$PG_DB" <<'REMOTE'
set -euo pipefail
SDIR="$1"
PGC="$2"
PGU="$3"
PGD="$4"
cd "$SDIR"
docker compose up -d postgres traefik rmqtt || true
for _ in $(seq 1 30); do
  if docker exec "$PGC" pg_isready -U "$PGU" -d "$PGD" >/dev/null 2>&1; then
    break
  fi
  sleep 2
done
docker exec -i "$PGC" pg_restore -U "$PGU" -d "$PGD" --clean --if-exists --no-owner --no-acl < "${SDIR}/migration-staging/shipyard.dump"
docker compose up -d
REMOTE

  trap - ERR
  if [[ "$STOP_APPS" == "1" && -f "${tmp}/origin_replicas.txt" ]]; then
    warn "Origin services remain scaled to 0 after sync so they don't compete with target DB connections; run 'migrate.sh decommission' after cutover or rescale manually to roll back."
  fi
  log "Pass 2 complete! Origin server data was NOT modified or deleted. Verify the new server, switch DNS, then run './scripts/migrate.sh decommission' only when ready to retire this origin server."
}

cmd_restore() {
  [[ -n "$INPUT_FILE" ]] || err "--input <bundle> is required for restore"
  [[ -f "$INPUT_FILE" ]] || err "Input file not found: ${INPUT_FILE}"

  if [[ -f "${INPUT_FILE}.sha256" ]]; then
    log "Verifying SHA-256 checksum..."
    (cd "$(dirname "$INPUT_FILE")" && sha256sum -c "$(basename "${INPUT_FILE}.sha256")")
  fi

  if [[ "$DRY_RUN" == "1" ]]; then
    log "[dry-run] Would decrypt (if passphrase set), validate SECRET_KEY, restore files to ${SHIPYARD_DIR}, and pg_restore"
    return 0
  fi

  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN

  local tar_in="${tmp}/bundle.tar.gz"
  if [[ -n "$PASSPHRASE" ]]; then
    log "Decrypting archive..."
    openssl enc -d -aes-256-cbc -pbkdf2 -iter 200000 -in "$INPUT_FILE" -out "$tar_in" -pass "pass:${PASSPHRASE}"
  else
    cp "$INPUT_FILE" "$tar_in"
  fi

  tar -C "$tmp" -xzf "$tar_in"

  if [[ -f "${tmp}/manifest.json" && "$FORCE" != "1" ]]; then
    local src_fp
    src_fp="$(grep -o '"secret_key_fingerprint": *"[^"]*"' "${tmp}/manifest.json" | cut -d'"' -f4 || true)"
    if [[ -f "${tmp}/files/.env" && ! -f "$ENV_FILE" ]]; then
      cp -a "${tmp}/files/.env" "$ENV_FILE"
      # Reload newly restored SECRET_KEY
      set -a
      # shellcheck disable=SC1090
      source "$ENV_FILE"
      set +a
      SECRET_FP=$(printf '%s' "${SECRET_KEY:-}" | sha256sum | awk '{print substr($1,1,16)}')
    fi
    if [[ -n "$src_fp" && "$src_fp" != "$SECRET_FP" ]]; then
      err "SECRET_KEY fingerprint mismatch (archive=${src_fp}, local=${SECRET_FP}). Copy .env or pass --force."
    fi
  fi

  if [[ -d "${tmp}/files/data" ]]; then
    log "Restoring data directory to ${DATA_DIR}..."
    mkdir -p "$DATA_DIR"
    if command -v rsync >/dev/null 2>&1; then
      rsync -aHAX "${tmp}/files/data/" "${DATA_DIR}/"
    else
      tar -C "${tmp}/files/data" -cf - . | tar -C "$DATA_DIR" -xf -
    fi
  fi

  if [[ "$OVERWRITE_PLATFORM_CONFIG" == "1" ]]; then
    for extra in traefik traefik.yml rmqtt.toml docker-compose.yml; do
      if [[ -e "${tmp}/files/${extra}" ]]; then
        cp -a "${tmp}/files/${extra}" "${SHIPYARD_DIR}/"
      fi
    done
  else
    if [[ -d "${tmp}/files/traefik" ]]; then
      mkdir -p "${SHIPYARD_DIR}/traefik/dynamic"
      if [[ -f "${tmp}/files/traefik/traefik.yml" && ! -f "${SHIPYARD_DIR}/traefik/traefik.yml" ]]; then
        cp -a "${tmp}/files/traefik/traefik.yml" "${SHIPYARD_DIR}/traefik/traefik.yml"
      fi
      if [[ -d "${tmp}/files/traefik/dynamic" ]]; then
        while IFS= read -r -d '' f; do
          base="$(basename "$f")"
          if [[ "$base" == "shipyard.yml" || "$base" == "shipyard.yaml" ]]; then
            log "Preserving target ${SHIPYARD_DIR}/traefik/dynamic/${base} (pass --overwrite-platform-config to replace)."
            continue
          fi
          cp -a "$f" "${SHIPYARD_DIR}/traefik/dynamic/${base}"
        done < <(find "${tmp}/files/traefik/dynamic" -maxdepth 1 -type f -print0)
      fi
    fi
    for extra in traefik.yml rmqtt.toml docker-compose.yml; do
      if [[ -e "${tmp}/files/${extra}" && ! -e "${SHIPYARD_DIR}/${extra}" ]]; then
        cp -a "${tmp}/files/${extra}" "${SHIPYARD_DIR}/"
      fi
    done
  fi

  if [[ -f "${SHIPYARD_DIR}/docker-compose.yml" ]]; then
    log "Starting PostgreSQL before restore..."
    (cd "$SHIPYARD_DIR" && docker compose up -d postgres)
    for _ in $(seq 1 30); do
      if docker exec "$PG_CONTAINER" pg_isready -U "$PG_USER" -d "$PG_DB" >/dev/null 2>&1; then
        break
      fi
      sleep 2
    done
  fi

  log "Restoring PostgreSQL database from shipyard.dump..."
  pg_restore_cmd "${tmp}/shipyard.dump"

  if [[ -f "${SHIPYARD_DIR}/docker-compose.yml" ]]; then
    log "Bringing up full Shipyard stack..."
    (cd "$SHIPYARD_DIR" && docker compose up -d)
  fi

  local target_api="${API_URL:-http://127.0.0.1:3001}"
  log "Waiting for backend health at ${target_api}/health..."
  for _ in $(seq 1 30); do
    if curl -fsS "${target_api}/health" >/dev/null 2>&1; then
      log "Backend is healthy!"
      break
    fi
    sleep 2
  done

  if [[ -n "$API_TOKEN" ]]; then
    log "Triggering cluster workload reconcile via API..."
    curl -fsS -X POST "${target_api}/api/admin/migration/reconcile" \
      -H "Authorization: Bearer ${API_TOKEN}" \
      -H "Content-Type: application/json" \
      -d '{"dry_run":false,"rebuild_missing_git_images":false}' | head -c 500
    echo ""
  fi
}

cmd_verify() {
  local failures=0
  check_line() {
    local status="$1" name="$2" msg="$3"
    printf "  [%-4s] %-22s %s\n" "$status" "$name" "$msg"
    if [[ "$status" == "FAIL" ]]; then failures=$((failures + 1)); fi
  }

  log "Verifying Shipyard installation at ${SHIPYARD_DIR}..."

  if [[ -f "$ENV_FILE" && -n "${SECRET_KEY:-}" ]]; then
    check_line "PASS" "SECRET_KEY" "Present (fingerprint=${SECRET_FP})"
  else
    check_line "FAIL" "SECRET_KEY" "Missing in ${ENV_FILE}"
  fi

  if docker info --format '{{.Swarm.LocalNodeState}}' 2>/dev/null | grep -qi "active"; then
    local nodes
    nodes=$(docker node ls -q 2>/dev/null | wc -l || echo "?")
    check_line "PASS" "Docker Swarm" "Active (${nodes} node(s))"
  else
    check_line "FAIL" "Docker Swarm" "Swarm is not active on this host"
  fi

  if docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "$PG_CONTAINER"; then
    local counts
    counts=$(docker exec "$PG_CONTAINER" psql -U "$PG_USER" -d "$PG_DB" -tAc \
      "SELECT 'projects=' || (SELECT COUNT(*) FROM projects) || ', services=' || (SELECT COUNT(*) FROM services) || ', dormant=' || (SELECT COUNT(*) FROM projects WHERE dormant_at IS NOT NULL);" 2>/dev/null || echo "query failed")
    check_line "PASS" "PostgreSQL" "Running (${counts})"
  else
    check_line "FAIL" "PostgreSQL" "Container ${PG_CONTAINER} not running"
  fi

  if docker ps --format '{{.Names}}' 2>/dev/null | grep -qi "traefik"; then
    check_line "PASS" "Traefik" "Container running"
  else
    check_line "WARN" "Traefik" "No running traefik container detected"
  fi

  local target_api="${API_URL:-http://127.0.0.1:3001}"
  if curl -fsS "${target_api}/health" >/dev/null 2>&1; then
    check_line "PASS" "Backend /health" "Responding HTTP 200 on ${target_api}"
  else
    check_line "WARN" "Backend /health" "Unreachable at ${target_api}/health"
  fi

  if [[ "$failures" -gt 0 ]]; then
    err "Verification failed with ${failures} error(s)."
  fi
  log "Verification passed."
}

cmd_decommission() {
  log "=== Graceful Origin Decommission (${SHIPYARD_DIR}) ==="
  if [[ "$DRY_RUN" == "1" ]]; then
    log "[dry-run] Would take final DB backup dump under ${SHIPYARD_DIR}/origin-final-backup-<ts>/"
    log "[dry-run] Would enable maintenance mode, scale managed Swarm services to 0, and run 'docker compose down' (keeping volumes intact)"
    if [[ "$PURGE_DATA" == "1" ]]; then
      log "[dry-run] --purge-data set: would additionally remove Docker volumes and ${DATA_DIR}"
    fi
    return 0
  fi

  if [[ "$CONFIRM_DECOMMISSION" != "1" ]]; then
    if [[ ! -t 0 ]]; then
      err "Pass --confirm-decommission when running non-interactively."
    fi
    printf "  Type 'DECOMMISSION' to gracefully shut down this origin server after verifying your new server: "
    local ans=""
    read -r ans
    if [[ "$ans" != "DECOMMISSION" ]]; then
      err "Aborted — origin server was left running untouched."
    fi
  fi

  local ts backup_dir
  ts="$(date -u +%Y%m%d_%H%M%S)"
  backup_dir="${SHIPYARD_DIR}/origin-final-backup-${ts}"

  if [[ "$PURGE_DATA" != "1" || "$FORCE" != "1" ]]; then
    if docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "$PG_CONTAINER"; then
      mkdir -p "$backup_dir"
      log "Taking final safety database dump before shutdown -> ${backup_dir}/shipyard.dump..."
      if ! pg_dump_cmd "${backup_dir}/shipyard.dump"; then
        warn "Could not write final safety dump; continuing shutdown."
      else
        sha256sum "${backup_dir}/shipyard.dump" > "${backup_dir}/shipyard.dump.sha256"
      fi
    fi
  fi

  set_maintenance_state "true"

  if docker info --format '{{.Swarm.LocalNodeState}}' 2>/dev/null | grep -qi "active"; then
    log "Scaling platform-managed Swarm services to 0..."
    docker service ls --filter "label=platform.managed=true" -q 2>/dev/null | xargs -r -I{} docker service scale {}=0 || true
  fi

  if [[ -f "${SHIPYARD_DIR}/docker-compose.yml" ]]; then
    if [[ "$PURGE_DATA" == "1" ]]; then
      if [[ "$FORCE" != "1" ]]; then
        [[ -t 0 ]] || err "Pass --force with --purge-data in non-interactive mode."
        printf "  WARNING: --purge-data will permanently erase Postgres volumes and DATA_DIR (%s). Type 'PURGE' to confirm: " "$DATA_DIR"
        local p_ans=""
        read -r p_ans
        if [[ "$p_ans" != "PURGE" ]]; then
          err "Purge aborted; origin containers still safe. Run without --purge-data for non-destructive shutdown."
        fi
      fi
      log "Stopping stack AND purging Docker volumes & host data directory..."
      (cd "$SHIPYARD_DIR" && docker compose down -v)
      [[ -n "$DATA_DIR" && "$DATA_DIR" != "/" ]] && rm -rf "$DATA_DIR"
      [[ -d "${SHIPYARD_DIR}/traefik" ]] && rm -rf "${SHIPYARD_DIR}/traefik"
      log "Origin server stopped and purged."
    else
      log "Stopping containers via 'docker compose down' (preserving volumes and ${DATA_DIR} intact)..."
      (cd "$SHIPYARD_DIR" && docker compose down)
      log "Origin server gracefully stopped. Persistent volumes and ${backup_dir} remain preserved on disk."
    fi
  else
    log "Origin workloads drained (no docker-compose.yml found at ${SHIPYARD_DIR})."
  fi
}

case "$SUBCMD" in
  export)       cmd_export ;;
  sync)         cmd_sync ;;
  restore)      cmd_restore ;;
  verify)       cmd_verify ;;
  decommission) cmd_decommission ;;
  *)            err "Unknown subcommand: ${SUBCMD}. Run '$0 --help'." ;;
esac
