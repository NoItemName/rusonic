-- Esquema inicial: librería de música + estado de escaneo.
-- SQLite en WAL + busy_timeout 5s (configurado al abrir el pool en rusonic-db).

CREATE TABLE media_file (
    id           INTEGER PRIMARY KEY,
    path         TEXT    NOT NULL UNIQUE,
    title        TEXT    NOT NULL,
    artist       TEXT,
    album        TEXT,
    album_artist TEXT,
    track        INTEGER,
    disc         INTEGER,
    year         INTEGER,
    genre        TEXT,
    duration_ms  INTEGER,
    size         INTEGER NOT NULL,
    mtime        INTEGER NOT NULL,
    format       TEXT    NOT NULL
);

CREATE INDEX idx_media_file_artist ON media_file(artist);
CREATE INDEX idx_media_file_album  ON media_file(album);
CREATE INDEX idx_media_file_album_artist ON media_file(album_artist);

-- Una única fila (id=1) con el estado del último escaneo, para getScanStatus.
CREATE TABLE scan_status (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    running     INTEGER NOT NULL DEFAULT 0,
    files       INTEGER NOT NULL DEFAULT 0,
    errors      INTEGER NOT NULL DEFAULT 0,
    message     TEXT,
    started_at  TEXT,
    finished_at TEXT
);

INSERT INTO scan_status (id, running, files, errors) VALUES (1, 0, 0, 0);