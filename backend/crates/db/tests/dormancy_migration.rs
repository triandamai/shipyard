use sqlx::PgPool;

fn test_database_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://shipyard:shipyard@localhost:5432/shipyard".to_string())
}

async fn pool() -> PgPool {
    let pool = shipyard_db::init_pool(&test_database_url(), 5)
        .await
        .expect("failed to connect to TEST_DATABASE_URL — is Postgres running?");
    shipyard_db::run_migrations(&pool).await.expect("migrations failed to apply");
    pool
}

#[tokio::test]
#[ignore = "requires a reachable Postgres database (see TEST_DATABASE_URL)"]
async fn dormancy_migration_backfills_and_defaults() {
    let pool = pool().await;

    let free: Option<i32> = sqlx::query_scalar("SELECT dormant_after_days FROM plans WHERE name = 'free'")
        .fetch_one(&pool).await.expect("free plan should have dormant_after_days column");
    assert_eq!(free, Some(3));

    let others: Vec<(String, Option<i32>)> = sqlx::query_as(
        "SELECT name, dormant_after_days FROM plans WHERE name IN ('pro', 'max')",
    ).fetch_all(&pool).await.unwrap();
    for (name, v) in others {
        assert_eq!(v, None, "plan {name} should never sleep by default");
    }

    // A project inserted without the new columns: dormant_at NULL, and the
    // backfill leaves no pre-existing row with a NULL last_request_at.
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let org_id = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug, plan_id) VALUES ($1, $2, $3, (SELECT id FROM plans WHERE name = 'free'))")
        .bind(org_id).bind(format!("org-{suffix}")).bind(format!("org-{suffix}")).execute(&pool).await.unwrap();
    let project_id = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, org_id, name, slug, directory_path) VALUES ($1, $2, $3, $4, $5)")
        .bind(project_id).bind(org_id).bind(format!("p-{suffix}")).bind(format!("p-{suffix}")).bind(format!("/tmp/{suffix}")).execute(&pool).await.unwrap();
    let dormant: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT dormant_at FROM projects WHERE id = $1").bind(project_id).fetch_one(&pool).await.unwrap();
    assert!(dormant.is_none());

    let null_last: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects WHERE last_request_at IS NULL AND created_at < NOW() - interval '1 minute'")
        .fetch_one(&pool).await.expect("projects.last_request_at should exist");
    assert_eq!(null_last, 0);

    sqlx::query("SELECT replicas_before_dormant FROM services LIMIT 1").fetch_optional(&pool).await.unwrap();
    sqlx::query("SELECT dormant_after_days FROM org_quota LIMIT 1").fetch_optional(&pool).await.unwrap();
}
