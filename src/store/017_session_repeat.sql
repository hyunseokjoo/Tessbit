CREATE TABLE session_output (
    id INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES local_session(id),
    command TEXT,
    sha256 BLOB NOT NULL CHECK(length(sha256) = 32),
    windows BLOB NOT NULL CHECK(length(windows) % 8 = 0)
) STRICT;
CREATE INDEX session_output_recent ON session_output(session_id, id);
PRAGMA user_version = 17;
