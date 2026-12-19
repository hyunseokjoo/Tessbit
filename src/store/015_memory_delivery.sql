-- The first delivery claims the session; later start events for it get nothing.
CREATE TABLE memory_delivery (
    session_id INTEGER PRIMARY KEY REFERENCES local_session(id),
    note_id INTEGER NOT NULL REFERENCES memory_note(id),
    delivered_at INTEGER NOT NULL DEFAULT (CAST(strftime('%s','now') AS INTEGER))
) STRICT;
PRAGMA user_version = 15;
