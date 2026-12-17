CREATE TABLE usage (
    scope_id TEXT NOT NULL REFERENCES scope(id),
    response_id TEXT NOT NULL CHECK(length(response_id)>0),
    occurred_at INTEGER NOT NULL,
    provider TEXT,
    model TEXT,
    input_tokens INTEGER CHECK(input_tokens>=0),
    cached_tokens INTEGER CHECK(cached_tokens>=0 AND (input_tokens IS NULL OR cached_tokens<=input_tokens)),
    output_tokens INTEGER CHECK(output_tokens>=0),
    PRIMARY KEY(scope_id,response_id)
) STRICT;
CREATE INDEX usage_timeline ON usage(scope_id, occurred_at);
PRAGMA user_version = 3;
