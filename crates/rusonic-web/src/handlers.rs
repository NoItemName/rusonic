//! Handlers de las páginas de la UI web: biblioteca (artistas, álbumes),
//! búsqueda, favoritas y ajustes. Cada uno arma su struct de plantilla con
//! datos de la DB (rusonic-web no depende de subsonic: consulta la fachada
//! `Db` directamente).
//!
//! El usuario autenticado llega por el extractor [`Extension<User>`],
//! que lee lo que el middleware [`crate::auth::require_auth`] inserta en
//! las extensiones del request.
//!
//! Los handlers de playlists y de acciones htmx sobre pistas viven en
//! [`crate::playlist_handlers`] y [`crate::track_handlers`].

use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusonic_core::{MediaFile, ScanStatus, User};

use crate::folders::FolderFilter;
use crate::pages::*;
use crate::views::*;
use crate::WebState;

/// Query de búsqueda: `?q=<texto>`.
#[derive(serde::Deserialize)]
pub(crate) struct SearchQuery {
    #[serde(default)]
    pub q: String,
}

/// `GET /`: redirige a artistas.
pub(crate) async fn index() -> Response {
    axum::response::Redirect::to("/artists").into_response()
}

/// `GET /artists`: índice de artistas.
pub(crate) async fn artists(
    State(state): State<WebState>,
    folders: FolderFilter,
    Extension(user): Extension<User>,
) -> Response {
    match state.db.artist_index(folders.scope.as_deref()).await {
        Ok(artists) => render(ArtistsPage {
            page: page(&user, "Artistas"),
            folders,
            artists,
        }),
        Err(_) => internal(),
    }
}

/// `GET /artist/<nombre>`: álbumes de un artista.
pub(crate) async fn artist(
    State(state): State<WebState>,
    Path(name): Path<String>,
    folders: FolderFilter,
    Extension(user): Extension<User>,
) -> Response {
    let albums = match state
        .db
        .albums_of_artist(&name, folders.scope.as_deref())
        .await
    {
        Ok(a) => a,
        Err(_) => return internal(),
    };
    render(ArtistPage {
        page: page(&user, &name),
        folders,
        artist: name,
        albums: albums
            .into_iter()
            .map(|(album, songs, year, first)| AlbumCard {
                name: album,
                songs,
                year: year.map(|y| y.to_string()).unwrap_or_default(),
                cover: first,
            })
            .collect(),
    })
}

/// `GET /album/<artista>/<album>`: pistas del álbum. Son siempre todas: la
/// carpeta elegida solo se conserva en el link al artista.
pub(crate) async fn album(
    State(state): State<WebState>,
    Path((artist, album)): Path<(String, String)>,
    folders: FolderFilter,
    Extension(user): Extension<User>,
) -> Response {
    let songs = match state
        .db
        .songs_of_album_in(&artist, &album, folders.access.as_deref())
        .await
    {
        Ok(s) => s,
        Err(_) => return internal(),
    };
    let year = songs.first().and_then(|s| s.year);
    // La misma pista que usa la tarjeta (menor path): comparten la caché.
    let cover = songs.iter().map(|s| s.path.clone()).min();
    let tracks = track_rows(&state, &user, songs).await;
    render(AlbumPage {
        page: page(&user, &album),
        folders,
        artist,
        album,
        year: year.map(|y| y.to_string()).unwrap_or_default(),
        cover: cover.unwrap_or_default(),
        tracks,
    })
}

/// `GET /search?q=<texto>`: resultados de búsqueda.
pub(crate) async fn search(
    State(state): State<WebState>,
    Query(q): Query<SearchQuery>,
    folders: FolderFilter,
    Extension(user): Extension<User>,
) -> Response {
    let term = q.q.trim();
    let tracks = if term.is_empty() {
        Vec::new()
    } else {
        match state
            .db
            .search_media_in(term, 200, folders.scope.as_deref())
            .await
        {
            Ok(s) => track_rows(&state, &user, s).await,
            Err(_) => return internal(),
        }
    };
    render(SearchPage {
        page: page(&user, "Búsqueda"),
        folders,
        query: q.q,
        tracks,
    })
}

/// `GET /starred`: pistas con estrella del usuario.
pub(crate) async fn starred(
    State(state): State<WebState>,
    folders: FolderFilter,
    Extension(user): Extension<User>,
) -> Response {
    let songs = match state
        .db
        .starred_songs(&user.username, folders.scope.as_deref())
        .await
    {
        Ok(s) => s,
        Err(_) => return internal(),
    };
    let tracks = track_rows(&state, &user, songs).await;
    render(StarredPage {
        page: page(&user, "Favoritas"),
        folders,
        tracks,
    })
}

/// Query de ajustes: `?scan=started` recién disparado un escaneo.
#[derive(serde::Deserialize)]
pub(crate) struct SettingsQuery {
    pub scan: Option<String>,
}

/// `GET /settings`: usuario + estado del último escaneo.
pub(crate) async fn settings(
    State(state): State<WebState>,
    Query(query): Query<SettingsQuery>,
    Extension(user): Extension<User>,
) -> Response {
    let scan = if query.scan.as_deref() == Some("started") {
        // El escaneo arranca en background y puede no figurar todavía en la
        // DB: se muestra en curso y el primer refresco trae el estado real.
        ScanStatus {
            running: true,
            ..ScanStatus::default()
        }
    } else {
        match state.db.scan_status().await {
            Ok(s) => s,
            Err(_) => return internal(),
        }
    };
    let songs = match state.db.media_file_count().await {
        Ok(n) => n,
        Err(_) => return internal(),
    };
    render(SettingsPage {
        page: page(&user, "Ajustes"),
        scan,
        songs,
    })
}

/// `POST /settings/scan`: dispara un escaneo (ruta de administración).
pub(crate) async fn settings_scan(State(state): State<WebState>) -> Response {
    state.library.start_scan();
    axum::response::Redirect::to("/settings?scan=started").into_response()
}

/// Convierte `MediaFile`s en filas con star/rating del usuario.
pub(crate) async fn track_rows(
    state: &WebState,
    user: &User,
    songs: Vec<MediaFile>,
) -> Vec<TrackRow> {
    let starred = state.db.starred_paths(&user.username).await.ok();
    let ratings = state.db.ratings(&user.username).await.ok();
    songs
        .iter()
        .map(|file| {
            let starred = starred
                .as_ref()
                .is_some_and(|paths| paths.iter().any(|p| p == &file.path));
            let rating = ratings
                .as_ref()
                .and_then(|rs| rs.iter().find(|(p, _)| p == &file.path).map(|(_, r)| *r))
                .unwrap_or(0);
            TrackRow::from_media(file, starred, rating)
        })
        .collect()
}

/// Construye el contexto de página.
pub(crate) fn page(user: &User, title: &str) -> Page {
    Page {
        user: NavUser {
            username: user.username.clone(),
            admin: user.admin,
        },
        title: title.into(),
    }
}

/// 500 genérico (error de DB o de render).
pub(crate) fn internal() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "error interno").into_response()
}

/// 404.
pub(crate) fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "no encontrado").into_response()
}
