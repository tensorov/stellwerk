-- Add the payload column to events so roundtrip preserves the JSON payload.
-- The column is nullable: old records may not have a payload.

ALTER TABLE events ADD COLUMN payload TEXT;
