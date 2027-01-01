//! Cómo se llega a un endpoint: sufijo `.view`, POST con formulario y rutas
//! que no existen, con la web montada al lado como en el servidor.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Redirect;
use axum::routing::get;
use axum::Router;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use tower::ServiceExt;

const AUTH: &str = "apiKey=clave&v=1.16.1&c=t";

/// La API junto a una web que manda a `/login` todo lo que no conoce.
async fn app() -> Router {
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("admin", "pass", Some("clave"), true)
        .await
        .unwrap();
    let st = SubsonicState {
        scanner: Scanner::new(&db, &[std::env::temp_dir()]).unwrap(),
        transcoder: Transcoder::new(),
        db,
        lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
    };
    let web = Router::new()
        .route("/", get(|| async { "inicio" }))
        .route("/album.view", get(|| async { "web" }))
        .fallback(|| async { Redirect::to("/login") });
    Router::new().merge(router(st)).merge(web)
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, String) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn fetch(app: &Router, uri: &str) -> (StatusCode, String) {
    send(app, Request::get(uri).body(Body::empty()).unwrap()).await
}

fn form(uri: &str, body: impl Into<Body>) -> Request<Body> {
    let mime = "application/x-www-form-urlencoded; charset=UTF-8";
    let req = Request::post(uri).header("content-type", mime);
    req.body(body.into()).unwrap()
}

#[tokio::test]
async fn view_suffix_is_the_same_endpoint() {
    let app = app().await;
    for call in [
        "ping?",
        "getMusicFolders?f=json&",
        "getAlbum?id=no&",
        "getUser?username=admin&f=jsonp&callback=cb&",
        "stream?id=/no&",
        "noExiste?",
    ] {
        let (endpoint, query) = call.split_once('?').unwrap();
        for auth in [AUTH, "apiKey=mal&v=1.16.1&c=t", ""] {
            let plain = fetch(&app, &format!("/rest/{endpoint}?{query}{auth}")).await;
            let view = fetch(&app, &format!("/rest/{endpoint}.view?{query}{auth}")).await;
            assert_eq!(view, plain, "{call} {auth}");
            assert!(view.1.contains("subsonic-response"), "{call}: {}", view.1);
        }
    }
    // Sin query, y un solo sufijo.
    let (_, body) = fetch(&app, "/rest/ping.view").await;
    assert!(body.contains(r#"code="10""#), "{body}");
    let (status, _) = fetch(&app, &format!("/rest/ping.view.view?{AUTH}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unknown_endpoints_answer_a_subsonic_error() {
    let app = app().await;
    for path in ["/rest/getNada", "/rest/a/b/c", "/rest/", "/rest"] {
        let (status, body) = fetch(&app, &format!("{path}?{AUTH}")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(body.contains(r#"<error code="0""#), "{path}: {body}");
        let (status, body) = fetch(&app, &format!("{path}?{AUTH}&f=json")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert!(body.contains(r#""error":{"code":0,"#), "{path}: {body}");
        // Sin credenciales no se dice si existe.
        let (status, body) = fetch(&app, &format!("{path}?v=1.16.1&c=t&apiKey=mal")).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(body.contains(r#"code="44""#), "{path}: {body}");
    }
}

#[tokio::test]
async fn the_web_keeps_its_own_routes() {
    let app = app().await;
    let ok = |text: &str| (StatusCode::OK, text.to_owned());
    assert_eq!(fetch(&app, "/").await, ok("inicio"));
    assert_eq!(fetch(&app, "/album.view").await, ok("web"));
    for path in ["/otra", "/restaurar", "/x/rest/ping"] {
        let (status, _) = fetch(&app, path).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{path}");
    }
}

#[tokio::test]
async fn post_takes_the_parameters_from_the_form() {
    let app = app().await;
    for uri in ["/rest/createPlaylist", "/rest/createPlaylist.view"] {
        let body = format!("{AUTH}&f=json&name=Mi+lista+%26+m%C3%A1s");
        let (_, body) = send(&app, form(uri, body)).await;
        assert!(body.contains(r#""status":"ok""#), "{body}");
    }
    // Repartidos entre la query y el cuerpo, y con bytes que una URI no lleva.
    let uri = "/rest/createPlaylist?v=1.16.1&c=t";
    let (_, body) = send(&app, form(uri, "apiKey=clave&name=ñandú y más\n")).await;
    assert!(body.contains(r#"status="ok""#), "{body}");
    let (_, body) = fetch(&app, &format!("/rest/getPlaylists?{AUTH}")).await;
    let named = |name: &str| body.matches(&format!("name=\"{name}\"")).count();
    assert_eq!(named("Mi lista &amp; más"), 2, "{body}");
    assert_eq!(named("ñandú y más&#10;"), 1, "{body}");

    // La autenticación es la misma.
    let (_, body) = send(&app, form("/rest/ping", "apiKey=mal&v=1.16.1&c=t")).await;
    assert!(body.contains(r#"code="44""#), "{body}");
    // Un POST sin formulario usa solo la query.
    let req = Request::post(format!("/rest/ping?{AUTH}"));
    let (_, body) = send(&app, req.body(Body::from("apiKey=mal")).unwrap()).await;
    assert!(body.contains(r#"status="ok""#), "{body}");
}

#[tokio::test]
async fn a_form_that_does_not_fit_is_an_error_and_not_a_partial_request() {
    let app = app().await;
    // Uno supera el tope al leerlo; el otro, al codificarlo.
    for name in ["a".repeat(70_000), " ñ".repeat(20_000)] {
        let uri = format!("/rest/createPlaylist?{AUTH}&f=json");
        let (_, body) = send(&app, form(&uri, format!("name={name}"))).await;
        assert!(body.contains(r#""code":0"#), "{body}");
    }
    let (_, body) = fetch(&app, &format!("/rest/getPlaylists?{AUTH}")).await;
    assert!(!body.contains("name="), "{body}");
}
