-- A pin may only name a note of the same space, so the note key must be unique.
DROP INDEX memory_note_space;
CREATE UNIQUE INDEX memory_note_space ON memory_note(project_id, space_id, id);
-- At most one pin per space; worktrees selecting the space share it.
CREATE TABLE memory_pin (
    project_id TEXT NOT NULL,
    space_id INTEGER NOT NULL,
    note_id INTEGER NOT NULL,
    PRIMARY KEY(project_id, space_id),
    FOREIGN KEY(project_id, space_id, note_id) REFERENCES memory_note(project_id, space_id, id)
) STRICT;
PRAGMA user_version = 14;
