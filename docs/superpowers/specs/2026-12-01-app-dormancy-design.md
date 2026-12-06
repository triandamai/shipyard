# App dormancy (free-tier idle sleep)

## Intent

Free-tier apps that nobody visits keep containers running and use server
resources for nothing. After an admin-set number of days without visitor
traffic, an app environment goes **dormant**:
- its containers stop;
- its domains show a branded "this app is dormant, ask the owner to wake it up" page.

Nomi can see that an environment is dormant and wake it.

## Goals

- Container environments on plans with an idle limit go dormant after N days with no visitor requests.
- Admins set N per plan in the existing admin plan page. Free starts at 3 days, and paid plans are off.
- Visiting a dormant environment's domain shows a branded dormant page. Visitors never wake the app.
- Nomi integration:
  - dormant state on the app and env GETs;
  - wake endpoints;
  - `app.dormant` and `app.woken` webhooks.
- Dormant environments keep their Docker images on the node, so waking needs no rebuild or registry pull.

## Non-goals

- Static sites (nginx-static) and edge functions never go dormant. They cost almost nothing to keep up.
- No automatic wake on visit, and no "waking up…" holding page.
- No dormancy for sandboxes. They have their own reaper.
- No billing or plan-upgrade prompts on the dormant page.

## Anti-goals (failures even if it "works")

- A dormant app loses its image and can't come back without a rebuild.
- An app that is actively being visited is put to sleep. This could happen if the activity signal is missing or wrong, so the default when unsure is **stay awake**.
- A fresh deploy goes dormant immediately because it has had no traffic yet.
- Waking an app leaves the dormant page in front of the running containers, or sleeping leaves Traefik returning 404 or 502 instead of the dormant page.

## Current state (what exists)

- **Plans.** The `plans` table (`free`, `pro`, `max`) is edited in `frontend/src/routes/admin/plan`. Per-org quota overrides live in `integration/orgs.rs` (`QuotaPatch`).
- **Traffic signal: not wired today.**
  - Neither `environment_traffic_samples` (`integration/metrics.rs`) nor `request_rollups_1m` (`collector/traefik_tailer.rs`) is filled in production.
  - `record_traffic_sample` and `TraefikTailer` have no non-test callers.
  - The collector (`collector/src/runtime.rs`) already streams the Traefik container's stdout, which carries the JSON access log. `is_quiet_access_line` then drops every line below 5xx.
  - Swarm app routers and services use `svc{service_id.simple()}` names (`engine/src/lib.rs` around line 4210). Each access-log line's `ServiceName` and `RouterName` therefore identify the Shipyard service.
- **Stop and start.**
  - Swarm services: `docker.scale_service(name, 0|1)` (`deployments/mod.rs`).
  - Compose services: `docker compose stop` (`shorthand.rs`) and `compose up -d` (engine).
- **Image cleanup.**
  - `prune_unused_images` (Docker prune with `dangling=false`) runs daily from `docker_worker/src/orphans.rs`, and also from the admin prune buttons (`settings/mod.rs`, `admin/mod.rs`).
  - It removes every image that no container references. A Swarm service scaled to 0 has no containers, so its image would be deleted.
  - Registry artifact cleanup keys off `services.image`, so it is already safe.
- **Routing and error pages.**
  - Traefik has a file provider at `/etc/traefik/dynamic`.
  - The backend serves branded pages at `/_errors/<status>.html` (`engine/src/error_pages.rs`, `api/src/main.rs`).

## Approaches

### Dormant page routing

**A. Re-route the domain (chosen).** On sleep, write a Traefik dynamic file that routes the environment's domains, at high priority, to the backend's dormant page. Delete the file on wake. This is exact and immediate, and it doesn't depend on what Traefik does with a service that has zero tasks.

B. Rewrite the 502 page based on the host. Rejected for two reasons:
- a Swarm service at 0 replicas loses its Docker-provider router, so the visitor gets a 404, not a 502;
- the errors middleware isn't environment-aware.

### Keeping images

**A. Replace the blanket prune with list-and-remove (chosen).**
- List the local images.
- Protect every image that a dormant environment's service points to (`services.image`), or that any non-deleted service points to.
- Remove only the unreferenced images that are not protected.
- Both the daily job and the admin buttons use it.

B. Keep stopped containers so Docker's prune leaves the images alone. Rejected: this works for compose but not for Swarm, and the admin "prune containers" button would still remove them.

## Design

### Data

New migration:
- `plans.dormant_after_days INT NULL`. NULL means never. Set free to 3; pro and max stay NULL.
- Per-org override: an optional `dormant_after_days` in the org quota override. It follows the existing `QuotaPatch` merge: null or absent means use the plan's value, and -1 means never.
- `projects` (one row per environment):
  - `last_request_at TIMESTAMPTZ NULL`;
  - `dormant_at TIMESTAMPTZ NULL` (NULL means awake);
  - `woken_at TIMESTAMPTZ NULL`.

### Activity signal

In the collector, before the quiet-line filter drops a Traefik access line:
1. Parse `ServiceName` (or `RouterName`), strip `@docker` or `@file`, and match the `svc<32hex>` form to a service id.
2. Add that service id to an in-memory "seen" set.
3. Once a minute, flush the set with one `UPDATE projects SET last_request_at = NOW() WHERE id IN (SELECT project_id FROM services WHERE id = ANY($1))`.

**Bots don't count.** Skip a line, so it doesn't count as a visit, when either of these is true:
- its `request_User-Agent` is empty;
- its `request_User-Agent` matches a known bot or monitor pattern (case-insensitive): `bot`, `crawler`, `spider`, `slurp`, `uptimerobot`, `pingdom`, `statuscake`, `betteruptime`, `better stack`, `freshping`, `site24x7`, `hetrixtools`, `uptime-kuma`, `newrelicpinger`, `datadog`, `checkly`, `healthcheck`, `curl/`, `wget/`, `python-requests`, `go-http-client`, `headlesschrome`, `lighthouse`.

The list is a constant in one module with unit tests. Real browsers count as visitors whatever the status code.

**Rollout safety.** Existing environments have no traffic history, so:
- the migration backfills `last_request_at = NOW()` for every existing project;
- the sweeper refuses to put anything to sleep unless the collector has seen at least one Traefik access-log line in the last hour. The collector stores that time in `system_config` key `last_access_log_seen_at`, refreshed with the per-minute flush.

An install whose Traefik writes no access log (one that never got the access-log patch) therefore never puts anything to sleep instead of putting everything to sleep.

Requests served by the dormant page are not app traffic, and they don't match `svc…`, so they never wake or refresh anything. Compose services' router names need the same mapping; the builder confirms their label naming (see Left to the builder).

### Sweeper

A loop in the API process runs every 10 minutes, like the sandbox reaper. It picks the environments where all of these are true:
- the org's effective `dormant_after_days` is not null;
- `dormant_at IS NULL`;
- the environment has at least one running container service **with a domain**. Environments with no routable service, such as workers or bots only, can never get visitor traffic, so they never go dormant;
- `GREATEST(last_request_at, last successful deploy finished_at, woken_at, created_at) < NOW() - N days`.

Using the last deploy and the last wake as idle-clock starts prevents fresh deploys and just-woken environments from sleeping right away. If no signal exists at all, it falls back to `created_at`.

For each environment, **sleep**:
1. Write the dormant Traefik file **first**, so there is never a gap where Traefik returns a 404.
2. Stop **all** of its container services, databases included. Routed services stop first, then the others, then databases last. Swarm scales to 0, and compose runs `stop`.
3. Mark the services `status = 'stopped'`, the existing value that the rest of the code already understands. Dormancy is tracked **only** on `projects.dormant_at`, which is the source of truth. The builder confirms that no reconcile loop scales `stopped` services back up.
4. Set `dormant_at = NOW()`.
5. Audit `env.dormant`, and emit the `app.dormant` webhook for integration apps.

Each environment runs in its own transaction, so a failure on one doesn't stop the others. A per-env in-process guard set prevents the sweeper and a wake from overlapping, following the pattern of `TERMINATING` in `integration/apps.rs`.

### Wake

1. Start the services, databases first: Swarm scales back to their previous replicas (≥ 1), compose runs `up -d`.
2. Wait for the services to be running, or a short timeout.
3. Delete the dormant Traefik file.
4. Clear `dormant_at`, and set `woken_at = NOW()`.
5. Audit, and emit `app.woken`.

The wake runs in the background and returns `202`, like delete. Waking an environment that is already awake is a no-op `200` or `202`.

### Dormant routing file

- Filename: `dormant-{project_id[..8]}.yml` in the Traefik dynamic dir. It is derived from the id, never from a slug.
- Contents: one router per environment domain (custom domains plus generated hostnames) with:
  - `rule: Host(...)`;
  - `priority` above the app routers (for example 10000);
  - both `web` and `websecure` entrypoints, with TLS kept the same as the app's routers;
  - service: `shipyard-backend`, with a `replacePath` to `/_dormant`.
- The backend serves `GET /_dormant` with a page rendered from the shared error-page template with dormant copy:
  - title: "This app is sleeping";
  - body: "It hasn't had visitors for a while, so it was paused. Ask the app's owner to wake it up.";
  - no retry button;
  - status `503` with `Retry-After` omitted. It uses 503 so crawlers don't index it as content.

### Images

Add `prune_unused_images_except(keep: &HashSet<String>)` to the Docker engine:
1. List the images.
2. For each image that no container uses (including stopped containers), remove it unless one of its repo tags or digests is in `keep`.

The daily prune and both admin prune endpoints call it with `keep` = every non-null `services.image` for services in environments with `dormant_at IS NOT NULL`.

My call: protect **all** current `services.image`, not only dormant ones. It costs the same, and it also protects stopped-by-user services. `dangling` (untagged) images are still pruned.

### Nomi integration

- **GET app and env:** each environment gets:
  - `"state": "running" | "dormant" | "waking"`;
  - `dormant_at` and `last_request_at`;
  - `dormant_after_days`, so Nomi can say "will sleep after N days without visitors".
- **Wake one environment:** `POST /orgs/{org}/apps/{app}/envs/{env}/wake` returns `202 {app, env, state: "waking"}`.
- **Wake the whole app:** `POST /orgs/{org}/apps/{app}/wake` returns `202` and wakes every dormant environment.
- **Webhooks:**
  - `app.dormant {org, app, env, dormant_at, idle_days}`;
  - `app.woken {org, app, env, woken_at}`.
- **Plans and quota:** `GET /plans` and the quota endpoints expose `dormant_after_days`.
- Docs: a new "Dormancy" section in `landing/src/content/docs/nomi.md`. `scripts/check-nomi-integration.py` gets a wake call that's a no-op on an awake app.

### Dashboard

- `POST /projects/{project_id}/wake` (environment-level) uses the same permission as starting a service. It returns `202` and runs the same wake routine as Nomi.
- On a dormant environment's project page, show a banner: "This environment is sleeping. It had no visitors for N days." with a **Wake** button. It polls until the environment is running. The banner uses the Drydock components.
- The project list shows a "Sleeping" badge on dormant environments.

### Interactions to handle

- **Deploy or publish to a dormant environment.** This implicitly wakes it: deleting the dormant file and clearing `dormant_at` are part of a successful deploy.
- **Restart.** Restarting a dormant environment wakes it. My call.
- **Deleting an app or org with dormant environments.** Teardown removes the dormant file as well.
- **Orphan scanner.** Dormant environments still have their project rows, so they are not orphans. `dormant-*.yml` files whose project is gone are cleaned like other stale dynamic files.
- **Plan change.** Moving to a plan with no idle limit wakes nothing automatically, but the sweeper stops selecting the org. My call: dormant environments stay dormant until woken.

## Decided with the user

- Only visitor traffic to the domain or app counts as activity.
- The idle limit is admin-configurable.
- Visitors see a "dormant, ask the owner" page and cannot wake the app.
- Nomi can wake an app and read its dormant status.
- The image cleanup must not delete images of dormant apps.
- Routing approach A, image approach A.
- Bots and uptime monitors are not visitors.
- The dashboard gets a Wake button as well as Nomi.

## Calls I made (check these)

- Bots are detected by a user-agent substring list. An empty user-agent counts as a bot.

- Rollout backfills `last_request_at` and gates the sweeper on access logs actually being seen.
- All services in a dormant environment stop, databases included. Environments without any domain never go dormant.
- Services stay `stopped`, and dormancy lives only on the project row.

- The setting is per plan (free = 3 days, paid = off), with a per-org override.
- Dormancy is per environment, and the idle clock starts from the latest of last request, last deploy, last wake, and creation.
- Static sites and edge functions are excluded.
- The dormant page returns 503.
- The image prune protects every service's image, not only dormant ones.
- A deploy or restart to a dormant environment wakes it.

## Left to the builder

- Router and service naming for compose-type services in access logs. Map them to a service or environment the same way, or fall back to matching `RequestHost` against env domains.
- Whether to store the pre-sleep replica count on the service row or always restore to 1.
- Exact wake readiness check and timeout.
- Admin UI placement of `dormant_after_days` on the plan page.
- Tests: the sweeper selection query (pure SQL on a test DB, like `sandbox_reaper.rs`), the access-log service-id parsing, `prune_unused_images_except` filtering, and the integration wake routes in the route table test in `integration/mod.rs`.
