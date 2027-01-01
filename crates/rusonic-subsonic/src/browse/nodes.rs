//! Nodos de respuesta compartidos por los handlers: la pista, el álbum y
//! helpers de presentación sobre filas de la DB.

use std::collections::HashMap;

use rusonic_core::{CoreError, MediaFile};
use rusonic_db::{AlbumInfo, Db, PlayInfo, Stars};
use rusonic_transcode::Transcoder;

use crate::album_id;
use crate::document::Node;

use super::ids::{dir_id, folder_id, parent_rel, rel_path, tag_value};

/// Una pista (`song`, `child` o `entry`, según quién la liste). `id` es la
/// ruta absoluta y también va en `coverArt` (getCoverArt la resuelve sin
/// ambigüedad); si la fila tiene raíz, también `path` (relativo), `parent`
/// (id del directorio) y `musicFolderId`. `contentType` y `suffix` son los del
/// original: si se manda convertida lo dice el Content-Type de esa respuesta,
/// porque depende de lo que pida cada app. `plays` trae los datos de scrobbling
/// por ruta (`Db::play_info`): una pista sin entrada en el mapa se muestra sin
/// `playCount`/`playDate` (nunca reproducida). `mediaFileId` no existe en este
/// servidor (las pistas se identifican por path) y `userRating` tampoco
/// (`user_rating` es por usuario y song_node no recibe al usuario): se omiten.
pub(crate) fn song_node(mf: &MediaFile, stars: &Stars, plays: &HashMap<String, PlayInfo>) -> Node {
    let album = tag_value(&mf.album);
    let mut node = Node::new().attr("id", &mf.path);
    let mut path = mf.path.as_str();
    if let Some(rel) = rel_path(&mf.root, &mf.path) {
        let folder = folder_id(&mf.root);
        node = node
            .attr("parent", dir_id(&folder, parent_rel(rel)))
            .attr("musicFolderId", folder);
        path = rel;
    }
    let play = plays.get(&mf.path);
    node.attr("path", path)
        .attr_opt(
            "albumId",
            album.map(|_| album_id::encode(Db::album_key(mf))),
        )
        .attr("coverArt", &mf.path)
        .attr("title", &mf.title)
        .attr("album", album.unwrap_or(""))
        .attr("artist", mf.artist.as_deref().unwrap_or(""))
        .attr("track", mf.track.unwrap_or(0))
        .attr_opt("year", known_year(mf.year))
        .attr("genre", mf.genre.as_deref().unwrap_or(""))
        .attr("duration", mf.duration_ms.unwrap_or(0) / 1000)
        .attr("size", mf.size)
        .attr_opt(
            "bitRate",
            mf.duration_ms
                .filter(|ms| *ms > 0)
                .map(|ms| mf.size.saturating_mul(8) / ms),
        )
        .attr("created", rfc3339(mf.mtime))
        .attr_opt("playCount", play.map(|p| p.play_count as u64))
        // play_date se guarda en epoch ms; rfc3339 espera segundos.
        .attr_opt(
            "playDate",
            play.and_then(|p| p.play_date.map(|ms| rfc3339(ms / 1000))),
        )
        .attr("isDir", false)
        .attr("isVideo", false)
        .attr("type", "music")
        .attr("contentType", Transcoder::content_type(&mf.format))
        .attr("suffix", &mf.format)
        .attr_opt("starred", stars.song(&mf.path))
}

/// Datos de reproducción de un lote de pistas: un mapa `path -> PlayInfo`
/// con una sola lectura a la DB. Una ruta que no está en la biblioteca no
/// aparece en el mapa (song_node la omite como nunca reproducida).
pub(crate) async fn song_plays(
    db: &Db,
    songs: &[MediaFile],
) -> Result<HashMap<String, PlayInfo>, CoreError> {
    let paths: Vec<&str> = songs.iter().map(|s| s.path.as_str()).collect();
    db.play_info(&paths).await
}

/// Epoch (segundos) -> RFC3339 UTC (`yyyy-MM-ddTHH:mm:ssZ`), sin deps.
/// Algoritmo de Howard Hinnant (civil_from_days), el mismo de
/// `epoch_to_rfc3339` en rusonic-db, que no es público fuera del crate.
fn rfc3339(epoch: i64) -> String {
    let secs = epoch.max(0) as u64;
    let days = (secs / 86_400) as i64;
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

/// Lo que identifica un álbum: `id`, `name`, `artist`, `artistId` y `coverArt`
/// (el path de una de sus pistas).
pub(crate) fn album_header((artist, name): (&str, &str), cover: &str) -> Node {
    Node::new()
        .attr("id", album_id::encode((artist, name)))
        .attr("name", name)
        .attr("artist", artist)
        .attr("artistId", artist)
        .attr("coverArt", cover)
}

/// El año, si se conoce.
pub(crate) fn known_year(year: Option<i32>) -> Option<i32> {
    year.filter(|y| *y > 0)
}

/// Un álbum de getAlbumList2 y getArtist.
///
/// Atributos como el reference (AlbumID3), en su orden de JAXB: los de
/// [`album_header`], `songCount`, `duration` (segundos, redondeado), `created`
/// (mtime mínimo del álbum en RFC3339; la del reference es el `changed` del
/// archivo que la creó en su scan, no determinista), y `year`/`genre` cuando
/// existen. `starred` va solo si es favorito y `playCount` no se emite (el
/// reference los omite cuando son null).
pub(crate) fn album_node(album: &AlbumInfo, stars: &Stars) -> Node {
    album_header((&album.artist, &album.name), &album.cover)
        .attr("songCount", album.songs)
        .attr("duration", album.duration)
        .attr("created", &album.created)
        .attr_opt("year", known_year(album.year))
        .attr_opt("genre", tag_value(&album.genre))
        .attr_opt("starred", stars.album((&album.artist, &album.name)))
}

/// Artista de todas las pistas, si es uno solo.
pub(crate) fn single_artist(songs: &[MediaFile]) -> Option<&str> {
    let artist = tag_value(&songs.first()?.artist)?;
    songs
        .iter()
        .all(|s| s.artist.as_deref() == Some(artist))
        .then_some(artist)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::xml_of;

    #[test]
    fn song_node_with_root_has_relative_path_parent_and_folder() {
        let mf = MediaFile {
            path: "/m/Queen/Jazz/01 t.mp3".into(),
            title: "T".into(),
            artist: Some("Queen".into()),
            album: Some("Jazz".into()),
            album_artist: None,
            track: Some(1),
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(3500),
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        };
        let xml = xml_of("child", &song_node(&mf, &Stars::default(), &HashMap::new()));
        let folder = folder_id("/m");
        assert!(xml.contains(r#"id="/m/Queen/Jazz/01 t.mp3""#), "got: {xml}");
        assert!(xml.contains(r#"path="Queen/Jazz/01 t.mp3""#), "got: {xml}");
        assert!(
            xml.contains(&format!(r#"parent="{folder}:Queen/Jazz""#)),
            "got: {xml}"
        );
        assert!(
            xml.contains(&format!(r#"musicFolderId="{folder}""#)),
            "got: {xml}"
        );
        assert!(
            xml.contains(r#"albumId="album:Queen/Jazz" coverArt="/m/Queen/Jazz/01 t.mp3""#),
            "got: {xml}"
        );
        assert!(xml.contains(r#"duration="3""#), "got: {xml}");
    }

    #[test]
    fn song_node_without_root_keeps_absolute_path_and_no_scope() {
        let mf = MediaFile {
            path: "/m/x.mp3".into(),
            title: "X".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: None,
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        };
        let xml = xml_of("song", &song_node(&mf, &Stars::default(), &HashMap::new()));
        assert!(xml.contains(r#"path="/m/x.mp3""#), "got: {xml}");
        assert!(!xml.contains("musicFolderId"), "got: {xml}");
        assert!(!xml.contains("albumId"), "got: {xml}");
        assert!(!xml.contains("parent="), "got: {xml}");
    }

    #[test]
    fn song_node_without_plays_omits_play_attrs() {
        let mf = MediaFile {
            path: "/m/x.mp3".into(),
            title: "X".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: None,
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        };
        let xml = xml_of("song", &song_node(&mf, &Stars::default(), &HashMap::new()));
        assert!(!xml.contains("playCount"), "got: {xml}");
        assert!(!xml.contains("playDate"), "got: {xml}");
        // Sin duración no se puede estimar el bitrate; con mtime 0, epoch.
        assert!(!xml.contains("bitRate"), "got: {xml}");
        assert!(
            xml.contains(r#"created="1970-01-01T00:00:00Z""#),
            "got: {xml}"
        );
    }

    #[test]
    fn song_node_shows_year_size_bitrate_created_and_plays() {
        let mut mf = MediaFile {
            path: "/m/x.mp3".into(),
            title: "X".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: Some(1975),
            genre: None,
            // 1000 bytes en 1000 ms: 1000*8/1000 = 8 kbps.
            duration_ms: Some(1000),
            size: 1000,
            mtime: 1_700_000_000,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        };
        let mut plays = HashMap::new();
        plays.insert(
            "/m/x.mp3".to_owned(),
            PlayInfo {
                play_count: 3,
                play_date: Some(1_700_000_060_000),
            },
        );
        let xml = xml_of("song", &song_node(&mf, &Stars::default(), &plays));
        assert!(xml.contains(r#"year="1975""#), "got: {xml}");
        assert!(xml.contains(r#"size="1000""#), "got: {xml}");
        assert!(xml.contains(r#"bitRate="8""#), "got: {xml}");
        assert!(
            xml.contains(r#"created="2023-11-14T22:13:20Z""#),
            "got: {xml}"
        );
        assert!(xml.contains(r#"playCount="3""#), "got: {xml}");
        assert!(
            xml.contains(r#"playDate="2023-11-14T22:14:20Z""#),
            "got: {xml}"
        );
        // Año <= 0 se omite, como en album_header.
        mf.year = Some(0);
        let xml = xml_of("song", &song_node(&mf, &Stars::default(), &plays));
        assert!(!xml.contains("year="), "got: {xml}");
    }
}
