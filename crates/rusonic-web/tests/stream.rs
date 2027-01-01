//! Integration tests de la entrega de audio (`GET /stream`): archivo
//! completo con Range, errores 400/404 y pistas virtuales de un cue.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_web::{router, AudioFuture, Library, WebState};
use tower::ServiceExt;

/// Biblioteca de prueba: la versión liviana de la pista es su `physical_path`
/// con extensión `.light` (solo pistas virtuales).
struct CueLight;

impl Library for CueLight {
    fn start_scan(&self) {}

    fn light_audio<'a>(&'a self, track: &'a MediaFile) -> AudioFuture<'a> {
        let light = track
            .physical_path
            .as_deref()
            .unwrap_or(&track.path)
            .to_string()
            + ".light";
        Box::pin(async move { tokio::fs::File::open(light).await.ok() })
    }
}

/// DB con una pista `t.mp3` (10 bytes) y sesión iniciada; si `virtual`,
/// en vez de eso una pista virtual `t.flac#02` cuyo físico existe.
async fn ui(name: &str, virtual_track: bool) -> (Router, String, PathBuf) {
    let prefix = if virtual_track {
        "rusonic-web-virtual"
    } else {
        "rusonic-web-stream"
    };
    let dir = std::env::temp_dir().join(format!("{prefix}-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("ana", "secreto", None, false).await.unwrap();
    db.sync_folders(&["/m".into()]).await.unwrap();
    db.set_user_folders("ana", &[rusonic_db::folder_id("/m")])
        .await
        .unwrap();
    let track = if virtual_track {
        std::fs::write(dir.join("t.flac"), b"album-entero").unwrap();
        MediaFile {
            path: dir.join("t.flac#02").to_string_lossy().into_owned(),
            title: "T".into(),
            artist: Some("A".into()),
            album: Some("Al".into()),
            album_artist: None,
            track: Some(2),
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(5000),
            size: 10,
            mtime: 0,
            format: "flac".into(),
            root: "/m".into(),
            physical_path: Some(dir.join("t.flac").to_string_lossy().into_owned()),
            start_ms: Some(5000),
        }
    } else {
        std::fs::write(dir.join("t.mp3"), b"audio-data").unwrap();
        MediaFile {
            path: dir.join("t.mp3").to_string_lossy().into_owned(),
            title: "T".into(),
            artist: Some("A".into()),
            album: Some("Al".into()),
            album_artist: None,
            track: Some(1),
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(1000),
            size: 10,
            mtime: 0,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        }
    };
    db.upsert_media_file(&track).await.unwrap();
    let state = WebState::new(db);
    let state = if virtual_track {
        state.with_library(Arc::new(CueLight))
    } else {
        state
    };
    let app = router(state);
    let login = Request::post("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("username=ana&password=secreto"))
        .unwrap();
    let res = app.clone().oneshot(login).await.unwrap();
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
    (app, cookie, dir)
}

fn uri_for(path: &std::path::Path) -> String {
    let q = form_urlencoded::Serializer::new(String::new())
        .append_pair("path", &path.to_string_lossy())
        .finish();
    format!("/stream?{q}")
}

async fn get(app: &Router, cookie: &str, uri: &str, range: Option<&str>) -> Response {
    let mut b = Request::get(uri).header("cookie", cookie);
    if let Some(r) = range {
        b = b.header("range", r);
    }
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn body_of(res: Response) -> Vec<u8> {
    axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn stream_serves_whole_file() {
    let (app, cookie, path) = ui("whole", false).await;
    let res = get(&app, &cookie, &uri_for(&path.join("t.mp3")), None).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "audio/mpeg");
    assert_eq!(res.headers()["accept-ranges"], "bytes");
    assert_eq!(body_of(res).await.as_slice(), b"audio-data");
}

#[tokio::test]
async fn stream_range_partial() {
    let (app, cookie, path) = ui("partial", false).await;
    let res = get(
        &app,
        &cookie,
        &uri_for(&path.join("t.mp3")),
        Some("bytes=2-5"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()["content-range"], "bytes 2-5/10");
    // "audio-data"[2..=5] == "dio-"
    assert_eq!(body_of(res).await.as_slice(), b"dio-");
}

#[tokio::test]
async fn stream_suffix_range() {
    let (app, cookie, path) = ui("suffix", false).await;
    let res = get(
        &app,
        &cookie,
        &uri_for(&path.join("t.mp3")),
        Some("bytes=-4"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()["content-range"], "bytes 6-9/10");
    assert_eq!(body_of(res).await.as_slice(), b"data");
}

#[tokio::test]
async fn stream_unsatisfiable_range_is_416() {
    let (app, cookie, path) = ui("unsat", false).await;
    let res = get(
        &app,
        &cookie,
        &uri_for(&path.join("t.mp3")),
        Some("bytes=99-200"),
    )
    .await;
    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(res.headers()["content-range"], "bytes */10");
}

#[tokio::test]
async fn stream_missing_path_is_400() {
    let (app, cookie, _) = ui("missing", false).await;
    let res = get(&app, &cookie, "/stream", None).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn stream_unknown_track_is_404() {
    let (app, cookie, _) = ui("unknown", false).await;
    let res = get(&app, &cookie, "/stream?path=/no/existe.mp3", None).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stream_missing_file_on_disk_is_404() {
    let (app, cookie, path) = ui("gone", false).await;
    std::fs::remove_file(path.join("t.mp3")).unwrap();
    let res = get(&app, &cookie, &uri_for(&path.join("t.mp3")), None).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stream_virtual_track_without_conversion_is_404() {
    let (app, cookie, dir) = ui("none", true).await;
    let res = get(&app, &cookie, &uri_for(&dir.join("t.flac#02")), None).await;
    // Nunca salen bytes crudos del físico (el álbum entero).
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn stream_virtual_track_serves_the_converted_piece() {
    let (app, cookie, dir) = ui("served", true).await;
    std::fs::write(dir.join("t.flac.light"), b"trozo-5s").unwrap();
    let res = get(&app, &cookie, &uri_for(&dir.join("t.flac#02")), None).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "audio/ogg");
    assert_eq!(body_of(res).await.as_slice(), b"trozo-5s");
}
