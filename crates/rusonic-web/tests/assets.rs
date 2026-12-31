//! Integration tests de los assets externos: `/assets/app.css` y los scripts.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use rusonic_db::Db;
use rusonic_web::{router, WebState};
use tower::ServiceExt;

/// UI con el usuario "ana" logueado.
struct Ui {
    app: axum::Router,
    cookie: String,
}

impl Ui {
    async fn new() -> Ui {
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("ana", "secreto", None, false).await.unwrap();
        let app = router(WebState::new(db));
        let login = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=ana&password=secreto"))
            .unwrap();
        let res = app.clone().oneshot(login).await.unwrap();
        let cookie = res.headers()["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_string();
        Ui { app, cookie }
    }

    async fn send(&self, req: axum::http::request::Builder) -> Response {
        let req = req
            .header("cookie", &self.cookie)
            .body(Body::empty())
            .unwrap();
        self.app.clone().oneshot(req).await.unwrap()
    }
}

#[tokio::test]
async fn app_css_is_served_with_session() {
    let ui = Ui::new().await;
    let res = ui.send(Request::get("/assets/app.css")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/css");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "public, max-age=3600");
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let css = String::from_utf8(body.to_vec()).unwrap();
    assert!(!css.is_empty());
    // Algo distintivo del CSS de la shell (incluye el de shuffle/repeat).
    assert!(css.contains(".player"));
    assert!(css.contains(".repeat-one"));
    assert!(css.contains("button[data-mode="));
}

#[tokio::test]
async fn app_css_without_session_redirects_to_login() {
    let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
        .oneshot(
            Request::builder()
                .uri("/assets/app.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/login");
}

#[tokio::test]
async fn app_css_honors_if_none_match() {
    let ui = Ui::new().await;
    let res = ui.send(Request::get("/assets/app.css")).await;
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(etag.starts_with('"') && etag.ends_with('"'), "etag: {etag}");

    let req = Request::get("/assets/app.css").header(header::IF_NONE_MATCH, &etag);
    let res = ui.send(req).await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(res.headers()[header::ETAG], etag);
}

/// Un script JS se sirve con 200, content-type y cache-control correctos y
/// un fragmento distintivo de su código; sin sesión redirige a /login; y
/// If-None-Match con su ETag devuelve 304.
async fn js_asset(uri: &str, distinctive: &str) {
    let ui = Ui::new().await;

    // Con sesión: 200 + headers + cuerpo distintivo.
    let res = ui.send(Request::get(uri)).await;
    assert_eq!(res.status(), StatusCode::OK, "{uri}");
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/javascript");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "public, max-age=3600");
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let js = String::from_utf8(body.to_vec()).unwrap();
    assert!(!js.is_empty());
    assert!(js.contains(distinctive), "falta {distinctive:?} en {uri}");

    // Sin sesión: redirect a /login, como el resto de las rutas protegidas.
    let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER, "{uri}");
    assert_eq!(res.headers()["location"], "/login");

    // Revalidación: el ETag que ya tenemos -> 304.
    let req = Request::get(uri).header(header::IF_NONE_MATCH, &etag);
    let res = ui.send(req).await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED, "{uri}");
    assert_eq!(res.headers()[header::ETAG], etag);
}

#[tokio::test]
async fn nav_js_is_served() {
    js_asset("/assets/nav.js", "htmx:beforeSwap").await;
}

#[tokio::test]
async fn player_js_is_served() {
    js_asset("/assets/player.js", "function setShuffle(").await;
}

#[tokio::test]
async fn player_core_js_is_served() {
    js_asset("/assets/player-core.js", "export function shuffleArray").await;
}

#[tokio::test]
async fn add_dialog_js_is_served() {
    js_asset("/assets/add_dialog.js", "function showToast(").await;
}

#[tokio::test]
async fn account_js_is_served() {
    js_asset("/assets/account.js", "addEventListener('pagehide'").await;
}

#[tokio::test]
async fn account_css_is_served() {
    let ui = Ui::new().await;
    let res = ui.send(Request::get("/assets/account.css")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/css");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "public, max-age=3600");
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let css = String::from_utf8(body.to_vec()).unwrap();
    assert!(css.contains(".app-key"));
    assert!(css.contains(".users"));

    // Sin sesión: redirect a /login, como el resto de las rutas protegidas.
    let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
        .oneshot(
            Request::builder()
                .uri("/assets/account.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/login");

    // Revalidación: el ETag que ya tenemos -> 304.
    let req = Request::get("/assets/account.css").header(header::IF_NONE_MATCH, &etag);
    let res = ui.send(req).await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(res.headers()[header::ETAG], etag);
}

#[tokio::test]
async fn login_css_is_public() {
    // La página de login no requiere sesión: su CSS tampoco.
    let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
        .oneshot(
            Request::builder()
                .uri("/assets/login.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/css");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "public, max-age=3600");
    let etag = res
        .headers()
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let css = String::from_utf8(body.to_vec()).unwrap();
    assert!(css.contains(".login-wrap"));

    // Revalidación: el ETag que ya tenemos -> 304.
    let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
        .oneshot(
            Request::builder()
                .uri("/assets/login.css")
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(res.headers()[header::ETAG], etag);
}
