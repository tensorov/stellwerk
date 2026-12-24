-- E-01: fleet membership, triggers, durable queue jobs, and ledger partitions.
-- One migration owns the fleet surface; later E packets use these tables.

CREATE TABLE IF NOT EXISTS fleet_member (
    id               TEXT PRIMARY KEY,
    identity         TEXT NOT NULL UNIQUE,
    capabilities     TEXT NOT NULL,
    public_key       TEXT NOT NULL,
    signature        TEXT NOT NULL,
    expires_at_unix  INTEGER NOT NULL,
    enrolled_at_unix INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_fleet_member_identity
    ON fleet_member (identity);

CREATE TABLE IF NOT EXISTS fleet_trigger (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL UNIQUE,
    priority      INTEGER NOT NULL,
    match_path    TEXT,
    match_risk    TEXT,
    match_tags    TEXT NOT NULL DEFAULT '',
    task_template TEXT NOT NULL,
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1))
);

CREATE INDEX IF NOT EXISTS idx_fleet_trigger_priority
    ON fleet_trigger (priority, id);

CREATE TABLE IF NOT EXISTS fleet_queue (
    id              TEXT PRIMARY KEY,
    task_id         TEXT NOT NULL,
    payload         TEXT NOT NULL,
    state           TEXT NOT NULL CHECK (state IN ('queued', 'leased', 'acked', 'dead')),
    owner           TEXT,
    lease_expires_at INTEGER,
    attempts        INTEGER NOT NULL DEFAULT 0,
    max_attempts    INTEGER NOT NULL DEFAULT 3,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_fleet_queue_state
    ON fleet_queue (state, lease_expires_at);

CREATE TABLE IF NOT EXISTS ledger_partition (
    id          TEXT PRIMARY KEY,
    tenant_id   TEXT NOT NULL,
    epoch       INTEGER NOT NULL,
    root_hash   TEXT,
    leaf_count  INTEGER NOT NULL DEFAULT 0,
    updated_at  TEXT NOT NULL,
    UNIQUE (tenant_id, epoch)
);

CREATE INDEX IF NOT EXISTS idx_ledger_partition_tenant
    ON ledger_partition (tenant_id, epoch);
