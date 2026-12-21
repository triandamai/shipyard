ALTER TABLE services
    ADD COLUMN IF NOT EXISTS deploy_strategy TEXT NOT NULL DEFAULT 'auto'
        CHECK (deploy_strategy IN ('auto', 'start_first', 'stop_first')),
    ADD COLUMN IF NOT EXISTS healthcheck_path TEXT,
    ADD COLUMN IF NOT EXISTS healthcheck_port INTEGER
        CHECK (healthcheck_port IS NULL OR (healthcheck_port >= 1 AND healthcheck_port <= 65535)),
    ADD COLUMN IF NOT EXISTS healthcheck_interval_secs INTEGER NOT NULL DEFAULT 5
        CHECK (healthcheck_interval_secs >= 2 AND healthcheck_interval_secs <= 60),
    ADD COLUMN IF NOT EXISTS healthcheck_timeout_secs INTEGER NOT NULL DEFAULT 3
        CHECK (healthcheck_timeout_secs >= 1 AND healthcheck_timeout_secs <= 30),
    ADD COLUMN IF NOT EXISTS healthcheck_retries INTEGER NOT NULL DEFAULT 6
        CHECK (healthcheck_retries >= 1 AND healthcheck_retries <= 30),
    ADD COLUMN IF NOT EXISTS healthcheck_start_period_secs INTEGER NOT NULL DEFAULT 15
        CHECK (healthcheck_start_period_secs >= 0 AND healthcheck_start_period_secs <= 300),
    ADD COLUMN IF NOT EXISTS stop_grace_period_secs INTEGER NOT NULL DEFAULT 30
        CHECK (stop_grace_period_secs >= 1 AND stop_grace_period_secs <= 300);
