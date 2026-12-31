-- Ajustes globales clave/valor editables por el administrador.
CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Artículos iniciales ignorados al indexar y ordenar artistas (igual que
-- el atributo ignoredArticles de getIndexes/getArtists en el reference).
INSERT INTO settings (key, value) VALUES ('ignoredArticles', 'The El La Los Las Le Les');