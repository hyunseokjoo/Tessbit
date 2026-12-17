CREATE TABLE filter_event (
    scope_id TEXT NOT NULL REFERENCES scope(id),
    occurred_at INTEGER NOT NULL DEFAULT (CAST(strftime('%s','now') AS INTEGER)),
    mode TEXT NOT NULL,
    input_bytes INTEGER NOT NULL CHECK(input_bytes>=0),
    output_bytes INTEGER NOT NULL CHECK(output_bytes BETWEEN 0 AND input_bytes)
) STRICT;
CREATE INDEX filter_timeline ON filter_event(scope_id, occurred_at);
PRAGMA user_version = 2;
