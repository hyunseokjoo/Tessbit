-- External-content index: note bodies are stored once, in memory_note.
CREATE VIRTUAL TABLE memory_note_fts USING fts5(body, content='memory_note', content_rowid='id');
CREATE TRIGGER memory_note_indexed AFTER INSERT ON memory_note BEGIN
    INSERT INTO memory_note_fts(rowid, body) VALUES (new.id, new.body);
END;
INSERT INTO memory_note_fts(rowid, body) SELECT id, body FROM memory_note;
PRAGMA user_version = 13;
