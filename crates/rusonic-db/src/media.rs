use rusonic_core::{CoreError, MediaFile};
use sqlx::Row;

use crate::Db;

/// Ventana de deduplicación de scrobbles (ms): dos pedidos de la misma pista
/// con timestamps separados menos que esto cuentan como uno. Estilo
/// Navidrome/reference — evita que un cliente que reenvía el pedido duplique
/// `play_count`.
pub(crate) const SCROBBLE_DEDUPE_WINDOW_MS: i64 = 30_000;

impl Db {
    /// Valor de un ajuste global por clave (None si no está definido).
    pub async fn setting(&self, key: &str) -> Result<Option<String>, CoreError> {
        let row = sqlx::query("SELECT value FROM settings WHERE key = ?1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("setting {key}: {e}")))?;
        row.map(|r| {
            r.try_get("value")
                .map_err(|e| CoreError::Db(format!("{e}")))
        })
        .transpose()
    }

    /// Crea o actualiza un ajuste global por clave.
    pub async fn set_setting(&self, key: &str, value: &str) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
                      ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("set_setting {key}: {e}")))?;
        Ok(())
    }

    /// Inserta o actualiza un archivo de música (upsert por `path`).
    pub async fn upsert_media_file(&self, file: &MediaFile) -> Result<(), CoreError> {
        self.upsert_media_files(std::slice::from_ref(file)).await
    }

    /// Upsert de un lote en UNA transacción: el scanner escribe en lotes
    /// (cada N archivos un commit) para no saturar la DB durante el scan.
    pub async fn upsert_media_files(&self, files: &[MediaFile]) -> Result<(), CoreError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| CoreError::Db(format!("begin: {e}")))?;
        for file in files {
            sqlx::query(
                "INSERT INTO media_file
                    (path, title, artist, album, album_artist, track, disc,
                     year, genre, duration_ms, size, mtime, format, root)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(path) DO UPDATE SET
                    root = excluded.root,
                    title = excluded.title,
                    artist = excluded.artist,
                    album = excluded.album,
                    album_artist = excluded.album_artist,
                    track = excluded.track,
                    disc = excluded.disc,
                    year = excluded.year,
                    genre = excluded.genre,
                    duration_ms = excluded.duration_ms,
                    size = excluded.size,
                    mtime = excluded.mtime,
                    format = excluded.format",
            )
            .bind(&file.path)
            .bind(&file.title)
            .bind(&file.artist)
            .bind(&file.album)
            .bind(&file.album_artist)
            .bind(file.track.map(i64::from))
            .bind(file.disc.map(i64::from))
            .bind(file.year)
            .bind(&file.genre)
            .bind(
                file.duration_ms
                    .map(i64::try_from)
                    .transpose()
                    .ok()
                    .flatten(),
            )
            .bind(file.size as i64)
            .bind(file.mtime)
            .bind(&file.format)
            .bind(&file.root)
            .execute(&mut *tx)
            .await
            .map_err(|e| CoreError::Db(format!("upsert de {}: {e}", file.path)))?;
        }
        tx.commit()
            .await
            .map_err(|e| CoreError::Db(format!("commit lote: {e}")))?;
        Ok(())
    }

    /// Todas las rutas de la librería (para detectar archivos borrados en el scan).
    pub async fn all_media_paths(&self) -> Result<Vec<String>, CoreError> {
        let rows = sqlx::query("SELECT path FROM media_file")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("all_media_paths: {e}")))?;
        rows.into_iter()
            .map(|row| {
                row.try_get::<String, _>("path")
                    .map_err(|e| CoreError::Db(format!("path inválido: {e}")))
            })
            .collect()
    }

    /// Borra un archivo de la librería (desaparición detectada en scan).
    pub async fn delete_media_file(&self, path: &str) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM media_file WHERE path = ?")
            .bind(path)
            .execute(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("delete de {path}: {e}")))?;
        Ok(())
    }

    /// Suma una reproducción a una pista y guarda cuándo (epoch ms).
    /// `time_ms` None = ahora mismo. Es lo único que persiste el scrobble
    /// local (LastFM/ListenBrainz quedan como stub, sin red).
    ///
    /// Deduplicación: un segundo scrobble de la misma pista dentro de la
    /// ventana [`SCROBBLE_DEDUPE_WINDOW_MS`] no incrementa el contador (sin
    /// esto, reenviar el pedido duplicaba `play_count` 2 → 4). La ventana se
    /// compara contra el timestamp que se escribe: el `time` del request si
    /// viene, y si no, ahora. Es lo más simple y coincide con el reference
    /// (que scrobblea la misma pista varias veces seguidas).
    pub async fn increment_play_count(
        &self,
        path: &str,
        time_ms: Option<i64>,
    ) -> Result<(), CoreError> {
        let now = time_ms.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or_default()
        });
        sqlx::query(
            "UPDATE media_file
             SET play_count = play_count + 1, play_date = ?1
             WHERE path = ?2
               AND (play_date IS NULL OR play_date <= ?1 - ?3)",
        )
        .bind(now)
        .bind(path)
        .bind(SCROBBLE_DEDUPE_WINDOW_MS)
        .execute(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("increment_play_count de {path}: {e}")))?;
        Ok(())
    }

    /// Contador de reproducciones de una pista (scrobbling).
    pub async fn play_count(&self, path: &str) -> Result<i64, CoreError> {
        let row = sqlx::query("SELECT play_count FROM media_file WHERE path = ?1")
            .bind(path)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("play_count: {e}")))?;
        Ok(row
            .map(|r| r.try_get::<i64, _>("play_count").unwrap_or_default())
            .unwrap_or_default())
    }

    /// Fecha de la última reproducción (epoch ms); None si nunca se reprodujo.
    pub async fn play_date_ms(&self, path: &str) -> Result<Option<i64>, CoreError> {
        let row = sqlx::query("SELECT play_date FROM media_file WHERE path = ?1")
            .bind(path)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("play_date: {e}")))?;
        Ok(row.and_then(|r| r.try_get::<Option<i64>, _>("play_date").unwrap_or(None)))
    }

    /// Cantidad de archivos en la librería.
    pub async fn media_file_count(&self) -> Result<u64, CoreError> {
        let row = sqlx::query("SELECT COUNT(*) AS n FROM media_file")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("count: {e}")))?;
        Ok(row.try_get::<i64, _>("n").unwrap_or_default().max(0) as u64)
    }
}
