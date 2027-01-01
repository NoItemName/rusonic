use std::collections::HashMap;

use rusonic_core::{CoreError, MediaFile};
use sqlx::Row;

use crate::Db;

/// Datos de reproducción de una pista (scrobbling), en lote: cuántas veces
/// se reprodujo y cuándo fue la última (epoch ms). Lo lee `song_node` para
/// los atributos `playCount`/`playDate`; ver [`Db::play_info`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlayInfo {
    pub play_count: i64,
    pub play_date: Option<i64>,
}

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
                     year, genre, duration_ms, size, mtime, format, root,
                     physical_path, start_ms)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
                    format = excluded.format,
                    physical_path = excluded.physical_path,
                    start_ms = excluded.start_ms",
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
            .bind(&file.physical_path)
            .bind(file.start_ms.map(i64::try_from).transpose().ok().flatten())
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

    /// Datos de reproducción de varias pistas en una sola lectura, para los
    /// atributos `playCount`/`playDate` de song_node: mapa `path -> PlayInfo`.
    /// Las rutas que no están en la biblioteca no aparecen en el mapa.
    pub async fn play_info(&self, paths: &[&str]) -> Result<HashMap<String, PlayInfo>, CoreError> {
        let mut map = HashMap::new();
        if paths.is_empty() {
            return Ok(map);
        }
        let mut query = sqlx::QueryBuilder::new(
            "SELECT path, play_count, play_date FROM media_file WHERE path IN (",
        );
        {
            let mut separated = query.separated(", ");
            for path in paths {
                separated.push_bind(*path);
            }
            separated.push_unseparated(")");
        }
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("play_info: {e}")))?;
        for row in rows {
            let error = |e| CoreError::Db(format!("play_info: {e}"));
            let path = row.try_get::<String, _>("path").map_err(error)?;
            map.insert(
                path,
                PlayInfo {
                    play_count: row.try_get::<i64, _>("play_count").map_err(error)?,
                    play_date: row.try_get::<Option<i64>, _>("play_date").map_err(error)?,
                },
            );
        }
        Ok(map)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn media(path: &str) -> MediaFile {
        MediaFile {
            path: path.into(),
            title: "T".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(1000),
            size: 10,
            mtime: 1_700_000_000,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        }
    }

    #[tokio::test]
    async fn play_info_empty_list_returns_empty_map() {
        let db = Db::open_in_memory().await.unwrap();
        let info = db.play_info(&[]).await.unwrap();
        assert!(info.is_empty());
    }

    #[tokio::test]
    async fn play_info_missing_paths_are_absent_from_map() {
        let db = Db::open_in_memory().await.unwrap();
        db.upsert_media_file(&media("/m/a.mp3")).await.unwrap();
        let info = db.play_info(&["/m/a.mp3", "/m/x.mp3"]).await.unwrap();
        assert_eq!(info.len(), 1);
        let a = info["/m/a.mp3"];
        assert_eq!(a.play_count, 0);
        assert_eq!(a.play_date, None);
    }

    #[tokio::test]
    async fn play_info_returns_scrobbled_count_and_date() {
        let db = Db::open_in_memory().await.unwrap();
        db.upsert_media_file(&media("/m/a.mp3")).await.unwrap();
        // Scrobbles espaciados fuera de la ventana de deduplicación.
        db.increment_play_count("/m/a.mp3", Some(1_700_000_000_000))
            .await
            .unwrap();
        db.increment_play_count("/m/a.mp3", Some(1_700_000_060_000))
            .await
            .unwrap();
        let info = db.play_info(&["/m/a.mp3"]).await.unwrap();
        let a = info["/m/a.mp3"];
        assert_eq!(a.play_count, 2);
        assert_eq!(a.play_date, Some(1_700_000_060_000));
    }

    #[tokio::test]
    async fn play_info_skips_duplicates_within_window() {
        let db = Db::open_in_memory().await.unwrap();
        db.upsert_media_file(&media("/m/a.mp3")).await.unwrap();
        db.increment_play_count("/m/a.mp3", Some(1_700_000_000_000))
            .await
            .unwrap();
        // Dentro de la ventana de deduplicación: no incrementa.
        db.increment_play_count("/m/a.mp3", Some(1_700_000_010_000))
            .await
            .unwrap();
        let info = db.play_info(&["/m/a.mp3"]).await.unwrap();
        assert_eq!(info["/m/a.mp3"].play_count, 1);
    }
}
