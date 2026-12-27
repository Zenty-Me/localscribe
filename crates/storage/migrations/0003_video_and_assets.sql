-- Applied transactionally and idempotently by migrate_v3 in src/lib.rs.
ALTER TABLE sessions ADD COLUMN source_url TEXT;
ALTER TABLE sessions ADD COLUMN source_platform TEXT;
