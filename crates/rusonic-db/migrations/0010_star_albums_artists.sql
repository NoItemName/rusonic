-- Álbumes y artistas favoritos; las pistas siguen en user_star (0003).
-- Un álbum se identifica como en la migración 0008, por (album_owner,
-- album_name), y un artista por su nombre. Como en user_star, la fila queda
-- aunque la biblioteca deje de tenerlos, y vuelve a valer si reaparecen.

CREATE TABLE user_star_album (
    username   TEXT    NOT NULL,
    owner      TEXT    NOT NULL,
    name       TEXT    NOT NULL,
    starred_at INTEGER NOT NULL,
    PRIMARY KEY (username, owner, name)
);

CREATE TABLE user_star_artist (
    username   TEXT    NOT NULL,
    artist     TEXT    NOT NULL,
    starred_at INTEGER NOT NULL,
    PRIMARY KEY (username, artist)
);
