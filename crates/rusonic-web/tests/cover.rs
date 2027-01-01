//! Integration tests de las portadas: `GET /cover` y su uso en las páginas.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use rusonic_core::{Cover, MediaFile};
use rusonic_db::Db;
use rusonic_web::{router, CoverFuture, Library, WebState};
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimagen";

/// Biblioteca de prueba: solo "/m/Rock & Pop/1.mp3" tiene portada. Anota qué
/// pistas le piden y de qué tamaño, que también va en la imagen.
#[derive(Default)]
struct Covers(Mutex<Vec<(PathBuf, Option<u32>)>>);

impl Library for Covers {
    fn start_scan(&self) {}

    fn cover<'a>(&'a self, track: &'a Path, size: Option<u32>) -> CoverFuture<'a> {
        Box::pin(async move {
            self.0.lock().unwrap().push((track.to_owned(), size));
            let suffix = size.map_or(String::new(), |size| size.to_string());
            track
                .ends_with("Rock & Pop/1.mp3")
                .then(|| Cover::from_bytes([PNG, suffix.as_bytes()].concat()))?
        })
    }
}

struct Ui {
    app: Router,
    library: Arc<Covers>,
    cookie: String,
}

fn track(path: &str, album: &str) -> MediaFile {
    MediaFile {
        path: path.into(),
        title: "Tema".into(),
        artist: Some("Queen".into()),
        album: Some(album.into()),
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: None,
        size: 10,
        mtime: 1,
        format: "mp3".into(),
        root: "/m".into(),
        physical_path: None,
        start_ms: None,
    }
}

impl Ui {
    async fn new() -> Ui {
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("ana", "secreto", None, false).await.unwrap();
        db.sync_folders(&["/m".into()]).await.unwrap();
        db.set_user_folders("ana", &[rusonic_db::folder_id("/m")])
            .await
            .unwrap();
        db.upsert_media_files(&[
            track("/m/Rock & Pop/2.mp3", "Rock & Pop"),
            track("/m/Rock & Pop/1.mp3", "Rock & Pop"),
        ])
        .await
        .unwrap();
        let library = Arc::new(Covers::default());
        let mut ui = Ui {
            app: router(WebState::new(db).with_library(library.clone())),
            library,
            cookie: String::new(),
        };
        ui.login().await;
        ui
    }

    async fn login(&mut self) {
        let login = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=ana&password=secreto"))
            .unwrap();
        let res = self.app.clone().oneshot(login).await.unwrap();
        self.cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
    }

    async fn get(&self, uri: &str) -> Response {
        self.get_unless(uri, "").await
    }

    /// GET que avisa qué versión ya tiene (`If-None-Match`).
    async fn get_unless(&self, uri: &str, etag: &str) -> Response {
        let req = Request::get(uri)
            .header("cookie", &self.cookie)
            .header("if-none-match", etag)
            .body(Body::empty())
            .unwrap();
        self.app.clone().oneshot(req).await.unwrap()
    }

    fn asked(&self) -> Vec<(PathBuf, Option<u32>)> {
        self.library.0.lock().unwrap().clone()
    }
}

async fn body(res: Response) -> Vec<u8> {
    axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

const COVER: &str = "/cover?path=/m/Rock%20%26%20Pop/1.mp3";

#[tokio::test]
async fn cover_is_served_with_its_type_and_private_cache() {
    let res = Ui::new().await.get(COVER).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let cache = res.headers()["cache-control"].to_str().unwrap();
    assert!(cache.starts_with("private, max-age="), "{cache}");
    assert_eq!(body(res).await, PNG);
}

#[tokio::test]
async fn the_size_reaches_the_library_only_if_it_is_valid() {
    let ui = Ui::new().await;
    for (size, asked) in [
        ("320", Some(320)),
        ("0", None),
        ("-5", None),
        ("abc", None),
        ("99999999999", None),
        ("", None),
    ] {
        let res = ui.get(&format!("{COVER}&size={size}")).await;
        assert_eq!(res.status(), StatusCode::OK, "{size}");
        assert_eq!(ui.asked().last().unwrap().1, asked, "{size}");
    }
}

#[tokio::test]
async fn an_unchanged_cover_is_not_sent_again() {
    let ui = Ui::new().await;
    let res = ui.get(COVER).await;
    let etag = res.headers()["etag"].to_str().unwrap().to_owned();
    assert!(etag.starts_with('"') && etag.ends_with('"'), "{etag}");

    for known in [etag.clone(), format!("\"otra\", W/{etag}"), "*".into()] {
        let res = ui.get_unless(COVER, &known).await;
        assert_eq!(res.status(), StatusCode::NOT_MODIFIED, "{known}");
        assert_eq!(res.headers()["etag"], etag.as_str());
        assert!(res.headers().contains_key("cache-control"));
        assert!(body(res).await.is_empty());
    }
    // El ETag es del contenido: otra imagen se manda entera.
    let res = ui.get_unless(&format!("{COVER}&size=320"), &etag).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_ne!(res.headers()["etag"], etag.as_str());
}

#[tokio::test]
async fn only_library_tracks_reach_the_disk() {
    let ui = Ui::new().await;
    for (uri, status) in [
        ("/cover", StatusCode::BAD_REQUEST),
        ("/cover?path=", StatusCode::NOT_FOUND),
        ("/cover?path=/etc/passwd", StatusCode::NOT_FOUND),
        ("/cover?path=/m/Jazz/../Jazz/1.mp3", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(ui.get(uri).await.status(), status, "{uri}");
    }
    assert!(ui.asked().is_empty());
}

#[tokio::test]
async fn cover_needs_a_session() {
    let mut ui = Ui::new().await;
    ui.cookie.clear();
    let res = ui.get(COVER).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/login");
    assert!(ui.asked().is_empty());
}

#[tokio::test]
async fn missing_cover_is_404() {
    let mut ui = Ui::new().await;
    let res = ui.get("/cover?path=/m/Rock%20%26%20Pop/2.mp3").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Sin biblioteca conectada no hay portadas.
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("ana", "secreto", None, false).await.unwrap();
    db.upsert_media_files(&[track("/m/a.mp3", "A")])
        .await
        .unwrap();
    ui.app = router(WebState::new(db));
    ui.login().await;
    let res = ui.get("/cover?path=/m/a.mp3").await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pages_show_the_cover_of_the_first_track() {
    let ui = Ui::new().await;
    let path = "path=/m/Rock%20%26%20Pop/1.mp3";
    let source = |size: u32| format!("/cover?size={size}&amp;{path} {size}w");
    let srcset = format!(
        "srcset=\"{}, {}, {}\"",
        source(160),
        source(256),
        source(512)
    );
    for uri in ["/artist/Queen", "/album/Queen/Rock%20%26%20Pop"] {
        let html = String::from_utf8(body(ui.get(uri).await).await).unwrap();
        assert_eq!(html.matches(&srcset).count(), 1, "{uri}: {html}");
        let src = format!("src=\"/cover?size=256&amp;{path}\"");
        assert_eq!(html.matches(&src).count(), 1, "{uri}: {html}");
    }
    // Un álbum que no existe muestra solo el marcador.
    let html = String::from_utf8(body(ui.get("/album/Queen/Nada").await).await).unwrap();
    assert!(html.contains("<span class=\"cover\"></span>"), "{html}");
}
