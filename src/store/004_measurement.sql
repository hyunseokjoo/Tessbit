-- Rebuild so each call keeps the ID it had as a rowid; AUTOINCREMENT never reuses one.
CREATE TABLE filter_event_v4 (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    scope_id TEXT NOT NULL REFERENCES scope(id),
    occurred_at INTEGER NOT NULL DEFAULT (CAST(strftime('%s','now') AS INTEGER)),
    mode TEXT NOT NULL,
    input_bytes INTEGER NOT NULL CHECK(input_bytes>=0),
    output_bytes INTEGER NOT NULL CHECK(output_bytes BETWEEN 0 AND input_bytes),
    UNIQUE(scope_id, id)
) STRICT;
INSERT INTO filter_event_v4(id, scope_id, occurred_at, mode, input_bytes, output_bytes)
    SELECT rowid, scope_id, occurred_at, mode, input_bytes, output_bytes FROM filter_event;
DROP TABLE filter_event;
ALTER TABLE filter_event_v4 RENAME TO filter_event;
CREATE INDEX filter_timeline ON filter_event(scope_id, occurred_at);

-- At most one row per call, in the call's own scope. No row means unmeasured (all v3 history).
CREATE TABLE token_measurement (
    scope_id TEXT NOT NULL,
    call_id INTEGER NOT NULL,
    tokenizer TEXT CHECK(length(tokenizer)>0),
    tokenizer_version TEXT CHECK(length(tokenizer_version)>0),
    input_tokens INTEGER CHECK(input_tokens>=0),
    output_tokens INTEGER CHECK(output_tokens>=0),
    unmeasured TEXT CHECK(length(unmeasured)>0),
    PRIMARY KEY(scope_id, call_id),
    FOREIGN KEY(scope_id, call_id) REFERENCES filter_event(scope_id, id),
    CHECK(CASE WHEN unmeasured IS NULL
        THEN tokenizer IS NOT NULL AND tokenizer_version IS NOT NULL
             AND input_tokens IS NOT NULL AND output_tokens IS NOT NULL
        ELSE input_tokens IS NULL AND output_tokens IS NULL END)
) STRICT;
PRAGMA user_version = 4;
