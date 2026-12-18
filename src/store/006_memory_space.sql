CREATE TABLE memory_space (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES project(id),
    name TEXT NOT NULL,
    UNIQUE(project_id, name),
    UNIQUE(project_id, id)
) STRICT;
CREATE UNIQUE INDEX scope_project_membership ON scope_project(scope_id, project_id);
CREATE TABLE scope_memory_space (
    scope_id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL,
    space_id INTEGER NOT NULL,
    FOREIGN KEY(scope_id, project_id) REFERENCES scope_project(scope_id, project_id),
    FOREIGN KEY(project_id, space_id) REFERENCES memory_space(project_id, id)
) STRICT;

INSERT INTO memory_space(project_id, name) SELECT id, 'default' FROM project;
INSERT INTO scope_memory_space(scope_id, project_id, space_id)
SELECT scope.scope_id, scope.project_id, space.id
FROM scope_project AS scope
JOIN memory_space AS space ON space.project_id = scope.project_id;
PRAGMA user_version = 6;
