//! Portadas para la UI web: `GET /cover?path=<pista>&size=<px>`.

use axum::extract::{Extension, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusonic_core::User;

use crate::access::song_for;
use crate::WebState;

#[derive(serde::Deserialize)]
pub(crate) struct CoverQuery {
    path: String,
    /// Texto y no número: un valor inválido es como si no viniera.
    size: Option<String>,
}

/// `GET /cover?path=<pista>&size=<px>`: portada de una pista de la librería.
/// El path del request solo se usa para buscarla en la DB: nunca se lee tal
/// cual.
pub(crate) async fn cover(
    State(state): State<WebState>,
    Query(query): Query<CoverQuery>,
    Extension(user): Extension<User>,
    headers: HeaderMap,
) -> Response {
    let song = match song_for(&state, &user, &query.path).await {
        Ok(Some(song)) => song,
        Ok(None) => return (StatusCode::NOT_FOUND, "pista no encontrada").into_response(),
        Err(_) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, "error de base de datos").into_response()
        }
    };
    let size = query.size.and_then(|size| size.parse().ok());
    let size = size.filter(|size| *size > 0);
    // Pista virtual de un cue: el id `#NN` no existe en disco; la portada
    // (de la carpeta o embebida) sale del archivo físico.
    let source = song.physical_path.as_deref().unwrap_or(&song.path).as_ref();
    let Some(cover) = state.library.cover(source, size).await else {
        return (StatusCode::NOT_FOUND, "sin portada").into_response();
    };
    let etag = format!("\"{:016x}\"", crate::fnv1a(&cover.bytes));
    // Corto: si cambia la imagen en disco, la URL es la misma. Al vencer, el
    // navegador la confirma con el ETag.
    let cache = [
        (CACHE_CONTROL, "private, max-age=600"),
        (ETAG, etag.as_str()),
    ];
    if is_cached(&headers, &etag) {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    let content = [
        (CONTENT_TYPE, cover.mime),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (cache, content, cover.bytes).into_response()
}

/// ¿El navegador ya tiene esa versión? `If-None-Match` puede traer varias.
pub(crate) fn is_cached(headers: &HeaderMap, etag: &str) -> bool {
    let values = headers.get_all(IF_NONE_MATCH).iter();
    values
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|tag| tag.trim().trim_start_matches("W/"))
        .any(|tag| tag == etag || tag == "*")
}
