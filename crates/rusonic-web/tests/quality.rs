//! Integration tests de la calidad de audio: `GET /stream?quality=` y el
//! selector de Ajustes.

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

/// Biblioteca de prueba: la versión liviana de `x.flac` es `x.light`, si está.
struct Light;

impl Library for Light {
    fn start_scan(&self) {}

    fn light_audio<'a>(&'a self, track: &'a MediaFile) -> AudioFuture<'a> {
        let light = PathBuf::from(&track.path).with_extension("light");
        Box::pin(async move { tokio::fs::File::open(light).await.ok() })
    }
}

struct Ui {
    app: Router,
    cookie: String,
    dir: PathBuf,
}

impl Ui {
    async fn new(name: &str) -> Ui {
        let dir =
            std::env::temp_dir().join(format!("rusonic-quality-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("t.flac"), b"original-largo").unwrap();
        std::fs::write(dir.join("t.light"), b"liviano").unwrap();
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("ana", "secreto", None, false).await.unwrap();
        db.sync_folders(&["/m".into()]).await.unwrap();
        db.set_user_folders("ana", &[rusonic_db::folder_id("/m")])
            .await
            .unwrap();
        db.upsert_media_file(&MediaFile {
            path: dir.join("t.flac").display().to_string(),
            title: "Tema".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: None,
            size: 14,
            mtime: 1,
            format: "flac".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        })
        .await
        .unwrap();
        let app = router(WebState::new(db).with_library(Arc::new(Light)));
        let login = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=ana&password=secreto"))
            .unwrap();
        let res = app.clone().oneshot(login).await.unwrap();
        let cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
        Ui { app, cookie, dir }
    }

    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> Response {
        let mut req = Request::get(uri).header("cookie", &self.cookie);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let req = req.body(Body::empty()).unwrap();
        self.app.clone().oneshot(req).await.unwrap()
    }

    async fn stream(&self, quality: &str, headers: &[(&str, &str)]) -> Response {
        let uri = format!("/stream?path={}/t.flac{quality}", self.dir.display());
        self.get(&uri, headers).await
    }
}

async fn body(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX);
    String::from_utf8(bytes.await.unwrap().to_vec()).unwrap()
}

#[tokio::test]
async fn saver_serves_the_light_version_with_ranges() {
    let ui = Ui::new("saver").await;
    for (quality, mime, content) in [
        ("&quality=saver", "audio/ogg", "liviano"),
        ("&quality=otra", "audio/flac", "original-largo"),
        ("", "audio/flac", "original-largo"),
    ] {
        let res = ui.stream(quality, &[]).await;
        assert_eq!(res.status(), StatusCode::OK, "{quality}");
        assert_eq!(res.headers()["content-type"], mime, "{quality}");
        assert_eq!(body(res).await, content, "{quality}");
    }
    let res = ui
        .stream("&quality=saver", &[("range", "bytes=4-999")])
        .await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()["content-range"], "bytes 4-6/7");
    assert_eq!(res.headers()["content-length"], "3");
    assert_eq!(body(res).await, "ano");

    // Si no se puede convertir, el original.
    std::fs::remove_file(ui.dir.join("t.light")).unwrap();
    let res = ui.stream("&quality=saver", &[]).await;
    assert_eq!(res.headers()["content-type"], "audio/flac");
    assert_eq!(body(res).await, "original-largo");
}

#[tokio::test]
async fn browser_can_reuse_what_it_already_has() {
    let ui = Ui::new("etag").await;
    let res = ui.stream("", &[]).await;
    let etag = res.headers()["etag"].to_str().unwrap().to_owned();
    assert_eq!(res.headers()["cache-control"], "private, max-age=600");
    let light = ui.stream("&quality=saver", &[]).await;
    assert_ne!(light.headers()["etag"], etag.as_str());

    let res = ui.stream("", &[("if-none-match", &etag)]).await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    let range = ("range", "bytes=0-3");
    let res = ui.stream("", &[range, ("if-range", &etag)]).await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    // Tiene otra versión: un pedazo de esta no le sirve.
    let res = ui.stream("", &[range, ("if-range", "\"otra\"")]).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body(res).await, "original-largo");
}

#[tokio::test]
async fn settings_offer_the_three_qualities() {
    let ui = Ui::new("settings").await;
    let html = body(ui.get("/settings", &[]).await).await;
    assert!(html.contains(r#"<label for="quality">"#));
    for value in ["original", "saver", "auto"] {
        assert!(
            html.contains(&format!(r#"<option value="{value}""#)),
            "{value}"
        );
    }
}
