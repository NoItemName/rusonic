//! Assets externos de la UI: la hoja de estilos de la shell y los scripts,
//! cacheables.

use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

const APP_CSS: &str = include_str!("../assets/app.css");
const LOGIN_CSS: &str = include_str!("../assets/login.css");
const ACCOUNT_CSS: &str = include_str!("../assets/account.css");
const NAV_JS: &str = include_str!("../assets/nav.js");
const PLAYER_JS: &str = include_str!("../assets/player.js");
const PLAYER_CORE_JS: &str = include_str!("../assets/player-core.js");
const ADD_DIALOG_JS: &str = include_str!("../assets/add_dialog.js");
const ACCOUNT_JS: &str = include_str!("../assets/account.js");

/// `GET /assets/app.css`: los estilos de la shell (antes inline en base.html).
/// Cacheable con revalidación por ETag; al vencer el max-age el navegador la
/// confirma y si no cambió sigue usando su copia.
pub(crate) async fn app_css(headers: HeaderMap) -> Response {
    cached_css(&headers, APP_CSS).await
}

/// `GET /assets/login.css`: los estilos de la página de login (antes inline
/// en login.html). Ruta pública: la página no requiere sesión.
pub(crate) async fn login_css(headers: HeaderMap) -> Response {
    cached_css(&headers, LOGIN_CSS).await
}

/// `GET /assets/account.css`: los estilos de cuenta/usuarios (antes inline en
/// account_style.html, account.html y users.html).
pub(crate) async fn account_css(headers: HeaderMap) -> Response {
    cached_css(&headers, ACCOUNT_CSS).await
}

/// `GET /assets/nav.js`: el wiring de navegación hx-boost (antes inline en
/// base.html). Mismo patrón de cacheo que app.css.
pub(crate) async fn nav_js(headers: HeaderMap) -> Response {
    cached_js(&headers, NAV_JS).await
}

/// `GET /assets/player.js`: el reproductor (antes inline en base.html). Se
/// sirve como module: importa ./player-core.js.
pub(crate) async fn player_js(headers: HeaderMap) -> Response {
    cached_js(&headers, PLAYER_JS).await
}

/// `GET /assets/player-core.js`: la lógica pura del reproductor que usa
/// player.js.
pub(crate) async fn player_core_js(headers: HeaderMap) -> Response {
    cached_js(&headers, PLAYER_CORE_JS).await
}

/// `GET /assets/add_dialog.js`: el wiring del diálogo "Agregar a playlist"
/// (antes inline en add_dialog.html). Usa showNotice/errorText de nav.js,
/// que se carga antes (classic + defer garantiza el orden).
pub(crate) async fn add_dialog_js(headers: HeaderMap) -> Response {
    cached_js(&headers, ADD_DIALOG_JS).await
}

/// `GET /assets/account.js`: borra la clave recién generada del DOM al salir
/// (antes inline en account.html).
pub(crate) async fn account_js(headers: HeaderMap) -> Response {
    cached_js(&headers, ACCOUNT_JS).await
}

/// Una hoja CSS con ETag/304 y Cache-Control. `body` viene de `include_str!`,
/// así que vive toda la ejecución del programa.
async fn cached_css(headers: &HeaderMap, body: &'static str) -> Response {
    let etag = format!("\"{:016x}\"", crate::fnv1a(body.as_bytes()));
    let cache = [
        (CACHE_CONTROL, "public, max-age=3600"),
        (ETAG, etag.as_str()),
    ];
    if crate::cover::is_cached(headers, &etag) {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    let content = [(CONTENT_TYPE, "text/css")];
    (StatusCode::OK, cache, content, body).into_response()
}

/// Un script JS con ETag/304 y Cache-Control, como app.css. `body` viene de
/// `include_str!`, así que vive toda la ejecución del programa.
async fn cached_js(headers: &HeaderMap, body: &'static str) -> Response {
    let etag = format!("\"{:016x}\"", crate::fnv1a(body.as_bytes()));
    let cache = [
        (CACHE_CONTROL, "public, max-age=3600"),
        (ETAG, etag.as_str()),
    ];
    if crate::cover::is_cached(headers, &etag) {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    let content = [(CONTENT_TYPE, "text/javascript")];
    (StatusCode::OK, cache, content, body).into_response()
}
