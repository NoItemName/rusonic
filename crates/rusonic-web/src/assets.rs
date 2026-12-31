//! Assets externos de la UI: la hoja de estilos de la shell, cacheable.

use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

const APP_CSS: &str = include_str!("../assets/app.css");

/// `GET /assets/app.css`: los estilos de la shell (antes inline en base.html).
/// Cacheable con revalidación por ETag; al vencer el max-age el navegador la
/// confirma y si no cambió sigue usando su copia.
pub(crate) async fn app_css(headers: HeaderMap) -> Response {
    let etag = format!("\"{:016x}\"", crate::fnv1a(APP_CSS.as_bytes()));
    let cache = [
        (CACHE_CONTROL, "public, max-age=3600"),
        (ETAG, etag.as_str()),
    ];
    if crate::cover::is_cached(&headers, &etag) {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    let content = [(CONTENT_TYPE, "text/css")];
    (StatusCode::OK, cache, content, APP_CSS).into_response()
}
