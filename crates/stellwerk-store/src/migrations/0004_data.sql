-- Store the full serialized event model so roundtrip
-- returns all fields (source, event_type, actor, workspace, risk, payload, ts).
-- Denormalized columns (task_id, ts) remain for indexes.

ALTER TABLE events ADD COLUMN data TEXT;
