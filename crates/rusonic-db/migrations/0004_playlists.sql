-- Playlists por usuario: las canciones se referencian por path
-- (el id opaco de pista del resto del servidor).

CREATE TABLE playlist (
    id      INTEGER PRIMARY KEY,
    name    TEXT    NOT NULL,
    owner   TEXT    NOT NULL,
    public  INTEGER NOT NULL DEFAULT 0,
    created INTEGER NOT NULL,
    changed INTEGER NOT NULL
);

CREATE TABLE playlist_song (
    playlist_id INTEGER NOT NULL,
    position    INTEGER NOT NULL,
    path        TEXT    NOT NULL,
    PRIMARY KEY (playlist_id, position)
);