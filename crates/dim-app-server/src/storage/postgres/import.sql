CREATE TABLE sqlite_import (
    singleton BOOLEAN PRIMARY KEY CHECK (singleton),
    source_path TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    session_count BIGINT NOT NULL CHECK (session_count >= 0)
);
