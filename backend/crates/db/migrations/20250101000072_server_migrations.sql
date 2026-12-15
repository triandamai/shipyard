-- Server Migration tracking & one-time HTTPS pull tokens

CREATE TABLE IF NOT EXISTS server_migrations (
    id              UUID PRIMARY KEY,
    direction       TEXT NOT NULL, -- 'export' | 'import' | 'reconcile' | 'project_export' | 'project_import'
    transport       TEXT NOT NULL, -- 'local' | 's3' | 'http_pull' | 'ssh' | 'in_place'
    status          TEXT NOT NULL DEFAULT 'pending', -- 'pending' | 'running' | 'completed' | 'failed'
    scope_project_id UUID REFERENCES projects(id) ON DELETE SET NULL,
    storage_key     TEXT,
    size_bytes      BIGINT NOT NULL DEFAULT 0,
    checksum_sha256 TEXT,
    manifest        JSONB NOT NULL DEFAULT '{}'::jsonb,
    logs            JSONB NOT NULL DEFAULT '[]'::jsonb,
    error_message   TEXT,
    created_by      UUID REFERENCES users(id) ON DELETE SET NULL,
    started_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at     TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_server_migrations_created_at
    ON server_migrations(created_at DESC);

CREATE INDEX IF NOT EXISTS idx_server_migrations_status
    ON server_migrations(status);

CREATE TABLE IF NOT EXISTS migration_tokens (
    id              UUID PRIMARY KEY,
    migration_id    UUID NOT NULL REFERENCES server_migrations(id) ON DELETE CASCADE,
    token_hash      TEXT NOT NULL UNIQUE,
    expires_at      TIMESTAMPTZ NOT NULL,
    used_at         TIMESTAMPTZ,
    created_by      UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_migration_tokens_migration_id
    ON migration_tokens(migration_id);
