CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    started_utc TEXT NOT NULL,
    ended_utc TEXT,
    status TEXT NOT NULL CHECK (status IN (
        'loading', 'live', 'pausing', 'paused', 'stopping',
        'completed', 'interrupted', 'error'
    )),
    model_id TEXT NOT NULL,
    model_version TEXT NOT NULL,
    precision TEXT NOT NULL,
    backend TEXT NOT NULL,
    last_seq INTEGER NOT NULL DEFAULT 0 CHECK (last_seq >= 0),
    last_committed_ms INTEGER NOT NULL DEFAULT 0 CHECK (last_committed_ms >= 0),
    end_reason TEXT
);

CREATE INDEX IF NOT EXISTS idx_sessions_started ON sessions (started_utc DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions (status);

CREATE TABLE IF NOT EXISTS epochs (
    session_id TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    device_id TEXT NOT NULL,
    device_name TEXT NOT NULL,
    source_sample_rate INTEGER NOT NULL,
    source_channels INTEGER NOT NULL,
    start_ms INTEGER NOT NULL CHECK (start_ms >= 0),
    end_ms INTEGER,
    end_reason TEXT,
    PRIMARY KEY (session_id, epoch),
    FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS segments (
    session_id TEXT NOT NULL,
    segment_id TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    start_ms INTEGER NOT NULL CHECK (start_ms >= 0),
    end_ms INTEGER NOT NULL CHECK (end_ms >= start_ms),
    created_seq INTEGER NOT NULL CHECK (created_seq >= 0),
    selected_rev INTEGER NOT NULL DEFAULT 1 CHECK (selected_rev >= 1),
    selection_seq INTEGER NOT NULL CHECK (selection_seq >= 0),
    cut_reason TEXT NOT NULL,
    estimated INTEGER NOT NULL CHECK (estimated IN (0, 1)),
    PRIMARY KEY (session_id, segment_id),
    FOREIGN KEY (session_id, epoch) REFERENCES epochs (session_id, epoch) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_segments_start ON segments (session_id, start_ms, segment_id);
CREATE INDEX IF NOT EXISTS idx_segments_epoch ON segments (session_id, epoch);

CREATE TABLE IF NOT EXISTS revisions (
    session_id TEXT NOT NULL,
    segment_id TEXT NOT NULL,
    rev INTEGER NOT NULL CHECK (rev >= 1),
    kind TEXT NOT NULL CHECK (kind IN ('live', 'refine', 'manual')),
    text TEXT NOT NULL,
    base_rev INTEGER,
    created_seq INTEGER NOT NULL CHECK (created_seq >= 0),
    created_utc TEXT NOT NULL,
    PRIMARY KEY (session_id, segment_id, rev),
    CHECK (
        (rev = 1 AND base_rev IS NULL)
        OR (rev > 1 AND base_rev IS NOT NULL AND base_rev >= 1 AND base_rev < rev)
    ),
    FOREIGN KEY (session_id, segment_id) REFERENCES segments (session_id, segment_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS timeline_events (
    session_id TEXT NOT NULL,
    seq INTEGER NOT NULL CHECK (seq >= 0),
    kind TEXT NOT NULL,
    epoch INTEGER,
    segment_id TEXT,
    rev INTEGER,
    start_ms INTEGER NOT NULL CHECK (start_ms >= 0),
    end_ms INTEGER NOT NULL CHECK (end_ms >= 0),
    reason TEXT,
    op_id TEXT NOT NULL,
    event_index INTEGER NOT NULL CHECK (event_index >= 0),
    payload_json TEXT,
    PRIMARY KEY (session_id, seq),
    UNIQUE (session_id, op_id, event_index),
    FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_timeline_segment ON timeline_events (session_id, segment_id, seq DESC);
CREATE INDEX IF NOT EXISTS idx_timeline_start ON timeline_events (session_id, start_ms, seq);

CREATE TABLE IF NOT EXISTS artifacts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    start_ms INTEGER NOT NULL CHECK (start_ms >= 0),
    end_ms INTEGER NOT NULL CHECK (end_ms >= start_ms),
    byte_offset INTEGER NOT NULL CHECK (byte_offset >= 0),
    byte_length INTEGER NOT NULL CHECK (byte_length >= 0),
    UNIQUE (session_id, relative_path),
    FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS idempotency_ops (
    session_id TEXT NOT NULL,
    op_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    ack_json TEXT NOT NULL,
    PRIMARY KEY (session_id, op_id)
);

PRAGMA user_version = 1;
