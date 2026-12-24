-- Indexes for the queries the contract already requires.
-- list_by_status and list_by_workspace without an index are a full table scan,
-- which on a laptop with federation is already more noticeable than it seems.

CREATE INDEX IF NOT EXISTS idx_tasks_status       ON tasks (status);
CREATE INDEX IF NOT EXISTS idx_tasks_workspace    ON tasks (workspace_id);
CREATE INDEX IF NOT EXISTS idx_events_task        ON events (task_id);
CREATE INDEX IF NOT EXISTS idx_events_ts          ON events (ts);
CREATE INDEX IF NOT EXISTS idx_evidence_task      ON evidence (task_id);
CREATE INDEX IF NOT EXISTS idx_modules_name       ON modules (name);
