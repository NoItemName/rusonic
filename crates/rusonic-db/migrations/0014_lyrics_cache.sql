-- Caché de letras traídas de LRCLIB, solo bajo pedido explícito de un
-- cliente (nunca en escaneos ni en background). `path` es el id de la pista
-- (media_file.path); sin FK a propósito: el escaneo borra y reinserta las
-- filas de media_file, y la caché debe sobrevivir a eso.
-- status: 'found' letra guardada, 'instrumental' LRCLIB la marcó sin letra,
-- 'not_found' LRCLIB devolvió 404 (negativa, con TTL en la capa de uso).
CREATE TABLE lyrics_cache (
    path TEXT PRIMARY KEY,
    lrclib_id INTEGER,
    status TEXT NOT NULL CHECK (status IN ('found', 'instrumental', 'not_found')),
    plain_lyrics TEXT,
    synced_lyrics TEXT,
    fetched_at INTEGER NOT NULL
);
