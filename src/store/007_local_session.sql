CREATE TABLE local_session (
    id INTEGER PRIMARY KEY,
    scope_id TEXT NOT NULL REFERENCES scope(id),
    agent TEXT NOT NULL CHECK(length(trim(agent)) > 0),
    external_id TEXT NOT NULL CHECK(length(trim(external_id)) > 0),
    UNIQUE(scope_id, agent, external_id)
) STRICT;
PRAGMA user_version = 7;
