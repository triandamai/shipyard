use chrono::{Duration, Utc};
use shipyard_api::dormancy::sweeper::{access_log_healthy, select_idle_envs};
use sqlx::PgPool;
use uuid::Uuid;

fn test_database_url() -> String {
    std::env::var("TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://shipyard:shipyard@localhost:5432/shipyard".to_string())
}

async fn pool() -> PgPool {
    let pool = shipyard_db::init_pool(&test_database_url(), 5).await.expect("connect");
    shipyard_db::run_migrations(&pool).await.expect("migrate");
    pool
}

struct Env {
    project_id: Uuid,
    service_id: Uuid,
}

/// Org on `plan` with one project (created 30 d ago), one running git service and (optionally) one domain.
async fn seed_env(pool: &PgPool, plan: &str, with_domain: bool) -> Env {
    let suffix = Uuid::new_v4().simple().to_string();
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug, plan_id) VALUES ($1, $2, $3, (SELECT id FROM plans WHERE name = $4))")
        .bind(org_id).bind(format!("org-{suffix}")).bind(format!("org-{suffix}")).bind(plan).execute(pool).await.unwrap();
    let project_id = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, org_id, name, slug, directory_path, created_at) VALUES ($1, $2, $3, $3, $4, NOW() - interval '30 days')")
        .bind(project_id).bind(org_id).bind(format!("p-{suffix}")).bind(format!("/tmp/{suffix}")).execute(pool).await.unwrap();
    let service_id = add_service(pool, project_id, "git", with_domain).await;
    Env { project_id, service_id }
}

async fn add_service(pool: &PgPool, project_id: Uuid, ty: &str, with_domain: bool) -> Uuid {
    let suffix = Uuid::new_v4().simple().to_string();
    let service_id = Uuid::new_v4();
    sqlx::query("INSERT INTO services (id, project_id, name, slug, type, status, replicas, ports) VALUES ($1, $2, $3, $3, $4::service_type, 'running', 1, '[]'::jsonb)")
        .bind(service_id).bind(project_id).bind(format!("s-{suffix}")).bind(ty).execute(pool).await.unwrap();
    if with_domain {
        sqlx::query("INSERT INTO domains (service_id, hostname, traefik_router_name) VALUES ($1, $2, $3)")
            .bind(service_id).bind(format!("{suffix}.example.test")).bind(format!("r-{suffix}")).execute(pool).await.unwrap();
    }
    service_id
}

async fn set_visit(pool: &PgPool, e: &Env, days_ago: i64) {
    sqlx::query("UPDATE projects SET last_request_at = NOW() - ($2 || ' days')::interval WHERE id = $1")
        .bind(e.project_id).bind(days_ago.to_string()).execute(pool).await.unwrap();
}

async fn add_deploy(pool: &PgPool, service_id: Uuid, days_ago: i64) {
    sqlx::query("INSERT INTO deployments (service_id, status, created_at, finished_at) VALUES ($1, 'success', NOW() - ($2 || ' days')::interval, NOW() - ($2 || ' days')::interval)")
        .bind(service_id).bind(days_ago.to_string()).execute(pool).await.unwrap();
}

async fn selected(pool: &PgPool, e: &Env) -> Option<i32> {
    select_idle_envs(pool, Utc::now()).await.unwrap().into_iter().find(|i| i.project_id == e.project_id).map(|i| i.idle_days)
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn selects_env_idle_past_limit() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", true).await;
    set_visit(&pool, &e, 4).await;
    add_deploy(&pool, e.service_id, 5).await;
    assert_eq!(selected(&pool, &e).await, Some(3));
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn skips_recent_visit() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", true).await;
    set_visit(&pool, &e, 1).await;
    assert_eq!(selected(&pool, &e).await, None);
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn recent_deploy_or_wake_restarts_clock() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", true).await;
    set_visit(&pool, &e, 10).await;
    assert_eq!(selected(&pool, &e).await, Some(3), "sanity: idle without a recent deploy");
    add_deploy(&pool, e.service_id, 1).await;
    assert_eq!(selected(&pool, &e).await, None, "recent successful deploy restarts the clock");

    let w = seed_env(&pool, "free", true).await;
    set_visit(&pool, &w, 10).await;
    sqlx::query("UPDATE projects SET woken_at = NOW() - interval '1 day' WHERE id = $1").bind(w.project_id).execute(&pool).await.unwrap();
    assert_eq!(selected(&pool, &w).await, None, "recent wake restarts the clock");
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn skips_env_without_domains() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", false).await;
    set_visit(&pool, &e, 10).await;
    assert_eq!(selected(&pool, &e).await, None);
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn skips_paid_plan() {
    let pool = pool().await;
    let e = seed_env(&pool, "pro", true).await;
    set_visit(&pool, &e, 10).await;
    assert_eq!(selected(&pool, &e).await, None);
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn skips_already_dormant() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", true).await;
    set_visit(&pool, &e, 10).await;
    sqlx::query("UPDATE projects SET dormant_at = NOW() WHERE id = $1").bind(e.project_id).execute(&pool).await.unwrap();
    assert_eq!(selected(&pool, &e).await, None);
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn skips_static_only_env_and_honours_org_override() {
    let pool = pool().await;
    let s = seed_env(&pool, "free", true).await;
    sqlx::query("UPDATE services SET type = 'static' WHERE id = $1").bind(s.service_id).execute(&pool).await.unwrap();
    set_visit(&pool, &s, 10).await;
    assert_eq!(selected(&pool, &s).await, None, "static sites are never selected");

    let o = seed_env(&pool, "free", true).await;
    set_visit(&pool, &o, 10).await;
    sqlx::query("INSERT INTO org_quota (org_id, dormant_after_days) SELECT org_id, -1 FROM projects WHERE id = $1 ON CONFLICT (org_id) DO UPDATE SET dormant_after_days = -1")
        .bind(o.project_id).execute(&pool).await.unwrap();
    assert_eq!(selected(&pool, &o).await, None, "override -1 means never");
    sqlx::query("UPDATE org_quota SET dormant_after_days = 30 WHERE org_id = (SELECT org_id FROM projects WHERE id = $1)")
        .bind(o.project_id).execute(&pool).await.unwrap();
    assert_eq!(selected(&pool, &o).await, None, "override 30 d, idle 10 d");
    sqlx::query("UPDATE org_quota SET dormant_after_days = 7 WHERE org_id = (SELECT org_id FROM projects WHERE id = $1)")
        .bind(o.project_id).execute(&pool).await.unwrap();
    assert_eq!(selected(&pool, &o).await, Some(7));
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn mixed_env_selected_only_when_all_routed_idle() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", true).await;
    add_service(&pool, e.project_id, "docker", false).await; // worker, no domain
    set_visit(&pool, &e, 4).await;
    assert_eq!(selected(&pool, &e).await, Some(3));
    set_visit(&pool, &e, 1).await;
    assert_eq!(selected(&pool, &e).await, None);
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn sweep_skips_when_heartbeat_stale() {
    let pool = pool().await;
    let now = Utc::now();
    sqlx::query("DELETE FROM system_config WHERE key = 'last_access_log_seen_at'").execute(&pool).await.unwrap();
    assert!(!access_log_healthy(&pool, now).await, "missing heartbeat");

    let put = |ts: chrono::DateTime<Utc>| {
        let pool = pool.clone();
        async move {
            sqlx::query("INSERT INTO system_config (key, value) VALUES ('last_access_log_seen_at', to_jsonb($1::text)) ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value")
                .bind(ts.to_rfc3339()).execute(&pool).await.unwrap();
        }
    };
    put(now - Duration::hours(2)).await;
    assert!(!access_log_healthy(&pool, now).await, "2 h old heartbeat");
    put(now - Duration::minutes(5)).await;
    assert!(access_log_healthy(&pool, now).await, "5 min old heartbeat");
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn deploy_success_clears_dormancy() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", true).await;
    sqlx::query("UPDATE projects SET dormant_at = NOW() WHERE id = $1").bind(e.project_id).execute(&pool).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(shipyard_engine::dormancy::dormant_file_name(e.project_id));
    std::fs::write(&file, "http: {}\n").unwrap();

    shipyard_engine::dormancy::clear_dormancy(&pool, dir.path().to_str(), e.project_id).await.unwrap();

    assert!(!file.exists());
    let (dormant, woken): (bool, bool) =
        sqlx::query_as("SELECT dormant_at IS NOT NULL, woken_at IS NOT NULL FROM projects WHERE id = $1")
            .bind(e.project_id).fetch_one(&pool).await.unwrap();
    assert!(!dormant && woken);
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn clear_dormancy_on_an_awake_env_leaves_woken_at_alone() {
    let pool = pool().await;
    let e = seed_env(&pool, "free", false).await;
    shipyard_engine::dormancy::clear_dormancy(&pool, None, e.project_id).await.unwrap();
    let woken: bool = sqlx::query_scalar("SELECT woken_at IS NOT NULL FROM projects WHERE id = $1")
        .bind(e.project_id).fetch_one(&pool).await.unwrap();
    assert!(!woken);
}
