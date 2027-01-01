use rusonic_core::{CoreError, MediaFile};
use sqlx::Row;

use crate::rows::media_row;
use crate::{scope_pred, Db, UNDER_PREFIX};

impl Db {
    /// Artistas de las pistas y cuántos álbumes tiene cada uno, los que da
    /// [`Db::albums_of_artist`] con la misma raíz.
    pub async fn artist_index(&self, root: Option<&str>) -> Result<Vec<(String, u64)>, CoreError> {
        let sql = format!(
            "SELECT COALESCE(artist, 'Desconocido') AS a,
                    COUNT(DISTINCT COALESCE(album, title)) AS albums
             FROM media_file
             WHERE {}
             GROUP BY a
             ORDER BY a",
            scope_pred("?1")
        );
        let rows = sqlx::query(&sql)
            .bind(root)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("artist_index: {e}")))?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let a: String = r
                .try_get("a")
                .map_err(|e| CoreError::Db(format!("artist_index: {e}")))?;
            let albums: i64 = r
                .try_get("albums")
                .map_err(|e| CoreError::Db(format!("artist_index: {e}")))?;
            out.push((a, albums.max(0) as u64));
        }
        Ok(out)
    }

    /// Cada pista con su artista y raíz, para que el llamador calcule la
    /// carpeta común de un artista (id de directorio de `getIndexes`).
    /// Limitado a la raíz `root` si se indica.
    pub async fn artist_track_paths(
        &self,
        root: Option<&str>,
    ) -> Result<Vec<(String, String, String)>, CoreError> {
        let sql = format!(
            "SELECT track_artist AS a, root, path
             FROM media_file
             WHERE {}
             ORDER BY a, root, path",
            scope_pred("?1")
        );
        let rows = sqlx::query(&sql)
            .bind(root)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("artist_track_paths: {e}")))?;
        rows.iter()
            .map(|r| {
                let get = |c: &str| {
                    r.try_get::<String, _>(c)
                        .map_err(|e| CoreError::Db(format!("artist_track_paths: {e}")))
                };
                Ok((get("a")?, get("root")?, get("path")?))
            })
            .collect()
    }

    /// Pistas cuya ruta está bajo `prefix` (p. ej. "/música/Queen/") dentro
    /// de la raíz `root`. Base de `getMusicDirectory`.
    pub async fn songs_under(&self, root: &str, prefix: &str) -> Result<Vec<MediaFile>, CoreError> {
        let rows = sqlx::query(&format!(
            "SELECT path, title, artist, album, album_artist, track, disc, year,
                    genre, duration_ms, size, mtime, format, root,
                    physical_path, start_ms
             FROM media_file
             WHERE {UNDER_PREFIX}
             ORDER BY path"
        ))
        .bind(root)
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("songs_under: {e}")))?;
        rows.iter().map(media_row).collect()
    }

    /// Pistas al azar (getRandomSongs), con filtros opcionales de raíz y
    /// género.
    pub async fn random_songs(
        &self,
        root: Option<&str>,
        genre: Option<&str>,
        limit: u64,
    ) -> Result<Vec<MediaFile>, CoreError> {
        let sql = format!(
            "SELECT path, title, artist, album, album_artist, track, disc, year,
                    genre, duration_ms, size, mtime, format, root,
                    physical_path, start_ms
             FROM media_file
             WHERE {} AND (?2 IS NULL OR genre = ?2)
             ORDER BY RANDOM()
             LIMIT ?3",
            scope_pred("?1")
        );
        let rows = sqlx::query(&sql)
            .bind(root)
            .bind(genre)
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("random_songs: {e}")))?;
        rows.iter().map(media_row).collect()
    }

    /// Una pista por path exacto. None si no existe.
    pub async fn song_by_path(&self, path: &str) -> Result<Option<MediaFile>, CoreError> {
        let row = sqlx::query(
            "SELECT path, title, artist, album, album_artist, track, disc, year,
                    genre, duration_ms, size, mtime, format, root,
                    physical_path, start_ms
             FROM media_file
             WHERE path = ?1",
        )
        .bind(path)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("song_by_path: {e}")))?;
        row.as_ref().map(media_row).transpose()
    }

    /// Géneros distintos con su conteo de pistas y álbumes, dentro del scope.
    pub async fn genres(&self, scope: Option<&str>) -> Result<Vec<(String, u64, u64)>, CoreError> {
        let sql = format!(
            "SELECT g, SUM(songs) AS songs, COUNT(*) AS albums
             FROM (SELECT TRIM(genre) AS g, COUNT(*) AS songs
                   FROM media_file
                   WHERE genre IS NOT NULL AND TRIM(genre) <> '' AND {}
                   GROUP BY TRIM(genre), album_owner, album_name)
             GROUP BY g
             ORDER BY g",
            scope_pred("?1")
        );
        let rows = sqlx::query(&sql)
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("genres: {e}")))?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push((
                r.try_get("g").map_err(|e| CoreError::Db(format!("{e}")))?,
                r.try_get::<i64, _>("songs")
                    .map_err(|e| CoreError::Db(format!("{e}")))?
                    .max(0) as u64,
                r.try_get::<i64, _>("albums")
                    .map_err(|e| CoreError::Db(format!("{e}")))?
                    .max(0) as u64,
            ));
        }
        Ok(out)
    }

    /// Identidad del álbum de una pista: `(artista del álbum, nombre)`, el par
    /// que lo distingue en [`AlbumInfo`] y en [`Db::album_tracks`].
    ///
    /// El artista es el del álbum; si falta, el de la pista y, si no,
    /// "Desconocido". El nombre es el tag de álbum o, si falta, el título. Un
    /// tag vacío vale lo mismo que uno ausente. Es la regla de las columnas
    /// `album_owner` y `album_name` (migración 0008).
    ///
    /// Decisión de diseño (2026-12-31, sonda P3): dos carpetas con los mismos
    /// tags artist+album se FUSIONAN en un solo álbum (sumando `songCount`)
    /// aunque estén en subdirectorios distintos. Es intencional, no un bug:
    /// coincide con el comportamiento por defecto de Navidrome, y la demanda
    /// mayoritaria de la comunidad (navidrome #2458, airsonic #327) apunta a
    /// que la separación por carpeta sea una opción configurable, no el
    /// default. Separar ediciones exigiría tocar la identidad, el formato
    /// público de ids (`album:<artista>/<nombre>`), `star_albums` y las
    /// compilaciones; si algún día se hace, que sea detrás de una opción.
    pub fn album_key(song: &MediaFile) -> (&str, &str) {
        fn tag(value: &Option<String>) -> Option<&str> {
            value.as_deref().filter(|v| !v.is_empty())
        }
        let artist = tag(&song.album_artist).or(tag(&song.artist));
        (
            artist.unwrap_or("Desconocido"),
            tag(&song.album).unwrap_or(&song.title),
        )
    }

    /// Búsqueda LIKE sobre título/artista/álbum/álbum-artista. `term` es el
    /// término crudo; se escapa para LIKE. Limitado a `limit` filas.
    pub async fn search_media(&self, term: &str, limit: u64) -> Result<Vec<MediaFile>, CoreError> {
        self.search_media_in(term, limit, None).await
    }

    /// Como `search_media`, limitado a la raíz `root` si se indica.
    pub async fn search_media_in(
        &self,
        term: &str,
        limit: u64,
        root: Option<&str>,
    ) -> Result<Vec<MediaFile>, CoreError> {
        let like = format!(
            "%{}%",
            term.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let sql = format!(
            "SELECT path, title, artist, album, album_artist, track, disc, year,
                    genre, duration_ms, size, mtime, format, root,
                    physical_path, start_ms
             FROM media_file
             WHERE (title LIKE ?1 ESCAPE '\\'
                OR artist LIKE ?1 ESCAPE '\\'
                OR album LIKE ?1 ESCAPE '\\'
                OR album_artist LIKE ?1 ESCAPE '\\')
               AND {}
             ORDER BY title
             LIMIT ?2",
            scope_pred("?3")
        );
        let rows = sqlx::query(&sql)
            .bind(like)
            .bind(limit as i64)
            .bind(root)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| CoreError::Db(format!("search_media: {e}")))?;
        rows.iter().map(media_row).collect()
    }
}

#[cfg(test)]
mod tests {
    use rusonic_core::MediaFile;
    use sqlx::Row;

    use crate::Db;

    async fn db() -> Db {
        Db::open_in_memory().await.unwrap()
    }

    fn track(path: &str, title: &str, artist: Option<&str>, album: Option<&str>) -> MediaFile {
        MediaFile {
            path: path.into(),
            title: title.into(),
            artist: artist.map(str::to_string),
            album: album.map(str::to_string),
            album_artist: None,
            track: Some(1),
            disc: Some(1),
            year: Some(2020),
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

    /// Como `track`, con artista de álbum.
    fn owned(path: &str, artist: Option<&str>, album: Option<&str>, owner: &str) -> MediaFile {
        let mut song = track(path, "t", artist, album);
        song.album_artist = Some(owner.into());
        song
    }

    /// Las consultas por id usan un índice en vez de recorrer la librería.
    #[tokio::test]
    async fn queries_by_id_use_an_index() {
        let database = db().await;
        let by_key = "SELECT * FROM media_file WHERE album_owner = ?1 AND album_name = ?2";
        for sql in [
            by_key.to_string(),
            crate::albums_with_sql(crate::WITH_ARTIST),
            crate::albums_with_sql(crate::UNDER_PREFIX),
        ] {
            let plan = sqlx::query(&format!("EXPLAIN QUERY PLAN {sql}"))
                .bind("/r")
                .bind("/r/")
                .fetch_all(&database.pool)
                .await
                .unwrap();
            let plan: Vec<String> = plan.iter().map(|r| r.get("detail")).collect();
            let scans = plan.iter().any(|step| step.starts_with("SCAN"));
            assert!(!scans, "{sql}: {plan:#?}");
        }
    }

    #[tokio::test]
    async fn album_key_matches_the_columns_for_any_tag() {
        let database = db().await;
        let tags = [None, Some(""), Some(" "), Some("Uno"), Some("Dos")];
        let mut songs = Vec::new();
        for artist in tags {
            for album in tags {
                for owner in tags {
                    let path = format!("/{}", songs.len());
                    let mut song = track(&path, "Título", artist, album);
                    song.album_artist = owner.map(Into::into);
                    songs.push(song);
                }
            }
        }
        database.upsert_media_files(&songs).await.unwrap();
        for song in &songs {
            let (owner, name) = Db::album_key(song);
            let row: (String, String) =
                sqlx::query_as("SELECT album_owner, album_name FROM media_file WHERE path = ?1")
                    .bind(&song.path)
                    .fetch_one(&database.pool)
                    .await
                    .unwrap();
            assert_eq!((owner, name), (&*row.0, &*row.1), "{song:?}");
            let album = database.album_tracks(owner, name, None).await.unwrap();
            assert!(album.contains(song), "{song:?}");
        }
        // Ausente y vacío son lo mismo.
        let bare = track("/x", "Título", None, None);
        assert_eq!(Db::album_key(&bare), ("Desconocido", "Título"));
        let empty = owned("/x", Some(""), Some(""), "");
        assert_eq!(Db::album_key(&empty), ("Desconocido", "t"));
        let owner_only = owned("/x", None, Some("A"), "Varios");
        assert_eq!(Db::album_key(&owner_only), ("Varios", "A"));
    }
}
