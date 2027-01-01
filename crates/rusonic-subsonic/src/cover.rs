//! Handler de getCoverArt.
//!
//! `id` puede ser un path de pista o un id de álbum. Dónde está la portada lo
//! sabe el scanner.

use axum::extract::{RawQuery, State};
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use axum::Extension;
use rusonic_core::{Cover, User};

use crate::access::{allowed, scope_for};
use crate::SubsonicState;

/// `GET /rest/getCoverArt?id=<path|album>&size=<px>`: entrega la imagen; con
/// `size`, una copia reducida (ver `Scanner::cover`).
pub async fn get_cover_art(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = crate::browse::params(query.as_deref());
    let Some(id) = crate::browse::param(&params, "id") else {
        return crate::auth::api_error(10, "Required parameter is missing.", None);
    };
    // Un tamaño inválido es como si no viniera.
    let size = crate::browse::param(&params, "size").and_then(|size| size.parse().ok());
    let size = size.filter(|size| *size > 0);
    let Some(cover) = find_cover(&state, &user, id, size).await else {
        return crate::auth::api_error(70, "The requested data was not found.", None);
    };

    Response::builder()
        .header(CONTENT_TYPE, cover.mime)
        .header("Content-Length", cover.bytes.len())
        .body(axum::body::Body::from(cover.bytes))
        .unwrap_or_else(|_| crate::auth::api_error(0, "A generic error.", None))
}

/// Pista de la que sale la portada `id`: la de ese path o, si es un álbum, la
/// misma que anuncian sus `coverArt` (la de menor path).
///
/// Devuelve el path del ARCHIVO FÍSICO: en pistas virtuales de un cue el id
/// (`<físico>#NN`) no existe en disco, y tanto la portada de la carpeta como
/// la embebida se leen del físico.
async fn find_track(state: &SubsonicState, user: &User, id: &str) -> Option<String> {
    let scope = scope_for(state, user).await.ok()?;
    let disk = |song: &rusonic_core::MediaFile| {
        song.physical_path
            .as_deref()
            .unwrap_or(&song.path)
            .to_string()
    };
    let Some((artist, name)) = crate::album_id::decode(id) else {
        let song = state.db.song_by_path(id).await.ok()??;
        return allowed(&song.root, scope.as_deref()).then(|| disk(&song));
    };
    let songs = state
        .db
        .album_tracks(&artist, &name, scope.as_deref())
        .await
        .ok()?;
    songs.into_iter().map(|song| disk(&song)).min()
}

async fn find_cover(
    state: &SubsonicState,
    user: &User,
    id: &str,
    size: Option<u32>,
) -> Option<Cover> {
    let track = find_track(state, user, id).await?;
    state.scanner.cover(track.as_ref(), size).await
}
