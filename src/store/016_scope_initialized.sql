ALTER TABLE scope ADD COLUMN initialized INTEGER NOT NULL DEFAULT 1 CHECK(initialized IN (0, 1));
PRAGMA user_version = 16;
