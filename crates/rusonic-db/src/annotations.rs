use rusonic_core::{CoreError, MediaFile};
use sqlx::Row;

use crate::rows::media_row;
use crate::{scope_pred, Db};

impl Db {
    /// Rating 1..5 de una pista para `username`; None si no tiene.
    pub async fn get_rating(&self, username: &str, path: &str) -> Result<Option<u8>, CoreError> {
        let row = sqlx::query("SELECT rating FROM user_rating WHERE username = ?1 AND path = ?2")
            .bind(username)
            .bind(path)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("get_rating: {e}")))?;
        row.map(|r| {
            r.try_get::<i64, _>("rating")
                .map_err(|e| CoreError::Db(format!("{e}")))
                .map(|v| v.clamp(1, 5) as u8)
        })
        .transpose()
    }

    /// Todos los ratings de `username`: (path, rating).
    pub async fn ratings(&self, username: &str) -> Result<Vec<(String, u8)>, CoreError> {
        let rows =
            sqlx::query("SELECT path, rating FROM user_rating WHERE username = ?1 ORDER BY path")
                .bind(username)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| CoreError::Db(format!("ratings: {e}")))?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push((
                r.try_get("path")
                    .map_err(|e| CoreError::Db(format!("{e}")))?,
                r.try_get::<i64, _>("rating")
                    .map_err(|e| CoreError::Db(format!("{e}")))?
                    .clamp(1, 5) as u8,
            ));
        }
        Ok(out)
    }

    /// Pone (o quita con None) el rating de una pista.
    pub async fn set_rating(
        &self,
        username: &str,
        path: &str,
        rating: Option<u8>,
    ) -> Result<(), CoreError> {
        match rating {
            Some(r) => {
                sqlx::query(
                    "INSERT INTO user_rating (username, path, rating) VALUES (?1, ?2, ?3)
                     ON CONFLICT (username, path) DO UPDATE SET rating = excluded.rating",
                )
                .bind(username)
                .bind(path)
                .bind(r.clamp(1, 5) as i64)
                .execute(&self.pool)
                .await
                .map_err(|e| CoreError::Db(format!("set_rating: {e}")))?;
            }
            None => {
                sqlx::query("DELETE FROM user_rating WHERE username = ?1 AND path = ?2")
                    .bind(username)
                    .bind(path)
                    .execute(&self.pool)
                    .await
                    .map_err(|e| CoreError::Db(format!("set_rating: {e}")))?;
            }
        }
        Ok(())
    }

    /// Marca una pista como estrella (idempotente, guarda fecha).
    pub async fn set_starred(&self, username: &str, path: &str) -> Result<(), CoreError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| CoreError::Db(format!("reloj: {e}")))?
            .as_secs() as i64;
        sqlx::query(
            "INSERT INTO user_star (username, path, starred_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (username, path) DO UPDATE SET starred_at = excluded.starred_at",
        )
        .bind(username)
        .bind(path)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("set_starred: {e}")))?;
        Ok(())
    }

    /// Quita la estrella de una pista.
    pub async fn unset_starred(&self, username: &str, path: &str) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM user_star WHERE username = ?1 AND path = ?2")
            .bind(username)
            .bind(path)
            .execute(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("unset_starred: {e}")))?;
        Ok(())
    }

    /// Pistas de la librería con estrella para `username`, la última marcada
    /// primero. Limitadas a la raíz `root` si se indica.
    pub async fn starred_songs(
        &self,
        username: &str,
        root: Option<&str>,
    ) -> Result<Vec<MediaFile>, CoreError> {
        let sql = format!(
            "SELECT path, title, artist, album, album_artist, track, disc, year,
                    genre, duration_ms, size, mtime, format, root,
                    physical_path, start_ms
             FROM user_star JOIN media_file USING (path)
             WHERE username = ?1 AND {}
             ORDER BY starred_at DESC, path",
            scope_pred("?2")
        );
        let rows = sqlx::query(&sql)
            .bind(username)
            .bind(root)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("starred_songs: {e}")))?;
        rows.iter().map(media_row).collect()
    }

    /// Paths de las pistas con estrella para `username`, en orden.
    pub async fn starred_paths(&self, username: &str) -> Result<Vec<String>, CoreError> {
        let rows = sqlx::query(
            "SELECT path FROM user_star WHERE username = ?1 ORDER BY starred_at DESC, path",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("starred_paths: {e}")))?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(
                r.try_get("path")
                    .map_err(|e| CoreError::Db(format!("{e}")))?,
            );
        }
        Ok(out)
    }
}
