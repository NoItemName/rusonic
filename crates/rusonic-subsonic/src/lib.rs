//! rusonic-subsonic: API Subsonic (auth, handlers, XML/JSON).
//! Depende: db, core, transcode. Fachada pública única: `router()`.

mod access;
mod album_id;
mod annotations;
mod auth;
mod browse;
mod cover;
mod document;
mod gateway;
mod lrclib;
mod lyrics;
mod password;
mod playlists;
mod scan;
mod scrobble;
mod stars;
mod stream;
mod users;

use axum::middleware;
use axum::routing::{any_service, get};
use axum::Router;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_transcode::Transcoder;

pub use lrclib::{LrcTransport, LrclibClient, LrclibError, TransportFuture, TransportReply};

/// Estado compartido de la API Subsonic.
#[derive(Clone)]
pub struct SubsonicState {
    pub db: Db,
    pub transcoder: Transcoder,
    pub scanner: Scanner,
    /// Cliente LRCLIB para las letras que no están en disco ni en la
    /// caché; serializa y espacia sus pedidos (ver `lrclib`).
    pub lrclib: std::sync::Arc<LrclibClient>,
}

/// Router de la API Subsonic: todo lo que hay bajo `/rest`, exista o no.
pub fn router(state: SubsonicState) -> Router {
    let api = any_service(endpoints(state).into_service());
    // `gateway` tiene que correr antes de elegir el endpoint, porque cambia la
    // ruta: por eso la API es un servicio aparte, detrás de rutas comodín.
    Router::new()
        .route("/rest", api.clone())
        .route("/rest/", api.clone())
        .route("/rest/{*endpoint}", api)
        .route_layer(middleware::from_fn(gateway::gateway))
}

/// Los endpoints. Todos, y también los que no existen, pasan por el
/// middleware de autenticación (mismas reglas que el reference).
fn endpoints(state: SubsonicState) -> Router {
    Router::new()
        .route("/rest/ping", get(ping))
        .route("/rest/startScan", get(scan::start_scan))
        .route("/rest/getScanStatus", get(scan::get_scan_status))
        .route("/rest/getIndexes", get(browse::get_indexes))
        .route("/rest/getArtists", get(browse::get_artists))
        .route("/rest/getMusicDirectory", get(browse::get_music_directory))
        .route("/rest/getArtist", get(browse::get_artist))
        .route("/rest/getAlbum", get(browse::get_album))
        .route("/rest/getSong", get(browse::get_song))
        .route("/rest/getLyrics", get(lyrics::get_lyrics))
        .route(
            "/rest/getLyricsBySongId",
            get(lyrics::get_lyrics_by_song_id),
        )
        .route("/rest/search", get(browse::search))
        .route("/rest/search3", get(browse::search3))
        .route("/rest/getRandomSongs", get(browse::get_random_songs))
        .route("/rest/getMusicFolders", get(browse::get_music_folders))
        .route("/rest/getGenres", get(browse::get_genres))
        .route("/rest/getAlbumList2", get(browse::get_album_list2))
        .route("/rest/stream", get(stream::stream))
        .route("/rest/download", get(stream::download))
        .route("/rest/getCoverArt", get(cover::get_cover_art))
        .route("/rest/setRating", get(annotations::set_rating))
        .route("/rest/getRatings", get(annotations::get_ratings))
        .route("/rest/star", get(stars::star))
        .route("/rest/unstar", get(stars::unstar))
        .route("/rest/getStarred", get(stars::get_starred))
        .route("/rest/getStarred2", get(stars::get_starred2))
        .route("/rest/getUser", get(users::get_user))
        .route("/rest/getUsers", get(users::get_users))
        .route("/rest/getPlaylists", get(playlists::get_playlists))
        .route("/rest/getPlaylist", get(playlists::get_playlist))
        .route("/rest/createPlaylist", get(playlists::create_playlist))
        .route("/rest/updatePlaylist", get(playlists::update_playlist))
        .route("/rest/deletePlaylist", get(playlists::delete_playlist))
        .route("/rest/scrobble", get(scrobble::scrobble))
        .fallback(unknown_endpoint)
        .layer(middleware::from_fn_with_state(
            auth::Auth::new(state.db.clone()),
            auth::require_auth,
        ))
        .with_state(state)
}

/// Un endpoint que no existe. Va con HTTP 404 y no 200, como el resto de los
/// errores: es la señal con la que un cliente prueba una alternativa.
async fn unknown_endpoint() -> axum::response::Response {
    let mut response = auth::api_error(0, "Unknown endpoint.", None);
    *response.status_mut() = axum::http::StatusCode::NOT_FOUND;
    response
}

/// `GET /rest/ping`: mismo cuerpo que el reference — un envelope
/// Subsonic vacío con status ok (no texto plano "pong").
async fn ping() -> axum::response::Response {
    document::ok_empty()
}
