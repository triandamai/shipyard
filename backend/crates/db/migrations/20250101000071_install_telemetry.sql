-- Anonymous install telemetry events sent by install.sh and worker-setup.sh
CREATE TABLE IF NOT EXISTS install_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    install_id TEXT NOT NULL,
    install_type TEXT NOT NULL CHECK (install_type IN ('fresh_install', 'reinstall', 'worker_install')),
    status TEXT NOT NULL CHECK (status IN ('started', 'succeeded', 'failed')),
    version TEXT,
    os_id TEXT,
    os_version TEXT,
    arch TEXT,
    step TEXT,
    exit_code INT,
    error_message TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_install_events_created_at ON install_events (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_install_events_type_status ON install_events (install_type, status);
CREATE INDEX IF NOT EXISTS idx_install_events_install_id ON install_events (install_id);
