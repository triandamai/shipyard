-- App dormancy: idle apps are put to sleep after N days without traffic.
-- plans.dormant_after_days: NULL = never sleeps. Free plan sleeps after 3 days.
ALTER TABLE plans ADD COLUMN IF NOT EXISTS dormant_after_days INT NULL;
UPDATE plans SET dormant_after_days = 3 WHERE name = 'free';

-- Per-org override: NULL = inherit plan, -1 = never, otherwise >= 1 days.
ALTER TABLE org_quota ADD COLUMN IF NOT EXISTS dormant_after_days INT NULL;

ALTER TABLE projects ADD COLUMN IF NOT EXISTS last_request_at TIMESTAMPTZ NULL;
ALTER TABLE projects ADD COLUMN IF NOT EXISTS dormant_at      TIMESTAMPTZ NULL;
ALTER TABLE projects ADD COLUMN IF NOT EXISTS woken_at        TIMESTAMPTZ NULL;
UPDATE projects SET last_request_at = NOW() WHERE last_request_at IS NULL;

-- Replica count to restore when a dormant service is woken.
ALTER TABLE services ADD COLUMN IF NOT EXISTS replicas_before_dormant INT NULL;

CREATE INDEX IF NOT EXISTS projects_dormant_idx ON projects (dormant_at) WHERE dormant_at IS NOT NULL;
