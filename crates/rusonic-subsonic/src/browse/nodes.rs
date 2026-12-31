//! Nodos de respuesta compartidos por los handlers: la pista, el álbum y
//! helpers de presentación sobre filas de la DB.

use rusonic_db::{AlbumInfo, Db, Stars};
use rusonic_core::MediaFile;
use rusonic_transcode::Transcoder;

use crate::document::Node;
use crate::{album_id};

use super::ids::{dir_id, folder_id, parent_rel, rel_path, tag_value};

/// Una pista (`song`, `child` o `entry`, según quién la liste). `id` es la
/// ruta absoluta y también va en `coverArt` (getCoverArt la resuelve sin
/// ambigüedad); si la fila tiene raíz, también `path` (relativo), `parent`
/// (id del directorio) y `musicFolderId`. `contentType` y `suffix` son los del
/// original: si se manda convertida lo dice el Content-Type de esa respuesta,
/// porque depende de lo que pida cada app.
pub(crate) fn song_node(mf: &MediaFile, stars: &Stars) -> Node {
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
        .attr("genre", mf.genre.as_deref().unwrap_or(""))
        .attr("duration", mf.duration_ms.unwrap_or(0) / 1000)
        .attr("isDir", false)
        .attr("isVideo", false)
        .attr("type", "music")
        .attr("contentType", Transcoder::content_type(&mf.format))
        .attr("suffix", &mf.format)
        .attr_opt("starred", stars.song(&mf.path))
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
        };
        let xml = xml_of("child", &song_node(&mf, &Stars::default()));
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
        };
        let xml = xml_of("song", &song_node(&mf, &Stars::default()));
        assert!(xml.contains(r#"path="/m/x.mp3""#), "got: {xml}");
        assert!(!xml.contains("musicFolderId"), "got: {xml}");
        assert!(!xml.contains("albumId"), "got: {xml}");
        assert!(!xml.contains("parent="), "got: {xml}");
    }
}