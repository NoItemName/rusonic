//! Handlers de browse: getIndexes / getArtists / getMusicDirectory / getArtist
//! / getAlbum / getSong / search2 / search3 / getRandomSongs.
//!
//! Modelo de IDs:
//! - Carpeta de música (`musicFolder`): `folder_id(raíz)`, hash FNV-1a de 64
//!   bits de la ruta canónica de la raíz, en hex de 16 dígitos. Es estable
//!   entre reinicios (no depende del orden de la configuración) mientras no
//!   cambie la ruta de la carpeta.
//! - Directorio: `<folder>` para la raíz misma y `<folder>:<ruta relativa>`
//!   para subcarpetas (separador '/'). Lo emiten getIndexes (para el artista:
//!   carpeta común de sus pistas) y getMusicDirectory (subcarpetas y `parent`
//!   de las pistas).
//! - Pista: `id` = ruta absoluta (como antes, lo usan stream/getSong);
//!   `path` = ruta relativa a la raíz; `musicFolderId` = carpeta de la raíz.
//! - Artista (getArtists/search, y `artistId` de los álbumes): el nombre. No
//!   dice la carpeta: getArtists con `musicFolderId` cuenta solo los álbumes
//!   de esa carpeta, pero getArtist muestra los de todas. Son los álbumes con
//!   alguna pista suya y los que lo tienen como artista de álbum.
//! - getArtist también acepta un id de directorio (el artista de getIndexes):
//!   los álbumes son los de todas las pistas que hay bajo él. Si es una raíz
//!   con pistas sueltas, incluye los de otros artistas.
//! - Álbum: `album:<artista>/<nombre>`, con los dos escapados (ver
//!   `album_id`). Lo identifica ese par, según la regla de `Db::album_key`:
//!   dos artistas con un álbum del mismo nombre tienen ids distintos y un
//!   compilado tiene uno solo. Tampoco dice la carpeta: un álbum se anuncia
//!   siempre con todas sus pistas, que son las que abre getAlbum. Una pista
//!   sin álbum forma uno con su título; se llega a él por getArtist, pero ella
//!   no lleva `albumId`.
//! - `coverArt`: la ruta de una pista (en un álbum, una de las suyas). Los
//!   directorios no lo llevan: getCoverArt no los resuelve.

mod articles;
mod handlers_directory;
mod handlers_indexes;
mod handlers_items;
mod ids;
mod nodes;

pub(crate) use handlers_directory::{get_music_directory, songs_in_dir};
pub(crate) use handlers_indexes::{get_artists, get_indexes};
pub(crate) use handlers_items::{
    get_album, get_album_list2, get_artist, get_genres, get_music_folders, get_random_songs,
    get_song, internal, search, search3,
};
pub(crate) use ids::{folder_filter, folder_scope, param, params};
pub(crate) use nodes::{album_node, single_artist, song_node, song_plays};
