use rusonic_core::{CoreError, MediaFile};
use sqlx::Row;

use crate::rows::{album_row, media_row};
use crate::{albums_with_sql, scope_pred, AlbumInfo, Db, ALBUM_SELECT, UNDER_PREFIX, WITH_ARTIST};

impl Db {
    /// Álbumes de un artista: (nombre de álbum, cantidad de pistas, año,
    /// path de su primera pista, de la que sale la portada). Con `root`, los
    /// que tienen algo en esa raíz, pero contando todas sus pistas, que son
    /// las que da [`Db::songs_of_album`].
    pub async fn albums_of_artist(
        &self,
        artist: &str,
        root: Option<&str>,
    ) -> Result<Vec<(String, u64, Option<i32>, String)>, CoreError> {
        let sql = format!(
            "SELECT COALESCE(album, title) AS album,
                    COUNT(*) AS songs,
                    MIN(year) AS year,
                    MIN(path) AS path
             FROM media_file
             WHERE COALESCE(artist, 'Desconocido') = ?1
             -- `GROUP BY album` tomaría la columna y no el alias.
             GROUP BY COALESCE(album, title)
             HAVING ?2 IS NULL OR MAX({})
             ORDER BY year, album",
            scope_pred("?2")
        );
        let rows = sqlx::query(&sql)
            .bind(artist)
            .bind(root)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("albums_of_artist: {e}")))?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push((
                r.try_get("album")
                    .map_err(|e| CoreError::Db(format!("{e}")))?,
                r.try_get::<i64, _>("songs")
                    .map_err(|e| CoreError::Db(format!("{e}")))? as u64,
                r.try_get::<Option<i32>, _>("year").unwrap_or_default(),
                r.try_get("path")
                    .map_err(|e| CoreError::Db(format!("{e}")))?,
            ));
        }
        Ok(out)
    }

    /// Pistas de un álbum de un artista, en orden de disco/pista.
    pub async fn songs_of_album(
        &self,
        artist: &str,
        album: &str,
    ) -> Result<Vec<MediaFile>, CoreError> {
        self.songs_of_album_in(artist, album, None).await
    }

    /// Pistas de un álbum dentro de un scope de raíces (None = todas).
    pub async fn songs_of_album_in(
        &self,
        artist: &str,
        album: &str,
        scope: Option<&str>,
    ) -> Result<Vec<MediaFile>, CoreError> {
        let sql = format!(
            "SELECT path, title, artist, album, album_artist, track, disc, year,
                    genre, duration_ms, size, mtime, format, root,
                    physical_path, start_ms
             FROM media_file
             WHERE COALESCE(artist, 'Desconocido') = ?1
               AND COALESCE(album, title) = ?2
               AND {}
             ORDER BY COALESCE(disc, 1), COALESCE(track, 0), title",
            scope_pred("?3")
        );
        let rows = sqlx::query(&sql)
            .bind(artist)
            .bind(album)
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("songs_of_album: {e}")))?;
        rows.iter().map(media_row).collect()
    }

    /// Pistas del álbum con esa identidad (ver [`Db::album_key`]), en orden de
    /// disco/pista. Vacío si no existe.
    pub async fn album_tracks(
        &self,
        artist: &str,
        name: &str,
        scope: Option<&str>,
    ) -> Result<Vec<MediaFile>, CoreError> {
        let sql = format!(
            "SELECT path, title, artist, album, album_artist, track, disc, year,
                    genre, duration_ms, size, mtime, format, root,
                    physical_path, start_ms
             FROM media_file
             WHERE album_owner = ?1 AND album_name = ?2
               AND {}
             ORDER BY COALESCE(disc, 1), COALESCE(track, 0), title, path",
            scope_pred("?3")
        );
        let rows = sqlx::query(&sql)
            .bind(artist)
            .bind(name)
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("album_tracks: {e}")))?;
        rows.iter().map(media_row).collect()
    }

    /// Álbumes en los que figura un artista: los que son suyos y los que
    /// tienen alguna pista suya, estos con el artista del álbum y todas sus
    /// pistas. A diferencia de [`Db::albums_of_artist`], un compilado es el
    /// mismo álbum para todos sus artistas.
    pub async fn albums_with_artist(
        &self,
        artist: &str,
        scope: Option<&str>,
    ) -> Result<Vec<AlbumInfo>, CoreError> {
        let sql = format!(
            "{ALBUM_SELECT}
             WHERE (album_owner, album_name) IN
                   (SELECT album_owner, album_name FROM media_file
                    WHERE ({WITH_ARTIST}) AND {})
             GROUP BY album_owner, album_name
             ORDER BY year, name, owner",
            scope_pred("?2")
        );
        let rows = sqlx::query(&sql)
            .bind(artist)
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("albums_with_artist: {e}")))?;
        rows.iter().map(album_row).collect()
    }

    /// Álbumes con alguna pista bajo `prefix` en la raíz `root` (ver
    /// [`Db::songs_under`]), con todas sus pistas aunque haya otras afuera.
    pub async fn albums_under(
        &self,
        root: &str,
        prefix: &str,
    ) -> Result<Vec<AlbumInfo>, CoreError> {
        self.albums_with(UNDER_PREFIX, &[root, prefix]).await
    }

    /// Álbumes con alguna pista que cumple `filter`, por año y nombre.
    async fn albums_with(&self, filter: &str, binds: &[&str]) -> Result<Vec<AlbumInfo>, CoreError> {
        let sql = albums_with_sql(filter);
        let query = binds.iter().fold(sqlx::query(&sql), |q, b| q.bind(*b));
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("albums_with: {e}")))?;
        rows.iter().map(album_row).collect()
    }

    /// Artistas con alguna pista y en cuántos álbumes figuran, que son los que
    /// da [`Db::albums_with_artist`]. Con `root`, solo cuentan las pistas de
    /// esa raíz (musicFolderId).
    pub async fn artist_album_counts(
        &self,
        root: Option<&str>,
    ) -> Result<Vec<(String, u64)>, CoreError> {
        let sql = format!(
            "WITH song AS (SELECT track_artist, album_owner, album_name
                           FROM media_file
                           WHERE {})
             SELECT artist, COUNT(*) AS albums
             FROM (SELECT track_artist AS artist, album_owner, album_name FROM song
                   UNION
                   SELECT album_owner, album_owner, album_name FROM song)
             WHERE artist IN (SELECT track_artist FROM song)
             GROUP BY artist
             ORDER BY artist",
            scope_pred("?1")
        );
        let rows = sqlx::query(&sql)
            .bind(root)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("artist_album_counts: {e}")))?;
        rows.iter()
            .map(|r| {
                let error = |e| CoreError::Db(format!("artist_album_counts: {e}"));
                let albums: i64 = r.try_get("albums").map_err(error)?;
                Ok((r.try_get("artist").map_err(error)?, albums.max(0) as u64))
            })
            .collect()
    }

    /// Álbumes ordenados por `sort` (un `type` de getAlbumList2), con límite.
    /// Como en el reference, solo los que tienen nombre y artista en los tags
    /// de alguna pista. Con `root`, los que tienen algo en esa raíz
    /// (musicFolderId), pero contando todas sus pistas.
    pub async fn album_list(
        &self,
        sort: &str,
        limit: u64,
        root: Option<&str>,
    ) -> Result<Vec<AlbumInfo>, CoreError> {
        let order = match sort {
            "newest" => "created DESC, name, owner",
            "alphabeticalByArtist" => "owner, name",
            "random" => "RANDOM()",
            // "highest" y "frequent" ordenan por las reproducciones agregadas
            // del álbum (migración 0005). Empate por nombre, como el resto.
            "highest" | "frequent" => "SUM(play_count) DESC, name, owner",
            // "alphabeticalByName" y los que faltan.
            _ => "name, owner",
        };
        // Las condiciones van sobre el grupo y no sobre las pistas: así el
        // álbum se anuncia siempre igual, con todas las que abre su id.
        let sql = format!(
            "{ALBUM_SELECT}
             GROUP BY album_owner, album_name
             HAVING MAX(album != '' AND (artist != '' OR album_artist != ''))
                AND (?2 IS NULL OR MAX({}))
             ORDER BY {order}
             LIMIT ?1",
            scope_pred("?2")
        );
        let rows = sqlx::query(&sql)
            .bind(limit as i64)
            .bind(root)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("album_list: {e}")))?;
        rows.iter().map(album_row).collect()
    }
}
