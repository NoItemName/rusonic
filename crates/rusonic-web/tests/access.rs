//! Integración del acceso por carpetas en la UI web: un usuario común solo
//! ve y reproduce sus raíces asignadas; sin asignaciones no ve nada; el admin
//! no se filtra.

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

struct Covers(Mutex<usize>);

impl Library for Covers {
    fn start_scan(&self) {}

    fn cover<'a>(&'a self, _track: &'a Path, _size: Option<u32>) -> CoverFuture<'a> {
        *self.0.lock().unwrap() += 1;
        Box::pin(async { Cover::from_bytes(b"\x89PNG\r\n\x1a\nimg".to_vec()) })
    }
}

struct Fixture {
    app: Router,
    db: Db,
    path_a: String,
    path_b: String,
    covers: Arc<Covers>,
}

fn track(root: &str, path: &str, title: &str, artist: &str) -> MediaFile {
    MediaFile {
        path: path.into(),
        title: title.into(),
        artist: Some(artist.into()),
        album: Some("Jazz".into()),
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: Some(1000),
        size: 1,
        mtime: 1,
        format: "mp3".into(),
        root: root.into(),
        physical_path: None,
        start_ms: None,
    }
}

async fn fixture(name: &str) -> Fixture {
    let base =
        std::env::temp_dir().join(format!("rusonic-web-access-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (dir_a, dir_b): (PathBuf, PathBuf) = (base.join("a"), base.join("b"));
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let file_a = dir_a.join("1.mp3");
    let file_b = dir_b.join("2.mp3");
    std::fs::write(&file_a, b"audio-a").unwrap();
    std::fs::write(&file_b, b"audio-b").unwrap();
    let root_a = dir_a.to_string_lossy().into_owned();
    let root_b = dir_b.to_string_lossy().into_owned();
    let path_a = file_a.to_string_lossy().into_owned();
    let path_b = file_b.to_string_lossy().into_owned();

    let db = Db::open_in_memory().await.unwrap();
    for (username, admin) in [("root", true), ("ana", false), ("sin", false)] {
        db.create_user(username, "secreto", None, admin)
            .await
            .unwrap();
    }
    db.sync_folders(&[root_a.clone(), root_b.clone()])
        .await
        .unwrap();
    db.set_user_folders("ana", &[rusonic_db::folder_id(&root_a)])
        .await
        .unwrap();
    db.upsert_media_files(&[
        track(&root_a, &path_a, "Tema A", "Queen"),
        track(&root_b, &path_b, "Tema B", "Solo"),
    ])
    .await
    .unwrap();
    db.set_starred("ana", &path_a).await.unwrap();
    db.set_starred("ana", &path_b).await.unwrap();
    db.set_starred("sin", &path_a).await.unwrap();

    let covers = Arc::new(Covers(Mutex::new(0)));
    let app = router(WebState::new(db.clone()).with_library(covers.clone()));
    Fixture {
        app,
        db,
        path_a,
        path_b,
        covers,
    }
}

impl Fixture {
    async fn login(&self, username: &str) -> String {
        let res = self
            .app
            .clone()
            .oneshot(
                Request::post("/login")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("username={username}&password=secreto")))
                    .unwrap(),
            )
            .await
            .unwrap();
        res.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }

    async fn get(&self, cookie: &str, uri: &str) -> Response {
        self.app
            .clone()
            .oneshot(
                Request::get(uri)
                    .header("cookie", cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn page(&self, cookie: &str, uri: &str) -> String {
        let res = self.get(cookie, uri).await;
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        body(res).await
    }

    async fn post(&self, cookie: &str, uri: &str, form: &[(&str, &str)]) -> Response {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        self.app
            .clone()
            .oneshot(
                Request::post(uri)
                    .header("cookie", cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
    }
}

async fn body(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn query(uri: &str, path: &str) -> String {
    let q = form_urlencoded::Serializer::new(String::new())
        .append_pair("path", path)
        .finish();
    format!("{uri}?{q}")
}

#[tokio::test]
async fn non_admin_only_sees_streams_and_covers_assigned_roots() {
    let fx = fixture("assigned").await;
    let cookie = fx.login("ana").await;

    let artists = fx.page(&cookie, "/artists").await;
    assert!(artists.contains("Queen"), "{artists}");
    assert!(!artists.contains("Solo"), "{artists}");
    let album = fx.page(&cookie, "/album/Queen/Jazz").await;
    assert!(
        album.contains("Tema A") && !album.contains("Tema B"),
        "{album}"
    );
    let search = fx.page(&cookie, "/search?q=Tema").await;
    assert!(
        search.contains("Tema A") && !search.contains("Tema B"),
        "{search}"
    );
    let starred = fx.page(&cookie, "/starred").await;
    assert!(
        starred.contains("Tema A") && !starred.contains("Tema B"),
        "{starred}"
    );

    let res = fx.get(&cookie, &query("/stream", &fx.path_a)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body(res).await, "audio-a");
    let res = fx.get(&cookie, &query("/stream", &fx.path_b)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    let res = fx.get(&cookie, &query("/cover", &fx.path_a)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(*fx.covers.0.lock().unwrap(), 1);
    let res = fx.get(&cookie, &query("/cover", &fx.path_b)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(*fx.covers.0.lock().unwrap(), 1);

    // Un pedido sobre una pista ajena no cambia nada guardado.
    let res = fx
        .post(&cookie, "/track/star", &[("path", &fx.path_b)])
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = fx
        .post(
            &cookie,
            "/track/rate",
            &[("path", &fx.path_b), ("rating", "5")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(fx
        .db
        .starred_paths("ana")
        .await
        .unwrap()
        .contains(&fx.path_b));
    assert!(fx.db.ratings("ana").await.unwrap().is_empty());
}

#[tokio::test]
async fn default_closed_user_sees_nothing_and_cannot_use_visible_looking_paths() {
    let fx = fixture("closed").await;
    let cookie = fx.login("sin").await;

    for uri in ["/artists", "/search?q=Tema", "/starred"] {
        let page = fx.page(&cookie, uri).await;
        assert!(
            !page.contains("Queen") && !page.contains("Tema A"),
            "{uri}: {page}"
        );
        assert!(!page.contains("Tema B"), "{uri}: {page}");
    }

    let res = fx.get(&cookie, &query("/stream", &fx.path_a)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = fx.get(&cookie, &query("/cover", &fx.path_a)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(*fx.covers.0.lock().unwrap(), 0);

    let res = fx
        .post(&cookie, "/track/star", &[("path", &fx.path_a)])
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = fx
        .post(
            &cookie,
            "/track/rate",
            &[("path", &fx.path_a), ("rating", "5")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(fx
        .db
        .starred_paths("sin")
        .await
        .unwrap()
        .contains(&fx.path_a));
    assert!(fx.db.ratings("sin").await.unwrap().is_empty());

    // Playlist: las pistas no visibles se ocultan y no se pueden agregar.
    let id = fx
        .db
        .create_playlist("Mix", "sin", std::slice::from_ref(&fx.path_a))
        .await
        .unwrap();
    let page = fx.page(&cookie, &format!("/playlist/{id}")).await;
    assert!(!page.contains("Tema A"), "{page}");
    assert!(page.contains("ya no está en la biblioteca"), "{page}");
    let res = fx
        .post(
            &cookie,
            &format!("/playlist/{id}/tracks"),
            &[("path", &fx.path_a)],
        )
        .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let res = fx
        .post(
            &cookie,
            "/playlists/tracks",
            &[("name", "Nueva"), ("path", &fx.path_a)],
        )
        .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn admin_sees_and_streams_every_root_without_assignments() {
    let fx = fixture("admin").await;
    let cookie = fx.login("root").await;

    let search = fx.page(&cookie, "/search?q=Tema").await;
    assert!(
        search.contains("Tema A") && search.contains("Tema B"),
        "{search}"
    );
    let album = fx.page(&cookie, "/album/Queen/Jazz").await;
    assert!(album.contains("Tema A"), "{album}");
    let res = fx.get(&cookie, &query("/stream", &fx.path_b)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body(res).await, "audio-b");
    let res = fx.get(&cookie, &query("/cover", &fx.path_b)).await;
    assert_eq!(res.status(), StatusCode::OK);
}
