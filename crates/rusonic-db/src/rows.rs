use rusonic_core::{CoreError, MediaFile, Playlist};
use sqlx::Row;

use crate::AlbumInfo;

/// Fila cruda de playlist (para mapear a `Playlist`).
#[derive(sqlx::FromRow)]
struct PlaylistRow {
    id: i64,
    name: String,
    owner: String,
    public: i64,
    created: i64,
    changed: i64,
    song_count: i64,
    duration_ms: i64,
}

pub(crate) fn playlist_row(r: &sqlx::sqlite::SqliteRow) -> Result<Playlist, CoreError> {
    let row = PlaylistRow {
        id: r
            .try_get("id")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
        name: r
            .try_get("name")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
        owner: r
            .try_get("owner")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
        public: r
            .try_get("public")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
        created: r
            .try_get("created")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
        changed: r
            .try_get("changed")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
        song_count: r
            .try_get("song_count")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
        duration_ms: r
            .try_get("duration_ms")
            .map_err(|e| CoreError::Db(format!("playlist_row: {e}")))?,
    };
    Ok(Playlist {
        id: row.id,
        name: row.name,
        owner: row.owner,
        public: row.public != 0,
        created: row.created,
        changed: row.changed,
        song_count: row.song_count.max(0) as u64,
        duration_ms: row.duration_ms.max(0) as u64,
    })
}

/// Segundos desde epoch como i64.
pub(crate) fn unix_now() -> Result<i64, CoreError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .map_err(|e| CoreError::Db(format!("reloj: {e}")))
}

/// Segundos epoch -> RFC3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`).
///
/// Sin dependencias de fecha: algoritmo de Howard Hinnant (civil_from_days).
/// Se usa para el atributo `created` de álbumes (la fecha de alta del
/// reference no es determinista, así que se normaliza en parity).
pub(crate) fn epoch_to_rfc3339(epoch: i64) -> String {
    let secs = epoch.max(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y0 = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y0 + 1 } else { y0 };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Convierte una fila sqlx de media_file en un MediaFile de dominio.
pub(crate) fn media_row(r: &sqlx::sqlite::SqliteRow) -> Result<MediaFile, CoreError> {
    Ok(MediaFile {
        path: media_col(r, "path")?,
        title: media_col(r, "title")?,
        artist: r.try_get("artist").unwrap_or_default(),
        album: r.try_get("album").unwrap_or_default(),
        album_artist: r.try_get("album_artist").unwrap_or_default(),
        track: r.try_get("track").unwrap_or_default(),
        disc: r.try_get("disc").unwrap_or_default(),
        year: r.try_get("year").unwrap_or_default(),
        genre: r.try_get("genre").unwrap_or_default(),
        duration_ms: r.try_get("duration_ms").unwrap_or_default(),
        size: r
            .try_get::<u64, _>("size")
            .map_err(|e| CoreError::Db(format!("media_row: {e}")))?,
        mtime: r
            .try_get::<i64, _>("mtime")
            .map_err(|e| CoreError::Db(format!("media_row: {e}")))?,
        format: media_col(r, "format")?,
        root: media_col(r, "root")?,
        physical_path: r.try_get("physical_path").unwrap_or_default(),
        start_ms: r
            .try_get::<Option<i64>, _>("start_ms")
            .unwrap_or_default()
            .map(|v| v.max(0) as u64),
    })
}

/// Convierte una fila de [`ALBUM_SELECT`] en un `AlbumInfo`.
pub(crate) fn album_row(r: &sqlx::sqlite::SqliteRow) -> Result<AlbumInfo, CoreError> {
    let error = |e| CoreError::Db(format!("album_row: {e}"));
    let int = |name: &str| r.try_get::<i64, _>(name).map_err(error);
    Ok(AlbumInfo {
        name: r.try_get("name").map_err(error)?,
        artist: r.try_get("owner").map_err(error)?,
        cover: r.try_get("cover").map_err(error)?,
        songs: int("songs")?.max(0) as u64,
        duration: int("duration")?.max(0) as u64,
        year: r.try_get("year").map_err(error)?,
        genre: r.try_get("genre").map_err(error)?,
        created: epoch_to_rfc3339(int("created")?),
    })
}

fn media_col(r: &sqlx::sqlite::SqliteRow, name: &str) -> Result<String, CoreError> {
    r.try_get(name)
        .map_err(|e| CoreError::Db(format!("media_row: {e}")))
}
