-- Legacy scopes stay unlinked until init verifies them at their own location.
CREATE TABLE project (
    id TEXT PRIMARY KEY NOT NULL
) STRICT;
CREATE TABLE scope_project (
    scope_id TEXT PRIMARY KEY NOT NULL REFERENCES scope(id),
    project_id TEXT NOT NULL REFERENCES project(id)
) STRICT;
CREATE INDEX scope_project_members ON scope_project(project_id);
PRAGMA user_version = 5;
