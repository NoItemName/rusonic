//! rusonic-db: sqlx + SQLite (migraciones, repos). Depende: core.
//! Fachada pública única: `Db`.
//!
//! SQLite en modo WAL + busy_timeout=5s: escrituras en serie (1 a la vez),
//! lecturas concurrente ilimitado — suficiente para un server de música
//! doméstico. La DB vive detrás de esta fachada; si algún día escala a
//! Postgres, solo se toca este crate.

mod albums;
mod annotations;
mod folders;
mod library;
mod lyrics;
mod media;
mod playlists;
mod rows;
mod scan;
mod star_sql;
mod stars;
mod users;

pub use folders::{folder_id, Folder};
pub use lyrics::{CachedLyrics, LyricsStatus};
pub use media::PlayInfo;

use std::path::Path;
use std::time::Duration;

pub use stars::{Star, Starred, Stars};

use rusonic_core::CoreError;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use sqlx::SqlitePool;

pub(crate) use rows::{album_row, epoch_to_rfc3339, media_row, unix_now};

/// Un álbum agregado de la librería, siempre con todas sus pistas.
///
/// Lo identifica el par `(artist, name)` de [`Db::album_key`]: dos artistas
/// con el mismo nombre de álbum son álbumes distintos, y un compilado es uno
/// solo. `year`/`genre` agregan con MAX: el reference toma el valor del último
/// archivo procesado en su scan (orden no determinista), así que MAX es el
/// proxy determinista más cercano (~98-99% de match contra su DB real,
/// verificado con 2365 álbumes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumInfo {
    pub name: String,
    pub artist: String,
    /// Path de la pista de la que sale la portada: el menor del álbum.
    pub cover: String,
    pub songs: u64,
    /// Suma de duraciones en segundos, redondeada al entero más cercano
    /// (como `Math.round` del reference).
    pub duration: u64,
    pub year: Option<i32>,
    pub genre: Option<String>,
    /// Fecha de alta del álbum en RFC3339 UTC. Proxy: mtime mínimo de sus
    /// pistas (la del reference es el `changed` del archivo que la creó en su
    /// scan, no determinista; el valor nunca matchea).
    pub created: String,
}

/// Columnas de [`AlbumInfo`] (ver `album_row`). Se completa con un filtro y
/// `GROUP BY album_owner, album_name`, la clave de la migración 0008.
/// `duration_ms` se suma y se redondea a entero (Math.round del reference).
pub(crate) const ALBUM_SELECT: &str = "SELECT album_name AS name,
        album_owner AS owner,
        MIN(path) AS cover,
        COUNT(*) AS songs,
        CAST(ROUND(SUM(COALESCE(duration_ms, 0)) / 1000.0) AS INTEGER) AS duration,
        MAX(year) AS year,
        MAX(genre) AS genre,
        MIN(mtime) AS created
     FROM media_file";

/// Filtro de las pistas bajo el prefijo ?2 en la raíz ?1. El prefijo es
/// literal; el rango es para que SQLite use el índice de `path`, y el `+`,
/// para que no elija el de `root`, que no descarta casi nada.
pub(crate) const UNDER_PREFIX: &str = "+root = ?1 AND path >= ?2 AND path < ?2 || char(1114111)
     AND substr(path, 1, length(?2)) = ?2";

/// Filtro de las pistas del artista ?1 o de sus álbumes.
pub(crate) const WITH_ARTIST: &str = "track_artist = ?1 OR album_owner = ?1";

/// Une raíces permitidas en un scope para las consultas (separador 0x1F).
pub fn scope(roots: &[String]) -> String {
    roots.join("\x1f")
}

/// Condición SQL: la raíz de la fila está en el scope indicado (o el scope
/// es NULL = todas). Un scope vacío no matchea ninguna raíz (default-closed).
pub(crate) fn scope_pred_col(col: &str, ph: &str) -> String {
    format!(
        "({ph} IS NULL OR ({col} != '' AND instr(char(31) || {ph} || char(31), \
         char(31) || {col} || char(31)) > 0))"
    )
}

pub(crate) fn scope_pred(ph: &str) -> String {
    scope_pred_col("root", ph)
}

/// Consulta de los álbumes, completos, con alguna pista que cumple `filter`.
pub(crate) fn albums_with_sql(filter: &str) -> String {
    format!(
        "{ALBUM_SELECT}
         WHERE (album_owner, album_name) IN
               (SELECT album_owner, album_name FROM media_file WHERE {filter})
         GROUP BY album_owner, album_name
         ORDER BY year, name, owner"
    )
}

/// Fachada de acceso a datos. Envuelve el pool de sqlx + SQLite.
#[derive(Debug, Clone)]
pub struct Db {
    pub(crate) pool: SqlitePool,
}

impl Db {
    /// Abre (o crea) la DB en `path`, corre migraciones y configura
    /// WAL + busy_timeout=5s. `path` vacío o inexistente devuelve error.
    pub async fn open(path: &Path) -> Result<Self, CoreError> {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(opts)
            .await
            .map_err(|e| CoreError::Db(format!("no se pudo abrir {}: {e}", path.display())))?;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|e| CoreError::Db(format!("migraciones fallaron: {e}")))?;
        Ok(Self { pool })
    }

    /// Abre una DB en memoria (tests y arranques sin datos persistentes).
    pub async fn open_in_memory() -> Result<Self, CoreError> {
        let opts = SqliteConnectOptions::new()
            .filename(":memory:")
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            // Cada conexión :memory: es una DB aparte; una sola conexión
            // para que las migraciones valgan para todo el pool.
            .max_connections(1)
            .connect_with(opts)
            .await
            .map_err(|e| CoreError::Db(format!("DB en memoria falló: {e}")))?;
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .map_err(|e| CoreError::Db(format!("migraciones fallaron: {e}")))?;
        Ok(Self { pool })
    }
}

#[cfg(test)]
mod tests {
    use rusonic_core::MediaFile;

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

    #[tokio::test]
    async fn queries_fail_when_table_missing() {
        let database = db().await;
        // Soltar la tabla media_file: todas las queries sobre ella fallan.
        sqlx::query("DROP TABLE media_file")
            .execute(&database.pool)
            .await
            .unwrap();
        sqlx::query("DROP TABLE lyrics_cache")
            .execute(&database.pool)
            .await
            .unwrap();
        assert!(database.all_media_paths().await.is_err());
        assert!(database.media_file_count().await.is_err());
        assert!(database.delete_media_file("/x").await.is_err());
        assert!(database
            .upsert_media_file(&track("/a/1.mp3", "t", None, None))
            .await
            .is_err());
        assert!(database.artist_index(None).await.is_err());
        assert!(database.albums_of_artist("A", None).await.is_err());
        assert!(database.songs_of_album("A", "B").await.is_err());
        assert!(database.song_by_path("/x").await.is_err());
        assert!(database.genres(None).await.is_err());
        assert!(database.album_list("random", 5, None).await.is_err());
        assert!(database.album_tracks("A", "X", None).await.is_err());
        assert!(database.albums_with_artist("A", None).await.is_err());
        assert!(database.albums_under("/r", "/r/").await.is_err());
        assert!(database.artist_album_counts(None).await.is_err());
        assert!(database.search_media("t", 5).await.is_err());
        assert!(database.play_count("/x").await.is_err());
        assert!(database.play_date_ms("/x").await.is_err());
        assert!(database.increment_play_count("/x", None).await.is_err());
        let row = crate::lyrics::CachedLyrics {
            lrclib_id: None,
            status: crate::lyrics::LyricsStatus::NotFound,
            plain_lyrics: None,
            synced_lyrics: None,
            fetched_at: 0,
        };
        assert!(database.lyrics_by_path("/x").await.is_err());
        assert!(database.put_lyrics("/x", &row).await.is_err());
    }
}
