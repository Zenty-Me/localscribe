ALTER TABLE sessions ADD COLUMN source_url TEXT;
ALTER TABLE sessions ADD COLUMN source_platform TEXT;

PRAGMA user_version = 3;
