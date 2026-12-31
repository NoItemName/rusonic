-- Anotaciones por usuario: rating y estrellas de pistas.
-- path es el id opaco de la pista (mismo criterio que browse).

CREATE TABLE user_rating (
    username TEXT    NOT NULL,
    path     TEXT    NOT NULL,
    rating   INTEGER NOT NULL CHECK (rating BETWEEN 1 AND 5),
    PRIMARY KEY (username, path)
);

CREATE TABLE user_star (
    username   TEXT    NOT NULL,
    path       TEXT    NOT NULL,
    starred_at INTEGER NOT NULL,
    PRIMARY KEY (username, path)
);