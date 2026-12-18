-- AUTOINCREMENT so a note ID is never reused, even after the newest note is gone.
CREATE TABLE memory_note (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT NOT NULL,
    space_id INTEGER NOT NULL,
    body TEXT NOT NULL CHECK(length(trim(body)) > 0),
    created_at INTEGER NOT NULL DEFAULT (CAST(strftime('%s','now') AS INTEGER)),
    FOREIGN KEY(project_id, space_id) REFERENCES memory_space(project_id, id)
) STRICT;
CREATE INDEX memory_note_space ON memory_note(project_id, space_id, id);
PRAGMA user_version = 8;
