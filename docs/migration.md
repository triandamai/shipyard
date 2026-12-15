# Shipyard Server Migration Guide

This guide covers full-server migration, zero-guesswork SSH cutover, one-time encrypted pull transfers, and portable per-project export/import across independent Shipyard installations.

---

## 1. What Gets Migrated (Full State Inventory)

A complete Shipyard server holds state across six layers:

| Layer | Location | Notes |
| --- | --- | --- |
| **PostgreSQL Metadata** | `shipyard-postgres` (`DATABASE_URL`) | Users, orgs, projects, services, encrypted env vars (`service_envs`), domains, volumes, dormancy state, audit logs |
| **Tenant Dev Databases** | Optional `DEV_DB_ADMIN_URL` | Included via `pg_dumpall` when configured |
| **Application Data** | `DATA_DIR` (`/opt/shipyard/data`) | Persistent volumes (`<org>/<project>/<svc>-<vol>`), managed git sources (`sources/`), static sites (`static/`), edge bundles (`edge/`) |
| **Traefik Dynamic Routes** | `TRAEFIK_DYNAMIC_CONFIG_DIR` | File-provider YAML including dormant site routes |
| **Container Images** | S3 Registry or local disk | **Strongly recommended**: use external S3 / Cloudflare R2 (`REGISTRY_STORAGE=s3`) so every host pulls built images transparently |
| **Platform Secrets** | `/opt/shipyard/.env` | `SECRET_KEY` (AES-256-GCM key encrypting `service_envs` and Git tokens), `JWT_SECRET`, `EDGE_RUNTIME_SECRET` |

> **Important:** Swarm workloads themselves (overlay networks, Swarm service objects, container replicas) are declarative state inside Docker Swarm on the host—Shipyard **reconciles** them automatically from PostgreSQL + restored disk volumes after import, while leaving dormant (`dormant_at IS NOT NULL`) projects asleep and clearing stale `node.id==` pins.

---

## 2. Pre-Migration Checklist

1. **Copy `SECRET_KEY` to the target server:** Check `Admin -> Migration` on the source server for the 16-char `SECRET_KEY` fingerprint (or inspect `.env`), and ensure `/opt/shipyard/.env` on the destination uses the exact same `SECRET_KEY`.
2. **Use shared S3/R2 Registry (Recommended):** If you currently run `REGISTRY_STORAGE=local` and have git-built images, either migrate your registry to Cloudflare R2 / MinIO / S3 beforehand, include local registry blobs in the archive (`include_registry`), or re-reconcile with **Rebuild missing Git images** enabled on the new server.
3. **DNS & Cloudflare Preparation:**
   - If proxied behind Cloudflare (`orange cloud`), propagation when updating origin A/AAAA records is near-instant.
   - If DNS-only (`gray cloud` or external DNS), lower record TTL to `60` seconds (or automatic/lowest allowed) at least one TTL window prior to cutover.
4. **Firewall Ports (Multi-node Swarm):** Open `2377/tcp`, `7946/tcp+udp`, and `4789/udp` between manager and workers.

---

## 3. Path A — Web UI Zero-SSH Transfer (One-Time Pull URL + `/setup`)

Ideal for moving to a brand-new server with minimal terminal commands:

1. **On the source server (`Admin -> Infrastructure -> Server Migration`):**
   - Go to **Export** and enter a strong passphrase (at least 12 characters). Keep **Enable read-only maintenance mode before dump** enabled so users see clean `503 MAINTENANCE_MODE` responses on writes instead of losing data mid-copy.
   - Wait for export completion, then click **Generate One-Time Pull URL** (default 30 min TTL).
2. **Install Shipyard on the destination server** (copying `.env`'s `SECRET_KEY`), and open `https://<new-host>/setup`.
3. Expand **"Migrating from an existing Shipyard server? Restore from backup"**:
   - Select **One-Time Pull URL**, paste the `https://<old-host>/api/migration/pull/ship_mig_...` URL, enter the bundle passphrase, keep **Reconcile Docker Swarm services automatically** checked, and click **Restore Server**.
4. Verify workloads in `Admin -> Migration -> Verify & Cutover`, switch DNS to the new server IP, and click **Disable Maintenance Mode**.

---

## 4. Path B — Fast 2-Pass SSH Migration (`scripts/migrate.sh sync`)

Best for large persistent volumes (minimizes freeze window to seconds):

```bash
# Run on the source server:
sudo ./scripts/migrate.sh sync \
  --dir /opt/shipyard \
  --target root@new-vps.example.com \
  --include-env
```

What `sync` does:
- **Pass 1 (Live, zero downtime):** Runs `rsync -aHAX --numeric-ids` over SSH to copy volumes, static sites, edge artifacts, and Traefik configs while apps keep serving live traffic.
- **Pass 2 (Freeze & Final Delta):** Enables read-only maintenance mode (via API or `system_config`), runs a quick delta `rsync --delete`, takes a fresh custom-format `pg_dump`, transfers it, runs `pg_restore` on the target, and brings up the Swarm stack.
- Afterward, trigger cluster reconcile on the destination (`POST /api/admin/migration/reconcile` or `Admin -> Migration -> Import & Reconcile -> Reconcile Cluster`), run verification, update DNS, and disable maintenance mode.

*(Add `--dry-run` first to inspect all commands without changing anything, or `--stop-apps` if you have heavy write databases that need complete quiesce during Pass 2.)*

---

## 5. Path C — Offline / S3 Snapshot Export & Restore

Via Web UI:
- **Export -> Also upload bundle to S3 / Cloudflare R2**, or download the `.shpmig` file locally.
- On destination (`/setup` or `Admin -> Migration -> Import`), restore from **S3 Object** or **Upload `.shpmig` File**.

Via CLI:
```bash
# Export encrypted snapshot + SHA-256 sidecar
sudo ./scripts/migrate.sh export \
  --dir /opt/shipyard \
  --include-env \
  --passphrase "choose-a-long-passphrase" \
  --output /root/shipyard-snapshot.tar.gz.enc

# On new server
sudo ./scripts/migrate.sh restore \
  --dir /opt/shipyard \
  --input /root/shipyard-snapshot.tar.gz.enc \
  --passphrase "choose-a-long-passphrase"
```

---

## 6. Path D — Portable Single-Project Migration (Different `SECRET_KEY`s)

When moving one tenant or project from Server A to an unrelated Server B (with different `SECRET_KEY`s):

1. On **Server A**, open `Admin -> Migration -> Export -> Portable Single-Project Export`, select the project, choose a transfer passphrase, and download `project-<id>.shpmig`.
   - Shipyard decrypts `service_envs` using Server A's key inside memory and stores them only inside the Argon2id + AES-256-GCM passphrase-encrypted archive.
2. On **Server B**, open `Admin -> Migration -> Import & Reconcile -> Portable Single-Project Import`:
   - Upload the `.shpmig` bundle, choose the destination organization and optional slug override, enter the transfer passphrase, and import.
   - Server B immediately **re-encrypts** every env var and secret under Server B's own `SECRET_KEY`, restores volumes, networks, static configs, and skips any domains that collide with existing hostnames on Server B.

---

## 7. Re-Joining Worker Nodes & Multi-Region Nodes

After bringing up the new Swarm manager:

```bash
# Obtain join token on new manager:
docker swarm join-token worker

# On each worker VPS (explicitly set --advertise-addr on multi-homed or IPv6 hosts):
sudo bash scripts/worker-setup.sh \
  --token SWMTKN-1-... \
  --manager NEW_MANAGER_IP:2377 \
  --advertise-addr WORKER_IP
```

---

## 8. Post-Migration Verification & Rollback Plan

Run verification on the target host before cutting over DNS:

```bash
sudo ./scripts/migrate.sh verify --dir /opt/shipyard
```

Or via `Admin -> Migration -> Verify & Cutover -> Run Verification Checks`. Confirm:
- PostgreSQL connectivity & row counts match source server.
- Docker Swarm shows expected manager + worker nodes (`ready`) and active services have running replicas.
- Dormant projects remain `stopped` cleanly (verify `0` running tasks in dormant services).
- Every domain gets TLS once DNS resolves to the new host.

**Rollback Plan:** Because migration never modifies or deletes origin data (whether an export, sync, or restore succeeds or fails), rolling back only requires repointing DNS back to the source server IP and clicking **Disable Maintenance Mode** on the source server.

---

## 9. Origin Server Non-Destructive Safety & Graceful Decommission

Shipyard guarantees the **origin server is never broken or erased** during migration:

1. **On Export failure:** If `Enable read-only maintenance mode before dump` was turned on automatically for a failed export, Shipyard automatically reverts maintenance mode back to normal and leaves all databases, volumes, and running containers intact.
2. **On 2-Pass SSH `sync` failure (`scripts/migrate.sh sync`):** If any Pass 2 step fails (`rsync`, `pg_dump`, SSH transfer, or remote `pg_restore`), an automatic `ERR` rollback handler restores every `--stop-apps` scaled Swarm service back to its previous replica count and reverts `maintenance_mode` back to its prior state.
3. **On Import failure (`POST /api/admin/migration/import` / `/setup/restore`):** Shipyard runs two-phase pre-flight validation (passphrase decryption, `manifest.json`, `SECRET_KEY` fingerprint check, ZIP-Slip path sanitization, and `shipyard.dump` presence) *before* writing any files or touching Postgres, reverts maintenance mode if pre-flight fails, and saves an automatic `pre-import-safety-<job_id>.dump` before `pg_restore` runs.
4. **On Success:** The origin server remains intact on disk (in read-only maintenance mode if requested) so you can verify traffic on the new host or roll back safely.

### Retiring the Origin Server Gracefully (Only After Verified Cutover)

1. **Via Web UI (`Admin -> Migration -> Verify & Cutover`):**
   - Use **Gracefully Decommission Origin Server** and type `DECOMMISSION` to confirm.
   - This safely puts the origin into maintenance mode, revokes any unused pull tokens, scales origin Swarm workloads to `0`, and keeps your PostgreSQL database and host volumes preserved on disk.
2. **Via CLI (`scripts/migrate.sh decommission`):**
   - Run on the origin server once DNS has moved and traffic is confirmed healthy on the new host:
   ```bash
   sudo ./scripts/migrate.sh decommission --dir /opt/shipyard
   ```
   - This captures a final safety dump under `/opt/shipyard/origin-final-backup-<timestamp>/shipyard.dump`, drains platform Swarm services, and stops containers via `docker compose down` (without `-v`, preserving persistent volumes on disk).
   - Only pass `--purge-data` if you are permanently erasing all local volumes and Postgres volumes after confirming backups:
   ```bash
   sudo ./scripts/migrate.sh decommission --dir /opt/shipyard --purge-data
   ```

