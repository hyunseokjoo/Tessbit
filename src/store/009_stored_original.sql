CREATE TABLE stored_original (
    reference TEXT PRIMARY KEY NOT NULL
        CHECK (length(reference) = 37 AND substr(reference, 1, 5) = 'orig_'
            AND substr(reference, 6) NOT GLOB '*[^0-9a-f]*'),
    scope_id TEXT NOT NULL REFERENCES scope(id),
    zstd_bytes BLOB NOT NULL,
    original_bytes INTEGER NOT NULL CHECK (original_bytes >= 0),
    sha256 BLOB NOT NULL CHECK (length(sha256) = 32)
) STRICT;
PRAGMA user_version = 9;
