use shipyard_common::error::AppResult;
use sqlx::PgPool;
use uuid::Uuid;

/// Resolve the effective idle limit from the plan value and the per-org override.
///
/// Override semantics: `None` = inherit the plan, `-1` = never sleep, `>= 1` = days.
/// A result of `None` means the app never goes dormant.
// NOTE: the same rule is duplicated in SQL in `sweeper::select_idle_envs`; keep them in sync.
pub fn resolve_dormant(plan: Option<i32>, override_: Option<i32>) -> Option<i32> {
    match override_ {
        Some(-1) => None,
        Some(v) if v >= 1 => Some(v),
        // Invalid overrides (0, < -1) are ignored; fall back to the plan.
        _ => plan,
    }
}

/// Effective "sleep after idle" days for an org, or `None` for never.
pub async fn effective_dormant_after_days(db: &PgPool, org_id: Uuid) -> AppResult<Option<i32>> {
    let row: Option<(Option<i32>, Option<i32>)> = sqlx::query_as(
        "SELECT p.dormant_after_days, q.dormant_after_days
         FROM organizations o
         LEFT JOIN plans p ON p.id = o.plan_id
         LEFT JOIN org_quota q ON q.org_id = o.id
         WHERE o.id = $1",
    )
    .bind(org_id)
    .fetch_optional(db)
    .await
    .map_err(|e| shipyard_common::error::AppError::Database(e.to_string()))?;
    Ok(row.and_then(|(plan, ov)| resolve_dormant(plan, ov)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_dormant_cases() {
        assert_eq!(resolve_dormant(Some(3), None), Some(3));
        assert_eq!(resolve_dormant(Some(3), Some(7)), Some(7));
        assert_eq!(resolve_dormant(None, Some(5)), Some(5));
        assert_eq!(resolve_dormant(Some(3), Some(-1)), None);
        assert_eq!(resolve_dormant(None, None), None);
        assert_eq!(resolve_dormant(Some(3), Some(0)), Some(3));
        assert_eq!(resolve_dormant(Some(3), Some(-5)), Some(3));
    }
}
