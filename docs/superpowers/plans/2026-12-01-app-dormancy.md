# App Dormancy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Container environments on plans with an idle limit stop after N days without human visitors, serve a branded "sleeping" page, keep their images, and can be woken from Nomi or the dashboard.

**Architecture:**
- The collector records the last visit per environment from Traefik access logs and ignores bots.
- A 10-minute sweeper in the API puts idle environments to sleep: first it writes a high-priority Traefik file route to the backend's `/_dormant` page, then it stops the services.
- A shared wake routine reverses this.
- The image prune becomes list-and-remove, and keeps every image a service still points to.

**Tech Stack:** Rust (axum, sqlx/Postgres, bollard, tokio), Traefik v3 file provider, SvelteKit (Drydock components).

**Spec:** `docs/superpowers/specs/2026-12-01-app-dormancy-design.md`

## Global Constraints

- Migration file: `backend/crates/db/migrations/20250101000070_app_dormancy.sql`.
- `plans.dormant_after_days INT NULL`. Free = 3; others NULL (never).
- Org override: `QuotaPatch.dormant_after_days`. Absent or null = inherit the plan's value; `-1` = never; otherwise ≥ 1.
- `projects` gets three columns: `last_request_at`, `dormant_at` and `woken_at`, all `TIMESTAMPTZ NULL`.
- The migration backfills `last_request_at = NOW()`.
- Collector heartbeat: `system_config` key `last_access_log_seen_at` (RFC 3339 string).
- Sweeper interval: 10 minutes. The sweeper does nothing if the heartbeat is older than 1 hour or missing.
- Dormant Traefik file: `dormant-{project_id first 8 chars}.yml` in `config.traefik.dynamic_config_dir`. Router priority `10000`. Service `shipyard-backend`. Middleware `replacePath` → `/_dormant`.
- Dormant page:
  - HTTP status `503`, no `Retry-After`, no retry button.
  - Title: "This app is sleeping".
  - Body: "It hasn't had visitors for a while, so it was paused. Ask the app's owner to wake it up."
- Webhooks:
  - `app.dormant {org, app, env, dormant_at, idle_days}`.
  - `app.woken {org, app, env, woken_at}`.
- Nomi env `state`: `"running" | "dormant" | "waking"`.
- Services keep `status = 'stopped'` while dormant. `projects.dormant_at` is the only dormancy source of truth.
- Static sites, edge functions and sandboxes are never put to sleep.

## Review Focus

1. **Signal outage.** If Traefik access logs stop (the collector is down, or Traefik is restarted with no access log), no environment may be put to sleep. Pinned in Task 3 by `sweep_skips_when_heartbeat_stale`.
2. **Wake/sleep race.** A wake request lands while the sweeper is putting the same environment to sleep. The result must be awake with no dormant file left behind. Pinned in Task 4 by `guard_rejects_second_claim`.
3. **Environment with domains on only some services.** Visits to any routed service keep the whole environment awake. The workers and databases in it stop too when it sleeps. Pinned in Task 3 by `mixed_env_selected_only_when_all_routed_idle`.
4. **Image referenced by tag vs digest.** `services.image` may be `repo:tag` or `repo@sha256:…`. Either must protect the local image. Pinned in Task 2 by `keep_matches_digest_reference`.
5. **Deploying to a dormant environment.** A successful deploy must clear `dormant_at` and remove the dormant file, or the new version stays hidden behind the sleeping page. Pinned in Task 5 by `deploy_success_clears_dormancy`.

---

### Task 1: Migration and plan/quota setting

**Files:**
- Create: `backend/crates/db/migrations/20250101000070_app_dormancy.sql`
- Modify:
  - `backend/crates/api/src/integration/orgs.rs`: `QuotaLimits`, `QuotaPatch`, `IntegrationPlanOut`, the quota merge and validation;
  - `backend/crates/api/src/admin/mod.rs`: `list_plans`, `create_plan`, `update_plan`;
  - `backend/crates/api/src/plans/mod.rs`;
  - `frontend/src/lib/api/types.ts`;
  - `frontend/src/routes/admin/plan/+page.svelte`.
- Test: `backend/crates/db/tests/sandbox_migrations.rs` pattern → new `backend/crates/db/tests/dormancy_migration.rs`; unit tests in `orgs.rs`.

**Interfaces:**
- Produces:
  - DB columns per Global Constraints.
  - `pub async fn effective_dormant_after_days(db: &PgPool, org_id: Uuid) -> AppResult<Option<i32>>` in a new `backend/crates/api/src/dormancy/settings.rs` (module `crate::dormancy`, with `mod.rs` declaring `settings`). It returns the org override if set: `-1` maps to `None`. Otherwise it returns the plan's value.

- [ ] **Step 1:** Write the migration:
  - `ALTER TABLE plans ADD COLUMN IF NOT EXISTS dormant_after_days INT NULL`;
  - `UPDATE plans SET dormant_after_days = 3 WHERE name = 'free'`;
  - the per-org override column alongside the existing `org_quota` columns (`dormant_after_days INT NULL`);
  - the three `projects` columns;
  - `UPDATE projects SET last_request_at = NOW()`;
  - a partial index `projects_dormant_idx ON projects (dormant_at) WHERE dormant_at IS NOT NULL`.
- [ ] **Step 2:** Write the failing test `dormancy_migration_backfills_and_defaults`. After the migrations run:
  - free has `dormant_after_days = 3`;
  - pro and max have NULL;
  - a pre-existing project row has `last_request_at IS NOT NULL` and `dormant_at IS NULL`.

  Run: `cargo test -p shipyard-db --test dormancy_migration`. Expected: FAIL (the column does not exist) before Step 1 is applied, PASS after.
- [ ] **Step 3:** Write the failing unit tests in `orgs.rs`:
  - `quota_patch_dormant_minus_one_means_never`: a patch `{"dormant_after_days": -1}` validates, and it resolves to `None` through the same mapping `effective_dormant_after_days` uses (factor it as `fn resolve_dormant(plan: Option<i32>, override_: Option<i32>) -> Option<i32>`).
  - `quota_patch_dormant_zero_rejected`: `0` is rejected with the existing "-1 (unlimited) or >= 1" error.
  - `resolve_dormant(Some(3), None) == Some(3)`.
  - `resolve_dormant(Some(3), Some(7)) == Some(7)`.
  - `resolve_dormant(None, Some(5)) == Some(5)`.
- [ ] **Step 4:** Implement the following, then run `cargo test -p shipyard-api --lib integration::orgs` and expect PASS:
  - the `dormant_after_days` field through `QuotaPatch`, `QuotaLimits` and `IntegrationPlanOut`;
  - the admin plan create, update and list endpoints;
  - the public `/plans` endpoint;
  - `resolve_dormant`;
  - `effective_dormant_after_days`.
- [ ] **Step 5:** On the admin plan page, add a "Sleep after idle (days)" number input. Empty means never. Use the existing Drydock form field component the other plan fields use, and add the field to the plan type in `types.ts`. Run `cd frontend && npm run check` and expect 0 errors.
- [ ] **Step 6:** Commit `feat(dormancy): plan and org idle-limit setting`.

### Task 2: Image prune that keeps referenced images

**Files:**
- Modify:
  - `backend/crates/docker/src/engine.rs`: trait plus Bollard impl; add `remove_image`.
  - `backend/crates/docker_worker/src/orphans.rs`: `prune_unused_docker_images_if_due`.
  - `backend/crates/api/src/settings/mod.rs:1764`.
  - `backend/crates/api/src/admin/mod.rs:1348`.
- Create: `backend/crates/docker/src/prune.rs` (pure selection logic).
- Test: unit tests in `prune.rs`.

**Interfaces:**
- Produces:
  - `pub fn images_to_remove(images: &[ImageSummary], in_use_ids: &HashSet<String>, keep_refs: &HashSet<String>) -> Vec<String>`. It returns the image ids to delete.
  - Trait method `async fn remove_image(&self, id: &str) -> AppResult<()>`.
  - Trait method `async fn prune_unused_images_except(&self, keep_refs: &HashSet<String>) -> AppResult<u64>`, which uses `list_all_images`, `list_all_containers` (all states) and `images_to_remove`.
  - `pub async fn referenced_service_images(db: &PgPool) -> HashSet<String>` in `docker_worker/src/orphans.rs`. It returns `SELECT DISTINCT image FROM services WHERE image IS NOT NULL AND image <> ''`.

- [ ] **Step 1:** Write the failing tests in `prune.rs`:
  - `keeps_image_used_by_container`;
  - `keeps_image_matching_keep_tag`: keep `registry.local/ns/app:abc`, and the image tags include it;
  - `keep_matches_digest_reference`: keep `registry.local/ns/app@sha256:deadbeef`. The image's id is `sha256:deadbeef…` and it has no tag. Kept;
  - `keep_matches_without_docker_io_prefix`: keep `nginx:1.27`, and the image tag is `docker.io/library/nginx:1.27`. Kept;
  - `removes_unreferenced_tagged_image`;
  - `removes_dangling_image`: no tags, not in use, not kept. Removed.

  Run: `cargo test -p shipyard-docker prune` and expect FAIL.
- [ ] **Step 2:** Implement `images_to_remove`. Normalise both sides by stripping a leading `docker.io/` and `docker.io/library/`. A keep ref containing `@sha256:` matches when the image id ends with that digest. Run the tests and expect PASS.
- [ ] **Step 3:** Add `remove_image` (Bollard `remove_image` with `force: false`; a conflict error is logged and skipped, not fatal) and `prune_unused_images_except`. Delete `prune_unused_images` from the trait and replace all three call sites with `prune_unused_images_except(&referenced_service_images(db).await)`. Run `cargo check --workspace` and expect it to compile.
- [ ] **Step 4:** Commit `fix(docker): image prune keeps images referenced by services`.

### Task 3: Visit tracking and the sweeper selection

**Files:**
- Create:
  - `backend/crates/collector/src/visits.rs`: user-agent filter, service-id parse, and the buffer flush;
  - `backend/crates/api/src/dormancy/sweeper.rs`: selection query and the loop.
- Modify:
  - `backend/crates/collector/src/runtime.rs:233`: feed every Traefik line to `visits` before the quiet filter;
  - `backend/crates/collector/src/runtime.rs` `spawn`: start the flush task;
  - `backend/crates/api/src/main.rs`: spawn the sweeper next to `sandbox_runtime::reaper::run`.
- Test: unit tests in `visits.rs`; `backend/crates/api/tests/dormancy_sweeper.rs` (DB test, same harness as `tests/sandbox_reaper.rs`).

**Interfaces:**
- Consumes: Task 1 columns, `effective_dormant_after_days`.
- Produces:
  - `pub fn is_bot_user_agent(ua: Option<&str>) -> bool`.
  - `pub fn service_id_from_traefik_name(name: &str) -> Option<Uuid>`. It accepts `svc<32 hex>@docker` and also router names of the form the engine builds per hostname. For routers, it returns `None` and lets the host fallback resolve.
  - `pub struct VisitBuffer` with `record(&self, line: &serde_json::Value)` and `async fn flush(&self, db: &PgPool)`.
    - Flush updates `projects.last_request_at` for the service ids it collected. For hostnames whose names didn't resolve, it looks them up via `domains.hostname → service_id`.
    - Flush always upserts `system_config.last_access_log_seen_at` when any line was seen since the last flush.
  - `pub async fn select_idle_envs(db: &PgPool, now: DateTime<Utc>) -> AppResult<Vec<IdleEnv>>`, where `pub struct IdleEnv { pub project_id: Uuid, pub org_id: Uuid, pub idle_days: i32 }`.
  - `pub async fn access_log_healthy(db: &PgPool, now: DateTime<Utc>) -> bool`.

- [ ] **Step 1:** Write the failing tests in `visits.rs`:
  - `is_bot_user_agent`: true for `None`, `""`, `"UptimeRobot/2.0"`, `"Mozilla/5.0 (compatible; Googlebot/2.1)"`, `"curl/8.4.0"`, `"Better Stack Better Uptime Bot"` and `"Uptime-Kuma/1.23"`; false for a Chrome desktop UA and a Safari iOS UA;
  - `service_id_from_traefik_name("svc0193a1b2c3d4e5f60718293a4b5c6d7e@docker")` returns that UUID;
  - `service_id_from_traefik_name("api@internal")` returns `None`.

  The bot pattern list is the spec's exact list, as one `const BOT_UA_PATTERNS: &[&str]`.
- [ ] **Step 2:** Implement `visits.rs`, wire `record` into the Traefik branch of `runtime.rs` before `is_quiet_access_line`, and flush every 60 s. Run `cargo test -p shipyard-collector visits` and expect PASS.
- [ ] **Step 3:** Write the failing DB tests in `tests/dormancy_sweeper.rs`. Each seeds an org on free (3 days) with one project, one `running` git service and one domain.
  - `selects_env_idle_past_limit`: `last_request_at` = now − 4 d, the last successful deploy 5 d ago → selected, with `idle_days = 3`.
  - `skips_recent_visit`: `last_request_at` = now − 1 d → not selected.
  - `recent_deploy_or_wake_restarts_clock`: visit 10 d ago, but a successful deploy `finished_at` 1 d ago → not selected. The same holds with `woken_at` 1 d ago.
  - `skips_env_without_domains`: no domain rows → not selected.
  - `skips_paid_plan`: org on `pro` → not selected.
  - `skips_already_dormant`: `dormant_at` is set → not selected.
  - `mixed_env_selected_only_when_all_routed_idle`: two services, one with a domain and one worker. `last_request_at` (environment-level) 4 d ago → selected. 1 d ago → not selected.
  - `sweep_skips_when_heartbeat_stale`: `access_log_healthy` is false when the `last_access_log_seen_at` key is missing or 2 h old, and true when it is 5 min old.
- [ ] **Step 4:** Implement `select_idle_envs` (one SQL query using `GREATEST(last_request_at, max successful deployment finished_at for the project's services, woken_at, created_at)` and the effective-limit join) and `access_log_healthy`. Run `cargo test -p shipyard-api --test dormancy_sweeper` and expect PASS.
- [ ] **Step 5:** Commit `feat(dormancy): track human visits and select idle environments`.

### Task 4: Sleep, wake, the dormant route and the page

**Files:**
- Create:
  - `backend/crates/api/src/dormancy/lifecycle.rs`: `sleep_env`, `wake_env`, the guard;
  - `backend/crates/api/src/dormancy/traefik.rs`: write and remove the dormant file.
- Modify:
  - `backend/crates/engine/src/error_pages.rs`: add `pub fn render_dormant() -> String`, reusing the template;
  - `backend/crates/api/src/main.rs`: `GET /_dormant` route next to `/_errors/:file`;
  - `backend/crates/api/src/dormancy/sweeper.rs`: the loop calls `sleep_env` for each `IdleEnv`.
- Test: unit tests in `traefik.rs` and `lifecycle.rs`; `error_pages.rs` test.

**Interfaces:**
- Consumes: `select_idle_envs`, `access_log_healthy`, `hostname_to_router_name` and `is_convenience_domain` from `crate::resources`, and `shipyard_db::events::emit` (as used in `integration/apps.rs`).
- Produces:
  - `pub fn render_dormant_routes(project_id: Uuid, domains: &[(String, bool)], http_ep: &str, https_ep: &str, cert_resolver: &str) -> String`.
  - `pub async fn write_dormant_route(state: &AppState, project_id: Uuid) -> AppResult<()>`.
  - `pub async fn remove_dormant_route(state: &AppState, project_id: Uuid)`.
  - `pub fn dormant_file_name(project_id: Uuid) -> String`.
  - `pub async fn sleep_env(state: &AppState, project_id: Uuid, idle_days: i32) -> AppResult<()>`.
  - `pub async fn wake_env(state: &AppState, project_id: Uuid) -> AppResult<WakeOutcome>`, where `pub enum WakeOutcome { Woken, AlreadyAwake, InProgress }`.
  - `pub fn spawn_wake(state: AppState, project_id: Uuid) -> WakeOutcome`. It claims the guard, spawns `wake_env`, and returns `InProgress` if it was already claimed.
  - `pub fn env_state(dormant_at: Option<DateTime<Utc>>, project_id: Uuid) -> &'static str`. It returns `"waking"` if the guard holds the project, else `"dormant"` or `"running"`.
  - The guard: `static IN_FLIGHT: LazyLock<Mutex<HashSet<Uuid>>>`, with `fn claim(id) -> Option<Guard>`. A `Guard` releases on `Drop`, so a panic doesn't leave the id stuck.

- [ ] **Step 1:** Write the failing tests:
  - `dormant_file_name(Uuid::parse_str("0193a1b2-…"))` returns `"dormant-0193a1b2.yml"`.
  - `render_dormant_routes` with one TLS custom domain and one convenience domain:
    - each domain gets `-http` and `-https` routers with `priority: 10000`;
    - `service: shipyard-backend`;
    - a `replacePath` middleware with `path: "/_dormant"`;
    - `certResolver: <resolver>` only on the custom domain;
    - `tls: {}` on the convenience one.
  - `guard_rejects_second_claim`: claiming the same id twice gives `None` the second time. After the first guard is dropped, a claim succeeds.
  - `render_dormant_contains_copy`: the output contains "This app is sleeping" and "Ask the app's owner to wake it up." and no `location.reload`.
- [ ] **Step 2:** Implement `traefik.rs`, modelled on `static_deployments/traefik.rs`:
  - domains come from `domains d JOIN services s ON s.id = d.service_id WHERE s.project_id = $1`;
  - the cert resolver is the one the engine uses at `engine/src/lib.rs:4285`;
  - a missing `dynamic_config_dir` is an error for `write_dormant_route`, so sleep aborts before anything stops.

  Implement `render_dormant`, and the `/_dormant` handler returning 503 with `Cache-Control: no-store`. Run the tests and expect PASS.
- [ ] **Step 3:** Implement `sleep_env`, in this order:
  1. claim the guard (if not claimed, return Ok);
  2. `write_dormant_route`;
  3. stop the services, routed ones first, then others, then `service_type = 'database'`. Swarm uses `scale_service(name, 0)`; compose uses the stop logic from `shorthand.rs::compose_stop`. Move that helper into `crate::compose` as `pub async fn compose_stop` and `compose_start` so both callers share it;
  4. `UPDATE services SET status = 'stopped', replicas = 0`, saving the previous replicas to `services.replicas_before_dormant` (Task 1);
  5. `UPDATE projects SET dormant_at = NOW()`;
  6. audit `env.dormant`;
  7. if the project belongs to an integration app, emit `app.dormant` with the Global Constraints payload.

  If anything fails after step 2, log it and leave `dormant_at` NULL with the route removed, so the app is never half-asleep behind the page.
- [ ] **Step 4:** Implement `wake_env`, in this order:
  1. claim the guard;
  2. if `dormant_at` is NULL, return `AlreadyAwake`;
  3. start the services: databases first, then others, then routed ones. Swarm restores `replicas_before_dormant` (minimum 1); compose runs `compose_start`;
  4. poll `list_tasks` or `compose ps` until running, every 2 s, for up to 60 s;
  5. `remove_dormant_route`;
  6. `UPDATE projects SET dormant_at = NULL, woken_at = NOW()`, and set the services back to `running`;
  7. audit `env.woken`, and emit `app.woken`.

  If the readiness wait times out, still remove the route and clear dormancy: the app's own 502 is more honest than "sleeping". Log a warning.
- [ ] **Step 5:** Wire the sweeper loop: every 600 s, if `access_log_healthy`, call `sleep_env` sequentially for each env from `select_idle_envs` and log failures per env. Run `cargo test -p shipyard-api --lib dormancy` and `cargo check --workspace`. Expect PASS and a clean compile.
- [ ] **Step 6:** Commit `feat(dormancy): sleep and wake environments behind a branded page`.

### Task 5: Implicit wakes, teardown, and orphans

**Files:**
- Modify:
  - `backend/crates/engine/src/lib.rs:1854`: deployment success;
  - `backend/crates/api/src/integration/apps.rs`: `restart_env`;
  - `backend/crates/api/src/deployments/mod.rs`: `start_service` and the restart path;
  - `backend/crates/api/src/projects/teardown.rs`: `teardown_project`;
  - `backend/crates/docker_worker/src/orphans.rs`: stale `dormant-*.yml` in the Traefik dynamic dir.
- Test: `backend/crates/api/tests/dormancy_sweeper.rs` (extend).

**Interfaces:**
- Consumes: `remove_dormant_route`, `wake_env`, `dormant_file_name`.
- Produces: `pub async fn clear_dormancy(db: &PgPool, dynamic_dir: Option<&str>, project_id: Uuid)` in `crate::dormancy::traefik`. It deletes the file and sets `dormant_at = NULL, woken_at = NOW()`. It lives in a place the engine crate can call; if the engine can't depend on `api`, put it in `shipyard_engine::dormancy` and have the api re-export it.

- [ ] **Step 1:** Write the failing test `deploy_success_clears_dormancy`: seed a dormant project with a dormant file in a temp dir, call `clear_dormancy`, and assert the file is gone, `dormant_at IS NULL` and `woken_at IS NOT NULL`. Run it and expect FAIL.
- [ ] **Step 2:** Implement `clear_dormancy`, then call it:
  - from the engine right after `SET status = 'success'`;
  - from teardown, as the remove-file part.

  For an environment that is dormant, `restart_env` and dashboard `start_service` call `wake_env` instead of their current logic. The orphan scan reports `dormant-*.yml` files whose 8-char prefix matches no `projects.id`, as type `directory`, with the file path. Run the tests and expect PASS.
- [ ] **Step 3:** Commit `feat(dormancy): deploys, restarts and teardown clear dormancy`.

### Task 6: Nomi integration API, webhooks and docs

**Files:**
- Modify:
  - `backend/crates/api/src/integration/apps.rs`: `get_app` and `get_env` output, new wake routes;
  - `backend/crates/api/src/integration/mod.rs`: the route table test list;
  - `backend/crates/api/src/integration/webhooks.rs`: add the event names to any allowed or known list;
  - `landing/src/content/docs/nomi.md`;
  - `scripts/check-nomi-integration.py`.
- Test: `integration/mod.rs` route test; unit test for the env JSON.

**Interfaces:**
- Consumes: `spawn_wake`, `env_state`, `effective_dormant_after_days`.
- Produces:
  - `POST /orgs/:org/apps/:app/envs/:env/wake` → `202 {app, env, state: "waking"}`, or `200 {app, env, state: "running"}` when it is already awake.
  - `POST /orgs/:org/apps/:app/wake` → `202 {app, environments: [{env, state}]}`.
  - Both require `SCOPE_MANAGE`-equivalent write access, like `restart_env`.

- [ ] **Step 1:** Add `(Method::POST, "/openapi/v1/integration/orgs/my-org/apps/my-app/envs/production/wake")` and `(Method::POST, "/openapi/v1/integration/orgs/my-org/apps/my-app/wake")` to the route test list in `integration/mod.rs`. Run `cargo test -p shipyard-api --lib integration` and expect FAIL (404).
- [ ] **Step 2:** Implement both handlers. Add `state`, `dormant_at`, `last_request_at` and `dormant_after_days` to each environment object in `get_app` and `get_env`. Run the tests and expect PASS.
- [ ] **Step 3:** In `nomi.md`:
  - add a "Dormancy" section covering when environments sleep, that bots don't count, the env fields, both wake routes with example responses, and both webhook payloads;
  - add `dormant_after_days` to the plans and quota docs.

  In `check-nomi-integration.py`, call env wake on an awake env and assert `200` with `state == "running"`.
- [ ] **Step 4:** Commit `feat(integration): dormancy state, wake endpoints and webhooks for Nomi`.

### Task 7: Dashboard wake

**Files:**
- Create: `backend/crates/api/src/dormancy/routes.rs` (`POST /projects/:project_id/wake`).
- Modify:
  - `backend/crates/api/src/main.rs` (merge routes);
  - the project API response that the project page reads (add `dormant_at`, `state`);
  - `frontend/src/lib/api/types.ts`;
  - `frontend/src/routes/orgs/[orgSlug]/projects/[projectSlug]/+page.svelte` (banner);
  - `frontend/src/routes/orgs/[orgSlug]/projects/+page.svelte` (badge).
- Test: handler unit test for the permission check; `npm run check`.

**Interfaces:**
- Consumes: `spawn_wake`, `env_state`; the permission helper `start_service` uses in `deployments/mod.rs`.
- Produces: `POST /api/projects/:project_id/wake` → `202 {state: "waking"}` or `200 {state: "running"}`.

- [ ] **Step 1:** Implement the route with the same membership/permission check as `start_service` for the project. Run `cargo check -p shipyard-api` and expect a clean compile.
- [ ] **Step 2:** On the project page, when `state === "dormant"`, show a Drydock alert or banner. Copy:
  - "This environment is sleeping. It had no visitors for {N} days."
  - a **Wake** button.

  Clicking posts the wake, switches the banner to "Waking…", and polls the project every 3 s until the state is `running`. The project list shows a "Sleeping" badge using the existing status-badge component. Follow the Drydock memory note and never use `class:` directives on components. Run `cd frontend && npm run check` and expect 0 errors.
- [ ] **Step 3:** Commit `feat(dashboard): sleeping banner and wake button`.

### Task 8: End-to-end verification

- [ ] **Step 1:** Run `cargo test --workspace` and `cd frontend && npm run check`. Expect all to pass.
- [ ] **Step 2:** On a dev stack:
  1. Set the free plan to 1 day.
  2. Set a free env's `last_request_at` and its deploy `finished_at` back 2 days in SQL.
  3. Set `last_access_log_seen_at` to now.
  4. Trigger one sweep (temporarily lower the interval, or call the sweep fn from a debug route not committed).
  5. Check four things:
     - `curl -sI https://<env domain>` gives `503` and the body contains "This app is sleeping";
     - `docker service ls` shows 0/0;
     - `docker images` still lists the image;
     - after running the prune from the admin button, the image is still listed.
  6. `POST …/wake` gives `202`; within 60 s the domain serves the app and `dormant-*.yml` is gone.
- [ ] **Step 3:** With a `curl -A "UptimeRobot/2.0"` loop against the domain, confirm `last_request_at` does not move. A browser visit does move it.
