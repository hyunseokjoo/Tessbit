CREATE TABLE gateway_request (
    scope_id TEXT NOT NULL REFERENCES scope(id),
    request_id TEXT NOT NULL CHECK(length(request_id)>0),
    occurred_at INTEGER NOT NULL,
    outcome TEXT NOT NULL CHECK(outcome IN ('completed','upstream_failed','client_gone')),
    status INTEGER CHECK(status BETWEEN 100 AND 599),
    total_ms INTEGER NOT NULL CHECK(total_ms>=0),
    PRIMARY KEY(scope_id,request_id)
) STRICT;
PRAGMA user_version = 11;
