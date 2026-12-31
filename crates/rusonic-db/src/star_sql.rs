//! Consultas SQL de los favoritos: las de existencia/insert/borrado por tipo
//! de [`Star`] y las tres de [`Db::starred`](crate::Db::starred).

use crate::{scope_pred_col, Star, ALBUM_SELECT};

/// Consultas de un [`Star`]. El usuario es ?1, la clave empieza en ?2 y, al
/// insertar, la fecha va al final.
pub(crate) struct Sql {
    pub(crate) exists: &'static str,
    pub(crate) insert: &'static str,
    pub(crate) delete: &'static str,
}

const SONG: Sql = Sql {
    exists: "SELECT EXISTS (SELECT 1 FROM media_file WHERE path = ?2)",
    insert: "INSERT INTO user_star (username, path, starred_at)
             VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    delete: "DELETE FROM user_star WHERE username = ?1 AND path = ?2",
};

const ALBUM: Sql = Sql {
    exists: "SELECT EXISTS (SELECT 1 FROM media_file
                            WHERE album_owner = ?2 AND album_name = ?3)",
    insert: "INSERT INTO user_star_album (username, owner, name, starred_at)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
    delete: "DELETE FROM user_star_album
             WHERE username = ?1 AND owner = ?2 AND name = ?3",
};

const ARTIST: Sql = Sql {
    exists: "SELECT EXISTS (SELECT 1 FROM media_file
                            WHERE track_artist = ?2 OR album_owner = ?2)",
    insert: "INSERT INTO user_star_artist (username, artist, starred_at)
             VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    delete: "DELETE FROM user_star_artist WHERE username = ?1 AND artist = ?2",
};

pub(crate) fn starred_songs_sql() -> String {
    format!(
        "SELECT m.path, m.title, m.artist, m.album, m.album_artist, m.track,
                m.disc, m.year, m.genre, m.duration_ms, m.size, m.mtime, m.format, m.root
         FROM user_star s
         JOIN media_file m ON m.path = s.path
         WHERE s.username = ?1 AND {}
         ORDER BY s.starred_at DESC, m.path",
        scope_pred_col("m.root", "?2")
    )
}

pub(crate) fn starred_artists_sql() -> String {
    format!(
        "SELECT s.artist, (
            SELECT COUNT(*) FROM (
                SELECT DISTINCT album_owner, album_name FROM media_file
                WHERE (track_artist = s.artist OR album_owner = s.artist)
                  AND {})) AS albums
         FROM user_star_artist s
         WHERE s.username = ?1 AND albums > 0
         ORDER BY s.starred_at DESC, s.artist",
        scope_pred_col("+root", "?2")
    )
}

/// Como en `Db::album_list`, la raíz filtra álbumes y no pistas: cada uno se
/// anuncia con todas las suyas.
pub(crate) fn starred_albums_sql() -> String {
    format!(
        "{ALBUM_SELECT}
         WHERE (album_owner, album_name) IN
               (SELECT owner, name FROM user_star_album WHERE username = ?1)
         GROUP BY album_owner, album_name
         HAVING ?2 IS NULL OR MAX({})
         ORDER BY (SELECT s.starred_at FROM user_star_album s
                   WHERE s.username = ?1 AND s.owner = album_owner
                     AND s.name = album_name) DESC,
                  album_name, album_owner",
        scope_pred_col("root", "?2")
    )
}

impl Star {
    pub(crate) fn sql(&self) -> Sql {
        match self {
            Star::Song(_) => SONG,
            Star::Album { .. } => ALBUM,
            Star::Artist(_) => ARTIST,
        }
    }

    pub(crate) fn key(&self) -> Vec<&str> {
        match self {
            Star::Song(path) => vec![path],
            Star::Album { artist, name } => vec![artist, name],
            Star::Artist(name) => vec![name],
        }
    }
}
