CREATE TABLE bit_policy_disabled (
    scope_id TEXT NOT NULL REFERENCES scope(id),
    name TEXT NOT NULL CHECK(name IN ('compression.logs', 'compression.json')),
    PRIMARY KEY(scope_id, name)
) STRICT;
PRAGMA user_version = 10;
