//! rusonic-web: UI HTML con askama + htmx. Depende: db, core.
//!
//! Fachada pública única: `router()`, con `WebState` y el puerto `Library`
//! (y sus `CoverFuture` y `AudioFuture`) que necesita en su firma.

mod access;
mod account;
mod assets;
mod auth;
mod cover;
mod folders;
mod handlers;
mod m3u;
mod pages;
mod playlist_edit;
mod playlist_handlers;
mod playlist_import;
mod session;
mod stream;
mod track_handlers;
mod users;
mod views;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use axum::routing::{get, post};
use axum::Router;
use rusonic_core::{Cover, MediaFile};
use rusonic_db::Db;

/// Puerto hacia la biblioteca de música: lo que la UI le pide al resto del
/// sistema sin depender de quién lo hace. Lo implementa el server.
pub trait Library: Send + Sync {
    /// Dispara un escaneo en background y vuelve enseguida. Si ya hay uno en
    /// curso no hace nada. El avance se lee de la DB.
    fn start_scan(&self);

    /// Carpetas de música, cada una como figura en `MediaFile::root`.
    fn folders(&self) -> Vec<String> {
        Vec::new()
    }

    /// Portada de una pista de la librería; None si no tiene. Con `size`
    /// alcanza con una copia de ese lado, en píxeles. No tiene que bloquear.
    fn cover<'a>(&'a self, _track: &'a Path, _size: Option<u32>) -> CoverFuture<'a> {
        Box::pin(std::future::ready(None))
    }

    /// Versión liviana de una pista para ahorrar datos: un archivo Ogg Opus
    /// completo. None si no la hay o si la original ya es liviana. La primera
    /// vez puede demorar lo que tarde en generarse.
    fn light_audio<'a>(&'a self, _track: &'a MediaFile) -> AudioFuture<'a> {
        Box::pin(std::future::ready(None))
    }
}

/// Respuesta de [`Library::cover`]: un `async fn` no permitiría `dyn Library`.
pub type CoverFuture<'a> = Pin<Box<dyn Future<Output = Option<Cover>> + Send + 'a>>;

/// Respuesta de [`Library::light_audio`].
pub type AudioFuture<'a> = Pin<Box<dyn Future<Output = Option<tokio::fs::File>> + Send + 'a>>;

/// Biblioteca nula: la UI funciona, pero no hay quién escanee ni portadas.
struct NoLibrary;

impl Library for NoLibrary {
    fn start_scan(&self) {}
}

/// Estado compartido de la UI web.
#[derive(Clone)]
pub struct WebState {
    pub db: Db,
    /// Sesiones web en memoria (token -> usuario).
    pub(crate) sessions: session::Sessions,
    pub(crate) library: Arc<dyn Library>,
}

impl WebState {
    /// Construye el estado con un store de sesiones nuevo y sin biblioteca
    /// conectada (ver [`WebState::with_library`]).
    pub fn new(db: Db) -> Self {
        Self {
            db,
            sessions: session::Sessions::new(),
            library: Arc::new(NoLibrary),
        }
    }

    /// Conecta la biblioteca que atiende las acciones de la UI.
    pub fn with_library(mut self, library: Arc<dyn Library>) -> Self {
        self.library = library;
        self
    }
}

/// Hash FNV-1a de 64 bits: no cambia entre reinicios ni versiones de Rust.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Router de la UI web: login público, el resto detrás de sesión.
pub fn router(state: WebState) -> Router {
    let public = Router::new()
        .route("/login", get(auth::login_form).post(auth::login))
        .route("/logout", post(auth::logout))
        // La página de login es pública: su CSS también se sirve sin sesión.
        .route("/assets/login.css", get(assets::login_css))
        // El logo se usa en la página de login (pública), va sin sesión.
        .route(
            "/assets/logo.svg",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        axum::http::HeaderValue::from_static("image/svg+xml"),
                    )],
                    include_str!("../assets/logo.svg"),
                )
            }),
        );

    // Solo para administradores.
    let admin = Router::new()
        .route("/settings/scan", post(handlers::settings_scan))
        .route("/settings/users", get(users::list).post(users::create))
        .route("/settings/users/password", post(users::reset_password))
        .route("/settings/users/role", post(users::set_role))
        .route("/settings/users/folders", post(users::set_folders))
        .route("/settings/users/delete", post(users::delete))
        .layer(axum::middleware::from_fn(auth::require_admin));

    let protected = Router::new()
        .route("/", get(handlers::index))
        .route("/artists", get(handlers::artists))
        .route("/artist/{name}", get(handlers::artist))
        .route("/album/{artist}/{album}", get(handlers::album))
        .route("/search", get(handlers::search))
        .route("/starred", get(handlers::starred))
        .route(
            "/playlists",
            get(playlist_handlers::playlists).post(playlist_handlers::playlist_create),
        )
        .route(
            "/playlists/import",
            get(playlist_import::import_form).post(playlist_import::import),
        )
        .route("/playlists/options", get(playlist_edit::options))
        .route("/playlists/tracks", post(playlist_edit::create_with_tracks))
        .route("/playlist/{id}", get(playlist_handlers::playlist))
        .route("/playlist/{id}/delete", post(playlist_edit::delete))
        .route("/playlist/{id}/edit", post(playlist_edit::edit))
        .route("/playlist/{id}/tracks", post(playlist_edit::add_tracks))
        .route(
            "/playlist/{id}/tracks/remove",
            post(playlist_edit::remove_track),
        )
        .route("/settings", get(handlers::settings))
        .route("/settings/account", get(account::show))
        .route("/settings/account/password", post(account::change_password))
        .route("/settings/account/key", post(account::create_key))
        .route("/settings/account/key/revoke", post(account::revoke_key))
        .route("/stream", get(stream::stream))
        .route("/cover", get(cover::cover))
        .route("/track/star", post(track_handlers::track_toggle_star))
        .route("/track/rate", post(track_handlers::track_rate))
        .route(
            "/assets/htmx.min.js",
            get(|| async {
                (
                    axum::http::StatusCode::OK,
                    [(
                        axum::http::header::CONTENT_TYPE,
                        axum::http::HeaderValue::from_static("text/javascript"),
                    )],
                    include_str!("../assets/htmx.min.js"),
                )
            }),
        )
        .route("/assets/account.css", get(assets::account_css))
        .route("/assets/add_dialog.js", get(assets::add_dialog_js))
        .route("/assets/account.js", get(assets::account_js))
        .route("/assets/app.css", get(assets::app_css))
        .route("/assets/nav.js", get(assets::nav_js))
        .route("/assets/player.js", get(assets::player_js))
        .route("/assets/player-core.js", get(assets::player_core_js))
        .merge(admin)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ));

    Router::new()
        .merge(public)
        .merge(protected)
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    #[tokio::test]
    async fn root_without_session_redirects_to_login() {
        let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/login");
    }

    #[tokio::test]
    async fn login_page_is_served_without_session() {
        let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
            .oneshot(
                Request::builder()
                    .uri("/login")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // GET /login sirve el formulario (ruta pública).
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("Iniciar sesión"));
    }

    #[tokio::test]
    async fn htmx_asset_is_served() {
        let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
            .oneshot(
                Request::builder()
                    .uri("/assets/htmx.min.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // También detrás de sesión: sin cookie -> redirect.
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn logo_is_served_without_session() {
        let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
            .oneshot(
                Request::builder()
                    .uri("/assets/logo.svg")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // Público: la página de login lo muestra sin sesión.
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).starts_with("<svg"));
    }
}
