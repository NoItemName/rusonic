//! Favoritos de pistas, álbumes y artistas.
//!
//! Las pistas usan la tabla de siempre (`user_star`), la misma que
//! [`Db::set_starred`] y [`Db::starred_paths`]; los álbumes y artistas, las de
//! la migración 0010.

use std::collections::HashMap;

use rusonic_core::{CoreError, MediaFile};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

use crate::star_sql::{starred_albums_sql, starred_artists_sql, starred_songs_sql};
use crate::{album_row, epoch_to_rfc3339, media_row, unix_now, AlbumInfo, Db};

/// Algo que se puede marcar como favorito.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Star {
    /// Pista, por path.
    Song(String),
    /// Álbum, por el par de [`Db::album_key`].
    Album { artist: String, name: String },
    /// Artista de alguna pista o de algún álbum, por nombre.
    Artist(String),
}

/// Fechas de los favoritos de un usuario, para anotar otras respuestas sin una
/// consulta por elemento. Todas son RFC3339 UTC.
#[derive(Debug, Clone, Default)]
pub struct Stars {
    songs: HashMap<String, i64>,
    /// Por artista del álbum y nombre.
    albums: HashMap<String, HashMap<String, i64>>,
    artists: HashMap<String, i64>,
}

impl Stars {
    pub fn song(&self, path: &str) -> Option<String> {
        self.songs.get(path).copied().map(epoch_to_rfc3339)
    }

    /// Por el par de [`Db::album_key`].
    pub fn album(&self, (artist, name): (&str, &str)) -> Option<String> {
        let at = self.albums.get(artist)?.get(name)?;
        Some(epoch_to_rfc3339(*at))
    }

    pub fn artist(&self, name: &str) -> Option<String> {
        self.artists.get(name).copied().map(epoch_to_rfc3339)
    }
}

/// Favoritos de un usuario que están en la biblioteca, los más recientes
/// primero.
#[derive(Debug, Clone, Default)]
pub struct Starred {
    /// Nombre y en cuántos álbumes figura.
    pub artists: Vec<(String, u64)>,
    pub albums: Vec<AlbumInfo>,
    pub songs: Vec<MediaFile>,
}

fn error(e: sqlx::Error) -> CoreError {
    CoreError::Db(format!("favoritos: {e}"))
}

impl Db {
    /// Marca (`starred`) o desmarca varios favoritos: todos o ninguno.
    ///
    /// Repetirlo no cambia nada, tampoco la fecha. Si uno no está en la
    /// biblioteca devuelve `NotFound`, salvo al desmarcar un favorito que ya
    /// no está en ella.
    pub async fn set_stars(
        &self,
        username: &str,
        stars: &[Star],
        starred: bool,
    ) -> Result<(), CoreError> {
        let now = unix_now()?;
        // Con el lock de escritura desde el principio: si se lee antes de
        // tomarlo y otro escribe en el medio, SQLite rechaza la transacción.
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(error)?;
        for star in stars {
            let (sql, key) = (star.sql(), star.key());
            let mut removed = 0;
            if !starred {
                let delete = sqlx::query(sql.delete).bind(username);
                let delete = key.iter().fold(delete, |q, part| q.bind(*part));
                let done = delete.execute(&mut *tx).await.map_err(error)?;
                removed = done.rows_affected();
            }
            if removed == 0 {
                let exists = sqlx::query_scalar(sql.exists).bind(username);
                let exists = key.iter().fold(exists, |q, part| q.bind(*part));
                let exists: bool = exists.fetch_one(&mut *tx).await.map_err(error)?;
                if !exists {
                    return Err(CoreError::NotFound(format!("{star:?}")));
                }
            }
            if starred {
                let insert = sqlx::query(sql.insert).bind(username);
                let insert = key.iter().fold(insert, |q, part| q.bind(*part));
                insert.bind(now).execute(&mut *tx).await.map_err(error)?;
            }
        }
        tx.commit().await.map_err(error)
    }

    /// Fechas de todos los favoritos de `username`.
    pub async fn stars(&self, username: &str) -> Result<Stars, CoreError> {
        let mut stars = Stars::default();
        let songs = "SELECT path, starred_at FROM user_star WHERE username = ?1";
        for row in self.star_rows(songs, username).await? {
            let path = row.try_get("path").map_err(error)?;
            stars.songs.insert(path, starred_at(&row)?);
        }
        let albums = "SELECT owner, name, starred_at FROM user_star_album WHERE username = ?1";
        for row in self.star_rows(albums, username).await? {
            let owner = row.try_get("owner").map_err(error)?;
            let name = row.try_get("name").map_err(error)?;
            let of_owner: &mut HashMap<String, i64> = stars.albums.entry(owner).or_default();
            of_owner.insert(name, starred_at(&row)?);
        }
        let artists = "SELECT artist, starred_at FROM user_star_artist WHERE username = ?1";
        for row in self.star_rows(artists, username).await? {
            let artist = row.try_get("artist").map_err(error)?;
            stars.artists.insert(artist, starred_at(&row)?);
        }
        Ok(stars)
    }

    async fn star_rows(&self, sql: &str, username: &str) -> Result<Vec<SqliteRow>, CoreError> {
        let query = sqlx::query(sql).bind(username);
        query.fetch_all(&self.pool).await.map_err(error)
    }

    /// Favoritos de `username` que siguen en la biblioteca; con `root`, los que
    /// tienen algo en esa raíz (musicFolderId).
    pub async fn starred(&self, username: &str, root: Option<&str>) -> Result<Starred, CoreError> {
        let rows = |sql: String| async move {
            let query = sqlx::query(&sql).bind(username).bind(root);
            query.fetch_all(&self.pool).await.map_err(error)
        };
        let artists = rows(starred_artists_sql()).await?;
        let albums = rows(starred_albums_sql()).await?;
        let songs = rows(starred_songs_sql()).await?;
        let artist = |r: &SqliteRow| {
            let albums: i64 = r.try_get("albums").map_err(error)?;
            Ok((r.try_get("artist").map_err(error)?, albums.max(0) as u64))
        };
        Ok(Starred {
            artists: artists.iter().map(artist).collect::<Result<_, _>>()?,
            albums: albums.iter().map(album_row).collect::<Result<_, _>>()?,
            songs: songs.iter().map(media_row).collect::<Result<_, _>>()?,
        })
    }
}

fn starred_at(row: &SqliteRow) -> Result<i64, CoreError> {
    row.try_get("starred_at").map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(root: &str, path: &str, artist: &str, album: &str, owner: Option<&str>) -> MediaFile {
        MediaFile {
            path: path.into(),
            title: "T".into(),
            artist: Some(artist.into()),
            album: Some(album.into()),
            album_artist: owner.map(Into::into),
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(1000),
            size: 1,
            mtime: 1_700_000_000,
            format: "mp3".into(),
            root: root.into(),
            physical_path: None,
            start_ms: None,
        }
    }

    fn song(path: &str) -> Star {
        Star::Song(path.into())
    }

    fn album(artist: &str, name: &str) -> Star {
        let (artist, name) = (artist.into(), name.into());
        Star::Album { artist, name }
    }

    fn artist(name: &str) -> Star {
        Star::Artist(name.into())
    }

    /// Dos raíces, dos álbumes homónimos y un compilado repartido.
    async fn library() -> Db {
        let db = Db::open_in_memory().await.unwrap();
        db.upsert_media_files(&[
            track("/r1", "/r1/q.mp3", "Queen", "Hits", None),
            track("/r2", "/r2/a.mp3", "ABBA", "Hits", None),
            track("/r1", "/r1/c.mp3", "Queen", "Comp", Some("Varios")),
            track("/r2", "/r2/c.mp3", "ABBA", "Comp", Some("Varios")),
        ])
        .await
        .unwrap();
        db
    }

    /// (artistas con su conteo, álbumes con sus pistas, pistas)
    async fn names(db: &Db, root: Option<&str>) -> (Vec<String>, Vec<String>, Vec<String>) {
        let found = db.starred("u", root).await.unwrap();
        (
            found
                .artists
                .iter()
                .map(|(name, albums)| format!("{name} {albums}"))
                .collect(),
            found
                .albums
                .iter()
                .map(|a| format!("{}/{} {}", a.artist, a.name, a.songs))
                .collect(),
            found.songs.iter().map(|s| s.path.clone()).collect(),
        )
    }

    /// Pone fechas distintas, que `set_stars` no puede (usa la de ahora).
    async fn date(db: &Db, table: &str, filter: &str, at: i64) {
        let sql = format!("UPDATE {table} SET starred_at = {at} WHERE {filter}");
        sqlx::query(&sql).execute(&db.pool).await.unwrap();
    }

    #[tokio::test]
    async fn stars_of_every_kind_roundtrip() {
        let db = library().await;
        let all = [
            song("/r1/q.mp3"),
            album("Queen", "Hits"),
            album("Varios", "Comp"),
            artist("Queen"),
            // Solo es artista de álbum.
            artist("Varios"),
        ];
        db.set_stars("u", &all, true).await.unwrap();
        for (table, filter, at) in [
            ("user_star", "1", 0),
            ("user_star_album", "owner = 'Queen'", 60),
            ("user_star_album", "owner = 'Varios'", 120),
            ("user_star_artist", "artist = 'Queen'", 180),
            ("user_star_artist", "artist = 'Varios'", 86_400),
        ] {
            date(&db, table, filter, at).await;
        }
        let stars = db.stars("u").await.unwrap();
        let at = |time: &str| Some(format!("1970-01-{time}Z"));
        assert_eq!(stars.song("/r1/q.mp3"), at("01T00:00:00"));
        assert_eq!(stars.album(("Queen", "Hits")), at("01T00:01:00"));
        assert_eq!(stars.artist("Queen"), at("01T00:03:00"));
        // El homónimo de otro artista no.
        assert_eq!(stars.album(("ABBA", "Hits")), None);
        assert_eq!(stars.album(("Queen", "Comp")), None);
        assert_eq!(stars.song("/r2/a.mp3"), None);
        assert_eq!(stars.artist("ABBA"), None);
        // Otro usuario no ve nada.
        let other = db.stars("otro").await.unwrap();
        assert_eq!(other.song("/r1/q.mp3"), None);
        assert!(db.starred("otro", None).await.unwrap().songs.is_empty());

        // Los más recientes primero.
        let strings = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let (artists, albums, songs) = names(&db, None).await;
        assert_eq!(artists, strings(&["Varios 1", "Queen 2"]));
        assert_eq!(albums, strings(&["Varios/Comp 2", "Queen/Hits 1"]));
        assert_eq!(songs, strings(&["/r1/q.mp3"]));
        // Con raíz: lo que tiene algo en ella, y el álbum con todas sus pistas.
        let (artists, albums, songs) = names(&db, Some("/r2")).await;
        assert_eq!(artists, strings(&["Varios 1"]));
        assert_eq!(albums, strings(&["Varios/Comp 2"]));
        assert!(songs.is_empty());

        db.set_stars("u", &all, false).await.unwrap();
        assert_eq!(names(&db, None).await, Default::default());
    }

    #[tokio::test]
    async fn repeating_changes_nothing() {
        let db = library().await;
        let stars = [song("/r1/q.mp3"), album("Queen", "Hits"), artist("Queen")];
        // Desmarcar lo que no estaba marcado no es un error.
        db.set_stars("u", &stars, false).await.unwrap();
        db.set_stars("u", &stars, true).await.unwrap();
        for table in ["user_star", "user_star_album", "user_star_artist"] {
            date(&db, table, "1", 60).await;
        }
        // Volver a marcar tampoco cambia la fecha.
        db.set_stars("u", &stars, true).await.unwrap();
        let dates = db.stars("u").await.unwrap();
        let first = Some("1970-01-01T00:01:00Z".to_owned());
        assert_eq!(dates.song("/r1/q.mp3"), first);
        assert_eq!(dates.album(("Queen", "Hits")), first);
        assert_eq!(dates.artist("Queen"), first);
        // Un repetido en el mismo pedido tampoco.
        let twice = [stars[0].clone(), stars[0].clone()];
        db.set_stars("u", &twice, true).await.unwrap();
        db.set_stars("u", &twice, false).await.unwrap();
        assert!(db.starred_paths("u").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn starred_queries_do_not_scan_the_library() {
        let db = library().await;
        for sql in [
            starred_songs_sql(),
            starred_artists_sql(),
            starred_albums_sql(),
        ] {
            let plan = sqlx::query(&format!("EXPLAIN QUERY PLAN {sql}"))
                .bind("u")
                .bind("/r")
                .fetch_all(&db.pool)
                .await
                .unwrap();
            let plan: Vec<String> = plan.iter().map(|r| r.get("detail")).collect();
            let scans = plan.iter().any(|step| step.starts_with("SCAN m"));
            assert!(!scans, "{sql}: {plan:#?}");
        }
    }

    #[tokio::test]
    async fn star_queries_fail_when_a_table_is_missing() {
        for table in [
            "user_star",
            "user_star_album",
            "user_star_artist",
            "media_file",
        ] {
            let db = library().await;
            sqlx::query(&format!("DROP TABLE {table}"))
                .execute(&db.pool)
                .await
                .unwrap();
            let all = [song("/r1/q.mp3"), album("Queen", "Hits"), artist("Queen")];
            let failed = |r: Result<(), CoreError>| matches!(r, Err(CoreError::Db(_)));
            assert!(failed(db.set_stars("u", &all, true).await), "{table}");
            assert!(failed(db.set_stars("u", &all, false).await), "{table}");
            assert!(failed(db.starred("u", None).await.map(drop)), "{table}");
            if table != "media_file" {
                assert!(failed(db.stars("u").await.map(drop)), "{table}");
            }
        }
    }
}
