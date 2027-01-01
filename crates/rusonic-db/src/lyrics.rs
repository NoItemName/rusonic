//! Caché persistente de letras traídas de LRCLIB (migración 0014).
//!
//! Solo se escribe cuando un cliente pide una letra explícitamente y no
//! había archivo local ni caché previa; desde ahí se sirve la DB sin
//! volver a la red. El TTL de las negativas vive en la capa de uso
//! (subsonic), acá solo se guarda `fetched_at`.

use rusonic_core::CoreError;
use sqlx::Row;

use crate::Db;

/// Resultado de una consulta a LRCLIB para una pista.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsStatus {
    /// LRCLIB devolvió letra (plana y/o sincronizada).
    Found,
    /// LRCLIB marcó la pista como instrumental (sin letra): definitivo.
    Instrumental,
    /// LRCLIB devolvió 404: puede aparecer después, se reintenta al vencer
    /// el TTL de uso.
    NotFound,
}

impl LyricsStatus {
    fn as_db_str(self) -> &'static str {
        match self {
            LyricsStatus::Found => "found",
            LyricsStatus::Instrumental => "instrumental",
            LyricsStatus::NotFound => "not_found",
        }
    }

    fn from_db_str(value: &str) -> Result<Self, CoreError> {
        match value {
            "found" => Ok(LyricsStatus::Found),
            "instrumental" => Ok(LyricsStatus::Instrumental),
            "not_found" => Ok(LyricsStatus::NotFound),
            other => Err(CoreError::Db(format!("lyrics_cache: estado '{other}'"))),
        }
    }
}

/// Una fila de la caché de letras de una pista.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedLyrics {
    /// Id del registro en LRCLIB (`null` en una negativa 404).
    pub lrclib_id: Option<i64>,
    pub status: LyricsStatus,
    pub plain_lyrics: Option<String>,
    pub synced_lyrics: Option<String>,
    /// Segundos unix de la consulta a LRCLIB (también de un 404).
    pub fetched_at: i64,
}

fn db_error(e: sqlx::Error) -> CoreError {
    CoreError::Db(format!("lyrics_cache: {e}"))
}

impl Db {
    /// Letra cacheada de una pista, si alguna vez se consultó a LRCLIB.
    pub async fn lyrics_by_path(&self, path: &str) -> Result<Option<CachedLyrics>, CoreError> {
        let row = sqlx::query(
            "SELECT lrclib_id, status, plain_lyrics, synced_lyrics, fetched_at \
             FROM lyrics_cache WHERE path = ?1",
        )
        .bind(path)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error)?;
        let Some(row) = row else { return Ok(None) };
        Ok(Some(CachedLyrics {
            lrclib_id: row.try_get("lrclib_id").map_err(db_error)?,
            status: LyricsStatus::from_db_str(
                &row.try_get::<String, _>("status").map_err(db_error)?,
            )?,
            plain_lyrics: row.try_get("plain_lyrics").map_err(db_error)?,
            synced_lyrics: row.try_get("synced_lyrics").map_err(db_error)?,
            fetched_at: row.try_get("fetched_at").map_err(db_error)?,
        }))
    }

    /// Guarda (o reemplaza) la letra cacheada de una pista.
    pub async fn put_lyrics(&self, path: &str, lyrics: &CachedLyrics) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO lyrics_cache \
                 (path, lrclib_id, status, plain_lyrics, synced_lyrics, fetched_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(path) DO UPDATE SET \
                 lrclib_id = excluded.lrclib_id, \
                 status = excluded.status, \
                 plain_lyrics = excluded.plain_lyrics, \
                 synced_lyrics = excluded.synced_lyrics, \
                 fetched_at = excluded.fetched_at",
        )
        .bind(path)
        .bind(lyrics.lrclib_id)
        .bind(lyrics.status.as_db_str())
        .bind(&lyrics.plain_lyrics)
        .bind(&lyrics.synced_lyrics)
        .bind(lyrics.fetched_at)
        .execute(&self.pool)
        .await
        .map_err(db_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cached(status: LyricsStatus) -> CachedLyrics {
        CachedLyrics {
            lrclib_id: Some(42),
            status,
            plain_lyrics: Some("hola".into()),
            synced_lyrics: Some("[00:01.00] hola".into()),
            fetched_at: 1_700_000_000,
        }
    }

    #[tokio::test]
    async fn missing_path_is_none() {
        let db = Db::open_in_memory().await.unwrap();
        assert!(db.lyrics_by_path("/no.mp3").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn put_then_get_roundtrips_every_status() {
        let db = Db::open_in_memory().await.unwrap();
        for status in [
            LyricsStatus::Found,
            LyricsStatus::Instrumental,
            LyricsStatus::NotFound,
        ] {
            let expected = cached(status);
            db.put_lyrics("/a.mp3", &expected).await.unwrap();
            assert_eq!(db.lyrics_by_path("/a.mp3").await.unwrap(), Some(expected));
        }
    }

    #[tokio::test]
    async fn put_overwrites_the_previous_row() {
        let db = Db::open_in_memory().await.unwrap();
        db.put_lyrics("/a.mp3", &cached(LyricsStatus::NotFound))
            .await
            .unwrap();
        let mut found = cached(LyricsStatus::Found);
        found.fetched_at = 1_800_000_000;
        db.put_lyrics("/a.mp3", &found).await.unwrap();
        assert_eq!(db.lyrics_by_path("/a.mp3").await.unwrap(), Some(found));
    }

    #[tokio::test]
    async fn negative_row_keeps_null_fields() {
        let db = Db::open_in_memory().await.unwrap();
        let negative = CachedLyrics {
            lrclib_id: None,
            status: LyricsStatus::NotFound,
            plain_lyrics: None,
            synced_lyrics: None,
            fetched_at: 7,
        };
        db.put_lyrics("/a.mp3", &negative).await.unwrap();
        assert_eq!(db.lyrics_by_path("/a.mp3").await.unwrap(), Some(negative));
    }

    #[test]
    fn status_db_str_roundtrip_and_rejects_unknown() {
        for status in [
            LyricsStatus::Found,
            LyricsStatus::Instrumental,
            LyricsStatus::NotFound,
        ] {
            assert_eq!(
                LyricsStatus::from_db_str(status.as_db_str()).unwrap(),
                status
            );
        }
        assert!(LyricsStatus::from_db_str("otra").is_err());
    }
}
