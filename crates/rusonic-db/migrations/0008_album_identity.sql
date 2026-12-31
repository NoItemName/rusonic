-- Identidad de un álbum: (album_owner, album_name). Es la única definición de
-- la regla en SQL; en Rust la repite `Db::album_key`. Un tag vacío vale lo
-- mismo que uno ausente. Son columnas virtuales: no ocupan lugar en la tabla
-- y siguen a los tags cuando el escaneo los reescribe.
ALTER TABLE media_file ADD COLUMN track_artist TEXT
    AS (COALESCE(NULLIF(artist, ''), 'Desconocido'));
ALTER TABLE media_file ADD COLUMN album_owner TEXT
    AS (COALESCE(NULLIF(album_artist, ''), NULLIF(artist, ''), 'Desconocido'));
ALTER TABLE media_file ADD COLUMN album_name TEXT
    AS (COALESCE(NULLIF(album, ''), title));

CREATE INDEX idx_media_file_album_key ON media_file(album_owner, album_name);
CREATE INDEX idx_media_file_track_artist ON media_file(track_artist);
