//! Structs de plantilla askama de las páginas y fragmentos htmx. Los
//! modelos compartidos (TrackRow, Page, …) viven en `crate::views`.

use rusonic_core::ScanStatus;

use crate::folders::FolderFilter;
use crate::views::{AlbumCard, Page, PlaylistRow, TrackRow};

/// Página de artistas (índice).
#[derive(askama::Template)]
#[template(path = "artists.html")]
pub(crate) struct ArtistsPage {
    pub page: Page,
    pub folders: FolderFilter,
    pub artists: Vec<(String, u64)>,
}

/// Página de un artista: sus álbumes.
#[derive(askama::Template)]
#[template(path = "artist.html")]
pub(crate) struct ArtistPage {
    pub page: Page,
    pub folders: FolderFilter,
    pub artist: String,
    pub albums: Vec<AlbumCard>,
}

/// Página de un álbum: sus pistas.
#[derive(askama::Template)]
#[template(path = "album.html")]
pub(crate) struct AlbumPage {
    pub page: Page,
    pub folders: FolderFilter,
    pub artist: String,
    pub album: String,
    pub year: String,
    /// Pista de la que sale la portada; vacía si el álbum no tiene pistas.
    pub cover: String,
    pub tracks: Vec<TrackRow>,
}

/// Página de resultados de búsqueda.
#[derive(askama::Template)]
#[template(path = "search.html")]
pub(crate) struct SearchPage {
    pub page: Page,
    pub folders: FolderFilter,
    pub query: String,
    pub tracks: Vec<TrackRow>,
}

/// Página de pistas con estrella.
#[derive(askama::Template)]
#[template(path = "starred.html")]
pub(crate) struct StarredPage {
    pub page: Page,
    pub folders: FolderFilter,
    pub tracks: Vec<TrackRow>,
}

/// Página de playlists.
#[derive(askama::Template)]
#[template(path = "playlists.html")]
pub(crate) struct PlaylistsPage {
    pub page: Page,
    pub playlists: Vec<PlaylistRow>,
}

/// Página de una playlist: canciones + crear/borrar.
#[derive(askama::Template)]
#[template(path = "playlist.html")]
pub(crate) struct PlaylistPage {
    pub page: Page,
    pub id: i64,
    pub name: String,
    pub owner: String,
    pub public: bool,
    pub editable: bool,
    pub tracks: Vec<TrackRow>,
    /// Pistas de la playlist que ya no están en la biblioteca.
    pub missing: u64,
}

/// Fragmento htmx: playlists a las que se puede agregar.
#[derive(askama::Template)]
#[template(path = "playlist_options.html")]
pub(crate) struct PlaylistOptions {
    pub playlists: Vec<PlaylistRow>,
}

/// Página de import de playlists .m3u/.m3u8 (formulario + resultado).
#[derive(askama::Template)]
#[template(path = "playlist_import.html")]
pub(crate) struct PlaylistImportPage {
    pub page: Page,
    pub error: Option<String>,
    pub done: Option<ImportDone>,
}

/// Resumen de un import exitoso.
#[derive(Debug)]
pub(crate) struct ImportDone {
    pub name: String,
    pub found: usize,
    pub total: usize,
    pub missing: Vec<String>,
}

/// Página de settings: usuario + estado del escaneo.
#[derive(askama::Template)]
#[template(path = "settings.html")]
pub(crate) struct SettingsPage {
    pub page: Page,
    pub scan: ScanStatus,
    pub songs: u64,
}

/// Fragmento htmx: una fila de pista (star/rating se actualizan sin recargar).
#[derive(askama::Template)]
#[template(path = "track_row.html")]
pub(crate) struct TrackRowFragment {
    pub track: TrackRow,
}
