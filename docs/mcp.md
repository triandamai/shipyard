---
title: Shipyard MCP Server
description: Connect AI coding agents (Claude Code, Cursor, Antigravity) and Nomi to Shipyard over the Model Context Protocol (Streamable HTTP 2025-03-26).
---

# Shipyard MCP Server

Shipyard exposes a native **Model Context Protocol (MCP)** Streamable HTTP server (`2025-03-26`, backward-compatible with `2024-11-05`) directly from the Shipyard API process — no separate bridge or sidecar required.

## Endpoints

| Endpoint | Transport | Notes |
|---|---|---|
| `https://<shipyard>/mcp` | Streamable HTTP (`POST` / `GET` / `DELETE`) | Canonical MCP endpoint |
| `https://<shipyard>/api/mcp` | Alias | Equivalent |
| `https://<shipyard>/openapi/v1/mcp` | Alias | Alongside the Nomi / OpenAPI surface |

- **`POST`**: JSON-RPC 2.0 single and batch requests (`initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/templates/list`, `resources/read`, `prompts/list`, `prompts/get`). Notifications return `202 Accepted`.
- **`GET`**: Server-Sent Events (SSE) stream emitting tenant-filtered `shipyard-watcher` events as MCP `notifications/message` notifications. Accepts `?pattern=deployment.*,container.*,resource.*` (default `*`).
- **`DELETE`**: Closes the `Mcp-Session-Id` session (`204 No Content`).

> Shipyard issues `Mcp-Session-Id` on `initialize` and refreshes it on subsequent calls, while also permitting stateless `POST` calls so multi-replica deployments work without sticky sessions.

---

## Authentication & Scopes

Send any Shipyard bearer credential via `Authorization: Bearer <token>` or `X-API-Key: <token>`:

| Credential | Reachable Organizations | Available Capabilities |
|---|---|---|
| Integration key (`ship_int_...`) | Orgs created by or linked to the integration | All 26 tools (including `nomi_upsert_org` and `nomi_update_org_quota`) when key has `manage` scope |
| Org API key (`ship_...`) | Only the key's own organization | `shipyard_*` + `nomi_*` app/env/publish/domain/secret-ref tools matching key scopes (`read`, `deploy`, `write`, `admin`) |
| Dashboard JWT (`access` token) | Orgs where the user is a member (or all orgs for superadmins) | Full inspection + deployment actions allowed by org role |

### Secret Safety Guarantee

Raw secret values **never enter MCP context**:
- `shipyard_get_service` returns environment variable **names** (`key`) and `is_secret` flags only (`value_encrypted` is never selected).
- `nomi_manage_secrets` supports `list`, `generate`, and `delete` only — `secrets:reveal` is intentionally unexposed over MCP.
- `shipyard_query_logs` reads coalesced multi-line logs from `shipyard-observability` after secret masking has already been applied.

---

## Quick Setup

### Claude Code

```bash
claude mcp add --transport http shipyard https://<shipyard>/mcp \
  --header "Authorization: Bearer <YOUR_SHIP_OR_SHIP_INT_KEY>"
```

### Cursor / Antigravity / MCP JSON Clients

```json
{
  "mcpServers": {
    "shipyard": {
      "type": "http",
      "url": "https://<shipyard>/mcp",
      "headers": {
        "Authorization": "Bearer <YOUR_SHIP_OR_SHIP_INT_KEY>"
      }
    }
  }
}
```

### Nomi Integration

Use Nomi's `manage`-scoped integration key (`ship_int_...`, never the `secrets:reveal` injector key):

- **URL**: `https://<shipyard>/mcp`
- **Headers**: `Authorization: Bearer ship_int_...`
- **SSE Events**: `GET https://<shipyard>/mcp?pattern=deployment.*,publish.*,container.*,resource.*`

---

## Tools (26)

### Core Platform & Observability (15 tools)

| Tool | Description |
|---|---|
| `shipyard_whoami` | Current credential kind, actor, scopes, and accessible orgs |
| `shipyard_list_orgs` | List organizations accessible to caller |
| `shipyard_get_org` | Organization details, quota, projects, and Nomi apps |
| `shipyard_list_plans` | Enabled plans and quota defaults |
| `shipyard_list_projects` | List projects in an organization |
| `shipyard_list_services` | List services in a project or organization |
| `shipyard_get_service` | Service config, domains, containers, deployments, and env var names (no secret values) |
| `shipyard_list_deployments` | Recent deployments for a service |
| `shipyard_get_deployment` | Deployment status, step phases (`validate`/`build`/`configure`/`deploy`/`finalize`), and log tail |
| `shipyard_trigger_deploy` | Trigger a deployment (checks billing, maintenance mode, and parallelism limits) |
| `shipyard_service_action` | Run `start`, `stop`, `restart`, or `redeploy` (wakes dormant environments automatically) |
| `shipyard_query_logs` | Search coalesced, secret-masked multi-line logs (`org`, `project_id`, `service_id`, `level`, `source`, `search`) |
| `shipyard_log_stats` | Hourly/daily log counts and error metrics |
| `shipyard_watcher_status` | Active `shipyard-watcher` sources, handlers, and visible buffered count |
| `shipyard_watcher_events` | Recent deployment, container (`start`/`die`/`oom`), and CPU/memory/disk spike events |

### Nomi & Integration App Lifecycle (11 tools)

| Tool | Description |
|---|---|
| `nomi_upsert_org` *(integration key only)* | Create/update an integration org (`PUT /orgs/{org}`) |
| `nomi_update_org_quota` *(integration key only)* | Update plan, billing status, or quota limits |
| `nomi_upsert_app` | Create/rename app and optionally provision a shared Postgres dev database |
| `nomi_get_app` | App metadata, environments, and dev DB refs |
| `nomi_get_env` | Environment state, services, live URLs, and domain |
| `nomi_publish` | Publish an environment manifest (with `source_url` or re-applying existing source) |
| `nomi_get_publish` | Poll publish status and live URLs (>= 3s interval) |
| `nomi_check_domain` | Check availability + get candidate suggestions for a hostname/subdomain |
| `nomi_set_domain` | Assign or move an environment hostname without republishing |
| `nomi_manage_secrets` | `list`, server-`generate` (`password`, `hex32`, `base64_32`, `uuid`), or `delete` secret refs |
| `nomi_env_action` | Run `restart`, `wake`, `rollback`, `usage`, or `delete_env` |

## Resources & Prompts

- **Static resources**: `shipyard://whoami`, `shipyard://orgs`, `shipyard://plans`, `shipyard://watcher/status`, `shipyard://watcher/events`
- **Templates**: `shipyard://orgs/{org}`, `shipyard://services/{service_id}`, `shipyard://services/{service_id}/logs`, `shipyard://deployments/{deployment_id}`
- **Prompts**: `debug_deployment`, `investigate_service`, `nomi_publish_flow`
