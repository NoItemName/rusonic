//! Tests HTTP de los handlers de las páginas web: usan el router real
//! con `axum::body::Body` y `http::Request` directo (sin servidor real).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use rusonic_core::MediaFile;
use rusonic_web::{router, WebState};
use tower::ServiceExt;

async fn state_with_user() -> WebState {
    let db = rusonic_db::Db::open_in_memory().await.unwrap();
    db.create_user("ana", "secreto", None, false).await.unwrap();
    db.sync_folders(&["/m".into()]).await.unwrap();
    db.set_user_folders("ana", &[rusonic_db::folder_id("/m")])
        .await
        .unwrap();
    WebState::new(db)
}

/// Router completo de prueba (handlers + auth de sesión).
fn app(state: WebState) -> axum::Router {
    router(state)
}

/// Login y devuelve la cookie de sesión.
async fn cookie(state: &WebState) -> String {
    let res = app(state.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("username=ana&password=secreto"))
                .unwrap(),
        )
        .await
        .unwrap();
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    cookie
        .split(';')
        .next()
        .unwrap()
        .trim()
        .trim_start_matches("rusonic_sess=")
        .to_string()
}

async fn body_of(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Inserta 2 pistas (mismo álbum) + usuario con estrella/rating.
async fn seeded() -> (WebState, String) {
    let st = state_with_user().await;
    let files = [
        MediaFile {
            path: "/m/Queen/Jazz/01 t.mp3".into(),
            title: "T1".into(),
            artist: Some("Queen".into()),
            album: Some("Jazz".into()),
            album_artist: None,
            track: Some(1),
            disc: Some(1),
            year: Some(1975),
            genre: Some("Rock".into()),
            duration_ms: Some(3000),
            size: 10,
            mtime: 1,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        },
        MediaFile {
            path: "/m/Queen/Jazz/02 u.mp3".into(),
            title: "T2".into(),
            artist: Some("Queen".into()),
            album: Some("Jazz".into()),
            album_artist: None,
            track: Some(2),
            disc: Some(1),
            year: Some(1975),
            genre: Some("Rock".into()),
            duration_ms: Some(2000),
            size: 10,
            mtime: 1,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        },
    ];
    st.db.upsert_media_files(&files).await.unwrap();
    st.db
        .set_starred("ana", "/m/Queen/Jazz/01 t.mp3")
        .await
        .unwrap();
    st.db
        .set_rating("ana", "/m/Queen/Jazz/01 t.mp3", Some(5))
        .await
        .unwrap();
    (st.clone(), cookie(&st).await)
}

/// GET autenticado sobre el router completo.
async fn get(uri: &str, st: &WebState, c: &str) -> Response {
    app(st.clone())
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("cookie", format!("rusonic_sess={c}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// POST autenticado con body de form.
async fn post(uri: &str, st: &WebState, c: &str, body: &str) -> Response {
    app(st.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("cookie", format!("rusonic_sess={c}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn index_redirects_to_artists() {
    let (st, c) = seeded().await;
    let res = get("/", &st, &c).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/artists");
}

#[tokio::test]
async fn artists_page_lists_artist() {
    let (st, c) = seeded().await;
    let res = get("/artists", &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("Queen"), "got: {body}");
    assert!(body.contains("ana"));
}

#[tokio::test]
async fn artist_page_lists_albums() {
    let (st, c) = seeded().await;
    let res = get("/artist/Queen", &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("Jazz"), "got: {body}");
}

#[tokio::test]
async fn album_page_lists_tracks() {
    let (st, c) = seeded().await;
    let res = get("/album/Queen/Jazz", &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("T1"), "got: {body}");
    assert!(body.contains("T2"));
    // La estrella de T1 se muestra marcada.
    assert!(body.contains("star on"), "got: {body}");
}

#[tokio::test]
async fn search_finds_tracks() {
    let (st, c) = seeded().await;
    let res = get("/search?q=Queen", &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("T1"), "got: {body}");
}

#[tokio::test]
async fn search_empty_query_is_ok() {
    let (st, c) = seeded().await;
    let res = get("/search", &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn starred_page_shows_starred() {
    let (st, c) = seeded().await;
    let res = get("/starred", &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("T1"), "got: {body}");
    assert!(!body.contains("T2"));
}

#[tokio::test]
async fn playlists_page_and_create_and_delete() {
    let (st, c) = seeded().await;
    // Crear.
    let res = post("/playlists", &st, &c, "name=Mix").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let location = res.headers()["location"].to_str().unwrap().to_string();
    assert!(location.starts_with("/playlist/"), "got: {location}");
    let id = location.trim_start_matches("/playlist/");

    // Listar: la playlist aparece.
    let res = get("/playlists", &st, &c).await;
    let body = body_of(res).await;
    assert!(body.contains("Mix"), "got: {body}");

    // Detalle.
    let res = get(&format!("/playlist/{id}"), &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("Mix"), "got: {body}");

    // Borrar (solo dueño).
    let res = post(&format!("/playlist/{id}/delete"), &st, &c, "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let res = get(&format!("/playlist/{id}"), &st, &c).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn playlist_of_other_user_is_404() {
    let (st, c) = seeded().await;
    // Otro usuario crea una playlist privada.
    st.db.create_user("bob", "otro", None, false).await.unwrap();
    let id = st.db.create_playlist("Privada", "bob", &[]).await.unwrap();
    let res = get(&format!("/playlist/{id}"), &st, &c).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn settings_page_shows_scan_and_songs() {
    let (st, c) = seeded().await;
    let res = get("/settings", &st, &c).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("2"), "got: {body}"); // 2 pistas
    assert!(body.contains("Ajustes"), "got: {body}");
}

#[tokio::test]
async fn track_toggle_star_and_rate() {
    let (st, c) = seeded().await;
    // Quitar estrella de T1 (ya está).
    let res = post("/track/star", &st, &c, "path=/m/Queen/Jazz/01%20t.mp3").await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(
        body.contains("data-path=\"/m/Queen/Jazz/01 t.mp3\""),
        "got: {body}"
    );
    // Ya no está en starred.
    let res = get("/starred", &st, &c).await;
    let body = body_of(res).await;
    assert!(!body.contains("T1"), "got: {body}");

    // Rating de T2.
    let res = post(
        "/track/rate",
        &st,
        &c,
        "path=/m/Queen/Jazz/02%20u.mp3&rating=4",
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains("data-rating=\"4\""), "got: {body}");
}

#[tokio::test]
async fn track_toggle_unknown_track_is_404() {
    let (st, c) = seeded().await;
    let res = post("/track/star", &st, &c, "path=/no/existe.mp3").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rate_out_of_range_is_500() {
    let (st, c) = seeded().await;
    let res = post(
        "/track/rate",
        &st,
        &c,
        "path=/m/Queen/Jazz/01%20t.mp3&rating=9",
    )
    .await;
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
}
