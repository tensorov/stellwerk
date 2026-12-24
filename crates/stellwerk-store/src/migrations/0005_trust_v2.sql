-- G0: persistent trust entities, schema version v2.
--
-- On a clean database there are no trust tables: `0001`–`0004` create only tasks,
-- events, and modules. So first create the base tables (if they do not yet
-- exist), then add the v2 policy fields. `IF NOT EXISTS` makes re-applying
-- safe for a database that already has these tables.

CREATE TABLE IF NOT EXISTS tenant (
    id         TEXT PRIMARY KEY,
    data       TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project (
    id         TEXT PRIMARY KEY,
    tenant_id  TEXT NOT NULL REFERENCES tenant(id),
    data       TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS run (
    id         TEXT PRIMARY KEY,
    tenant_id  TEXT NOT NULL REFERENCES tenant(id),
    project_id TEXT REFERENCES project(id),
    status     TEXT NOT NULL CHECK (status IN
                 ('queued','admitted','running','suspended','done','failed','cancelled')),
    data       TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS approval (
    id           TEXT PRIMARY KEY,
    run_id       TEXT NOT NULL REFERENCES run(id),
    request_hash TEXT NOT NULL UNIQUE,
    decision     TEXT NOT NULL CHECK (decision IN ('pending','allow','deny','timeout')),
    author       TEXT,
    reason       TEXT,
    requested_at TEXT NOT NULL,
    resolved_at  TEXT
);

CREATE TABLE IF NOT EXISTS attestation (
    id          TEXT PRIMARY KEY,
    run_id      TEXT NOT NULL REFERENCES run(id),
    tool        TEXT NOT NULL,
    args_hash   TEXT NOT NULL,
    result_hash TEXT NOT NULL,
    executor_id TEXT NOT NULL,
    sandbox_id  TEXT NOT NULL,
    ts          TEXT NOT NULL,
    sig         TEXT NOT NULL,
    data        TEXT NOT NULL
);

-- Policy fields: NULL means "unknown", not "default policy".
-- trust_version = 1 on old rows: an honest label "schema before v2", not
-- a fabricated decision.
ALTER TABLE run ADD COLUMN trust_version  INTEGER NOT NULL DEFAULT 1;
ALTER TABLE run ADD COLUMN policy_id      TEXT;
ALTER TABLE run ADD COLUMN policy_version INTEGER;
ALTER TABLE run ADD COLUMN policy_digest  TEXT;
ALTER TABLE run ADD COLUMN rule_id        TEXT;
ALTER TABLE run ADD COLUMN reason_code    TEXT;

ALTER TABLE attestation ADD COLUMN actor            TEXT;
ALTER TABLE attestation ADD COLUMN evidence_version INTEGER NOT NULL DEFAULT 1;

CREATE INDEX IF NOT EXISTS idx_run_policy_identity
    ON run (policy_id, policy_version, policy_digest);
