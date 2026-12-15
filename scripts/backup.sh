#!/usr/bin/env bash
# Shipyard PaaS — Database (& Optional Full Data) Backup Script
# Backward compatible:
#   ./scripts/backup.sh [backup_dir]
# Optional flags:
#   --full           Also archive DATA_DIR (volumes, static, edge, sources) & Traefik config
#   --dir <path>     Shipyard install directory containing .env (default: /opt/shipyard)
set -euo pipefail

SHIPYARD_DIR="${SHIPYARD_DIR:-/opt/shipyard}"
BACKUP_DIR=""
FULL_BACKUP=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --full) FULL_BACKUP=1; shift ;;
    --dir)  SHIPYARD_DIR="$2"; shift 2 ;;
    --help|-h)
      echo "Usage: $0 [--full] [--dir /opt/shipyard] [backup_dir]"
      exit 0
      ;;
    -*)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
    *)
      BACKUP_DIR="$1"
      shift
      ;;
  esac
done

BACKUP_DIR="${BACKUP_DIR:-./backups}"
if [[ -f "${SHIPYARD_DIR}/.env" ]]; then
  set -a
  # shellcheck disable=SC1090
  source "${SHIPYARD_DIR}/.env"
  set +a
fi

DATABASE_URL="${DATABASE_URL:-postgres://shipyard:shipyard@localhost:5432/shipyard}"
PG_CONTAINER="${POSTGRES_CONTAINER:-shipyard-postgres}"
PG_USER="${POSTGRES_USER:-shipyard}"
PG_DB="${POSTGRES_DB:-shipyard}"
DATA_DIR="${DATA_DIR:-${SHIPYARD_DIR}/data}"
TIMESTAMP="$(date +%Y%m%d_%H%M%S)"
OUT_FILE="${BACKUP_DIR}/shipyard_backup_${TIMESTAMP}.sql.gz"

mkdir -p "$BACKUP_DIR"

echo "Backing up database to ${OUT_FILE}..."
if docker ps --format '{{.Names}}' 2>/dev/null | grep -qx "$PG_CONTAINER"; then
  docker exec "$PG_CONTAINER" pg_dump -U "$PG_USER" -d "$PG_DB" | gzip > "$OUT_FILE"
elif command -v pg_dump >/dev/null 2>&1; then
  pg_dump "$DATABASE_URL" | gzip > "$OUT_FILE"
else
  echo "Error: Neither running container '${PG_CONTAINER}' nor local pg_dump is available." >&2
  exit 1
fi
echo "Database backup complete: ${OUT_FILE} ($(du -h "$OUT_FILE" | cut -f1))"

if [[ "$FULL_BACKUP" == "1" ]]; then
  FULL_FILE="${BACKUP_DIR}/shipyard_files_${TIMESTAMP}.tar.gz"
  echo "Archiving persistent data & Traefik config to ${FULL_FILE}..."
  TAR_ARGS=()
  if [[ -d "$DATA_DIR" ]]; then
    TAR_ARGS+=(-C "$DATA_DIR" --exclude=migrations --exclude=backups .)
  fi
  for tf in traefik traefik.yml; do
    if [[ -e "${SHIPYARD_DIR}/${tf}" ]]; then
      TAR_ARGS+=(-C "$SHIPYARD_DIR" "$tf")
    fi
  done
  if [[ ${#TAR_ARGS[@]} -gt 0 ]]; then
    tar -czf "$FULL_FILE" "${TAR_ARGS[@]}"
    echo "Data files backup complete: ${FULL_FILE} ($(du -h "$FULL_FILE" | cut -f1))"
  else
    echo "Notice: DATA_DIR '${DATA_DIR}' and Traefik config not found; skipping files archive."
  fi
fi
