CREATE TABLE IF NOT EXISTS session_notes (
    note_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    template TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    markdown TEXT NOT NULL,
    structured_json TEXT,
    custom_instruction TEXT,
    source_last_seq INTEGER NOT NULL DEFAULT 0 CHECK (source_last_seq >= 0),
    created_utc TEXT NOT NULL,
    updated_utc TEXT NOT NULL,
    FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_session_notes_session
    ON session_notes (session_id, updated_utc DESC, note_id DESC);

PRAGMA user_version = 2;
