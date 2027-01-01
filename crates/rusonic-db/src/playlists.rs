use rusonic_core::{CoreError, MediaFile, Playlist};
use sqlx::Row;

use crate::rows::{media_row, playlist_row, unix_now};
use crate::Db;

impl Db {
    /// Crea una playlist; devuelve su id.
    pub async fn create_playlist(
        &self,
        name: &str,
        owner: &str,
        songs: &[String],
    ) -> Result<i64, CoreError> {
        let now = unix_now()?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| CoreError::Db(format!("begin: {e}")))?;
        let id = sqlx::query(
            "INSERT INTO playlist (name, owner, created, changed) VALUES (?1, ?2, ?3, ?3)",
        )
        .bind(name)
        .bind(owner)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| CoreError::Db(format!("create_playlist: {e}")))?
        .last_insert_rowid();
        insert_playlist_songs(&mut tx, id, songs).await?;
        tx.commit()
            .await
            .map_err(|e| CoreError::Db(format!("commit: {e}")))?;
        Ok(id)
    }

    /// Reemplaza nombre, propiedad pública y canciones de una playlist.
    /// Si `name` es None no cambia el nombre; `songs` None no toca las canciones.
    pub async fn update_playlist(
        &self,
        id: i64,
        name: Option<&str>,
        public: bool,
        songs: Option<&[String]>,
    ) -> Result<(), CoreError> {
        let now = unix_now()?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| CoreError::Db(format!("begin: {e}")))?;
        if let Some(name) = name {
            sqlx::query("UPDATE playlist SET name = ?1, changed = ?2 WHERE id = ?3")
                .bind(name)
                .bind(now)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(|e| CoreError::Db(format!("update_playlist: {e}")))?;
        }
        sqlx::query("UPDATE playlist SET public = ?1, changed = ?2 WHERE id = ?3")
            .bind(i64::from(public))
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| CoreError::Db(format!("update_playlist: {e}")))?;
        if let Some(songs) = songs {
            sqlx::query("DELETE FROM playlist_song WHERE playlist_id = ?1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(|e| CoreError::Db(format!("update_playlist: {e}")))?;
            insert_playlist_songs(&mut tx, id, songs).await?;
        }
        tx.commit()
            .await
            .map_err(|e| CoreError::Db(format!("commit: {e}")))?;
        Ok(())
    }

    /// Agrega canciones al final de una playlist sin tocar las que ya tiene.
    /// Si la playlist no existe devuelve `NotFound` y no agrega nada.
    pub async fn playlist_append(&self, id: i64, songs: &[String]) -> Result<(), CoreError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| CoreError::Db(format!("begin: {e}")))?;
        // Va primero: toma el lock de escritura, así nadie agrega ni borra
        // la playlist entre que se calcula la posición y se inserta.
        touch_playlist(&mut tx, id).await?;
        for path in songs {
            sqlx::query(
                "INSERT INTO playlist_song (playlist_id, position, path)
                 SELECT ?1, COALESCE(MAX(position) + 1, 0), ?2
                 FROM playlist_song WHERE playlist_id = ?1",
            )
            .bind(id)
            .bind(path)
            .execute(&mut *tx)
            .await
            .map_err(|e| CoreError::Db(format!("playlist_append: {e}")))?;
        }
        tx.commit()
            .await
            .map_err(|e| CoreError::Db(format!("commit: {e}")))
    }

    /// Quita la canción de una posición (ver [`Db::playlist_entries`]) solo si
    /// sigue siendo `path`; si no coincide devuelve false y no cambia nada.
    /// Las demás conservan su posición: el hueco no se rellena.
    pub async fn playlist_remove(
        &self,
        id: i64,
        position: i64,
        path: &str,
    ) -> Result<bool, CoreError> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| CoreError::Db(format!("begin: {e}")))?;
        let removed = sqlx::query(
            "DELETE FROM playlist_song WHERE playlist_id = ?1 AND position = ?2 AND path = ?3",
        )
        .bind(id)
        .bind(position)
        .bind(path)
        .execute(&mut *tx)
        .await
        .map_err(|e| CoreError::Db(format!("playlist_remove: {e}")))?
        .rows_affected();
        if removed == 0 {
            return Ok(false);
        }
        touch_playlist(&mut tx, id).await?;
        tx.commit()
            .await
            .map_err(|e| CoreError::Db(format!("commit: {e}")))?;
        Ok(true)
    }

    /// Borra una playlist y sus canciones.
    pub async fn delete_playlist(&self, id: i64) -> Result<(), CoreError> {
        // En una transacción: una canción agregada en el medio quedaría
        // huérfana y aparecería en otra playlist, porque SQLite reusa los ids.
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| CoreError::Db(format!("begin: {e}")))?;
        sqlx::query("DELETE FROM playlist_song WHERE playlist_id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| CoreError::Db(format!("delete_playlist: {e}")))?;
        sqlx::query("DELETE FROM playlist WHERE id = ?1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| CoreError::Db(format!("delete_playlist: {e}")))?;
        tx.commit()
            .await
            .map_err(|e| CoreError::Db(format!("commit: {e}")))
    }

    /// Playlists visibles para `username`: las propias + las públicas.
    pub async fn playlists_of(&self, username: &str) -> Result<Vec<Playlist>, CoreError> {
        let rows = sqlx::query(
            "SELECT p.id, p.name, p.owner, p.public, p.created, p.changed,
                    COUNT(s.path) AS song_count,
                    COALESCE(SUM((SELECT duration_ms FROM media_file m WHERE m.path = s.path)), 0) AS duration_ms
             FROM playlist p
             LEFT JOIN playlist_song s ON s.playlist_id = p.id
             WHERE p.owner = ?1 OR p.public = 1
             GROUP BY p.id
             ORDER BY p.name COLLATE NOCASE",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("playlists_of: {e}")))?;
        rows.iter().map(playlist_row).collect()
    }

    /// Una playlist por id. None si no existe.
    pub async fn playlist_by_id(&self, id: i64) -> Result<Option<Playlist>, CoreError> {
        let row = sqlx::query(
            "SELECT p.id, p.name, p.owner, p.public, p.created, p.changed,
                    COUNT(s.path) AS song_count,
                    COALESCE(SUM((SELECT duration_ms FROM media_file m WHERE m.path = s.path)), 0) AS duration_ms
             FROM playlist p
             LEFT JOIN playlist_song s ON s.playlist_id = p.id
             WHERE p.id = ?1
             GROUP BY p.id",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("playlist_by_id: {e}")))?;
        row.as_ref().map(playlist_row).transpose()
    }

    /// Canciones de una playlist en orden. Las que ya no están en media_file
    /// se omiten.
    pub async fn playlist_songs(&self, id: i64) -> Result<Vec<MediaFile>, CoreError> {
        let entries = self.playlist_entries(id).await?;
        Ok(entries.into_iter().map(|(_, song)| song).collect())
    }

    /// Como [`Db::playlist_songs`], con la posición real de cada canción. Las
    /// posiciones pueden tener huecos (canciones omitidas o quitadas).
    pub async fn playlist_entries(&self, id: i64) -> Result<Vec<(i64, MediaFile)>, CoreError> {
        let rows = sqlx::query(
            "SELECT s.position, m.path, m.title, m.artist, m.album, m.album_artist, m.track,
                    m.disc, m.year, m.genre, m.duration_ms, m.size, m.mtime, m.format, m.root
             FROM playlist_song s
             JOIN media_file m ON m.path = s.path
             WHERE s.playlist_id = ?1
             ORDER BY s.position",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("playlist_entries: {e}")))?;
        rows.iter()
            .map(|r| {
                let position = r
                    .try_get("position")
                    .map_err(|e| CoreError::Db(format!("playlist_entries: {e}")))?;
                Ok((position, media_row(r)?))
            })
            .collect()
    }
}

/// Marca una playlist como modificada ahora; `NotFound` si no existe.
async fn touch_playlist(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: i64,
) -> Result<(), CoreError> {
    let touched = sqlx::query("UPDATE playlist SET changed = ?1 WHERE id = ?2")
        .bind(unix_now()?)
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(|e| CoreError::Db(format!("touch_playlist: {e}")))?
        .rows_affected();
    if touched == 0 {
        return Err(CoreError::NotFound(format!("playlist {id}")));
    }
    Ok(())
}

/// Inserta las canciones (paths) de una playlist con su posición.
async fn insert_playlist_songs(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: i64,
    songs: &[String],
) -> Result<(), CoreError> {
    for (position, path) in songs.iter().enumerate() {
        sqlx::query("INSERT INTO playlist_song (playlist_id, position, path) VALUES (?1, ?2, ?3)")
            .bind(id)
            .bind(position as i64)
            .bind(path)
            .execute(&mut **tx)
            .await
            .map_err(|e| CoreError::Db(format!("insert playlist_song: {e}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusonic_core::{CoreError, MediaFile};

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

    /// Paths guardados en una playlist con su posición, incluidos los que
    /// ya no están en la biblioteca.
    async fn stored(database: &Db, id: i64) -> Vec<(i64, String)> {
        sqlx::query_as(
            "SELECT position, path FROM playlist_song WHERE playlist_id = ?1 ORDER BY position",
        )
        .bind(id)
        .fetch_all(&database.pool)
        .await
        .unwrap()
    }

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[tokio::test]
    async fn playlist_queries_fail_when_table_missing() {
        let database = db().await;
        // Soltar las tablas de playlists: todas sus queries fallan.
        sqlx::query("DROP TABLE playlist_song")
            .execute(&database.pool)
            .await
            .unwrap();
        sqlx::query("DROP TABLE playlist")
            .execute(&database.pool)
            .await
            .unwrap();
        assert!(database
            .create_playlist("P", "u", &["/x".to_string()])
            .await
            .is_err());
        assert!(database
            .update_playlist(1, Some("n"), false, None)
            .await
            .is_err());
        assert!(database
            .update_playlist(1, None, false, None)
            .await
            .is_err());
        assert!(database.delete_playlist(1).await.is_err());
        assert!(database.playlists_of("u").await.is_err());
        assert!(database.playlist_by_id(1).await.is_err());
        assert!(database.playlist_songs(1).await.is_err());
        assert!(database.playlist_append(1, &[]).await.is_err());
        assert!(database.playlist_remove(1, 0, "/x").await.is_err());
    }

    #[tokio::test]
    async fn playlist_append_and_remove_keep_the_other_songs() {
        let database = db().await;
        for path in ["/a", "/b"] {
            let song = track(path, path, None, None);
            database.upsert_media_file(&song).await.unwrap();
        }
        // "/gone" no está en la biblioteca y "/a" está repetida.
        let id = database
            .create_playlist("P", "u", &paths(&["/gone", "/a", "/b", "/a"]))
            .await
            .unwrap();
        let entries = database.playlist_entries(id).await.unwrap();
        let seen: Vec<_> = entries.iter().map(|(n, s)| (*n, &*s.path)).collect();
        assert_eq!(seen, [(1, "/a"), (2, "/b"), (3, "/a")]);

        // Quitar la primera "/a" no toca la otra ni la omitida.
        assert!(database.playlist_remove(id, 1, "/a").await.unwrap());
        // Repetido o con un path que no es el de esa posición: no hace nada.
        assert!(!database.playlist_remove(id, 1, "/a").await.unwrap());
        assert!(!database.playlist_remove(id, 2, "/a").await.unwrap());

        database
            .playlist_append(id, &paths(&["/b", "/a"]))
            .await
            .unwrap();
        let expected = [(0, "/gone"), (2, "/b"), (3, "/a"), (4, "/b"), (5, "/a")];
        let expected = expected.map(|(n, path)| (n, path.to_string()));
        assert_eq!(stored(&database, id).await, expected);
    }

    #[tokio::test]
    async fn playlist_append_starts_at_zero_and_needs_a_playlist() {
        let database = db().await;
        let id = database.create_playlist("P", "u", &[]).await.unwrap();
        database.playlist_append(id, &paths(&["/a"])).await.unwrap();
        assert_eq!(stored(&database, id).await, [(0, "/a".to_string())]);

        database.delete_playlist(id).await.unwrap();
        assert!(matches!(
            database.playlist_append(id, &paths(&["/a"])).await,
            Err(CoreError::NotFound(_))
        ));
        // Sin huérfanas: SQLite reusa el id en la próxima playlist.
        assert!(stored(&database, id).await.is_empty());
    }

    #[tokio::test]
    async fn concurrent_playlist_edits_do_not_lose_songs() {
        let dir = std::env::temp_dir().join(format!("rusonic-db-pl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // En archivo: el pool usa varias conexiones, como en el servidor.
        let database = Db::open(&dir.join("t.db")).await.unwrap();
        let id = database
            .create_playlist("P", "u", &paths(&["/first"]))
            .await
            .unwrap();
        let tasks: Vec<_> = (0..20)
            .map(|n| {
                let database = database.clone();
                tokio::spawn(async move {
                    let songs = [format!("/{n}/1"), format!("/{n}/2")];
                    database.playlist_append(id, &songs).await.unwrap();
                })
            })
            .collect();
        assert!(database.playlist_remove(id, 0, "/first").await.unwrap());
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(stored(&database, id).await.len(), 40);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
