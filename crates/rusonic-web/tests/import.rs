//! Tests del import de playlists .m3u/.m3u8 desde la web UI.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_web::{router, WebState};
use tower::ServiceExt;

const ONE: &str = "/m/1.mp3";
const TWO: &str = "/m/2.mp3";
const ODD: &str = "/m/l'été & \"co\" 100%+.mp3";
const GONE: &str = "/m/gone.mp3";

struct Ui {
    app: Router,
    db: Db,
    cookie: String,
}

impl Ui {
    async fn new() -> Ui {
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("ana", "secreto", None, false).await.unwrap();
        db.sync_folders(&["/m".into()]).await.unwrap();
        db.set_user_folders("ana", &[rusonic_db::folder_id("/m")])
            .await
            .unwrap();
        let songs = [ONE, TWO, ODD].map(|path| MediaFile {
            path: path.into(),
            title: format!("Tema <{path}>"),
            artist: Some("Queen".into()),
            album: Some("Jazz".into()),
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(3000),
            size: 10,
            mtime: 1,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        });
        db.upsert_media_files(&songs).await.unwrap();
        let mut ui = Ui {
            app: router(WebState::new(db.clone())),
            db,
            cookie: String::new(),
        };
        let login = [("username", "ana"), ("password", "secreto")];
        let res = ui.post_form("/login", &login).await;
        ui.cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
        ui
    }

    async fn post_form(&self, uri: &str, fields: &[(&str, &str)]) -> Response {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let request = Request::post(uri)
            .header("cookie", &self.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    /// Sube `data` como el campo de archivo `file` con `filename`.
    async fn upload(&self, filename: &str, data: &[u8]) -> Response {
        const BOUNDARY: &str = "----rusonic-test";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        let request = Request::post("/playlists/import")
            .header("cookie", &self.cookie)
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )
            .body(Body::from(body))
            .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn text(res: Response) -> String {
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn songs(&self, id: i64) -> Vec<String> {
        let songs = self.db.playlist_songs(id).await.unwrap();
        songs.into_iter().map(|s| s.path).collect()
    }

    async fn playlist(&self, name: &str, owner: &str, songs: &[&str]) -> i64 {
        let songs: Vec<String> = songs.iter().map(|s| s.to_string()).collect();
        self.db.create_playlist(name, owner, &songs).await.unwrap()
    }
}

#[tokio::test]
async fn imports_a_valid_m3u_with_summary_and_missing_list() {
    let ui = Ui::new().await;
    let m3u = format!("#EXTM3U\r\n#EXTINF:180,Queen - 1\r\n{ONE}\r\n{GONE}\r\n{TWO}\r\n");
    let res = ui.upload("Mix de la semana.m3u", m3u.as_bytes()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = Ui::text(res).await;
    assert!(body.contains("Importada «Mix de la semana» con 2 de 3 pistas."));
    assert!(body.contains(GONE));

    let playlists = ui.db.playlists_of("ana").await.unwrap();
    assert_eq!(playlists.len(), 1);
    assert_eq!(playlists[0].name, "Mix de la semana");
    // Orden del m3u, conservando duplicados y omitiendo las inexistentes.
    assert_eq!(ui.songs(playlists[0].id).await, [ONE, TWO]);
}

#[tokio::test]
async fn relative_paths_resolve_against_the_visible_roots() {
    let ui = Ui::new().await;
    let m3u = format!("#EXTM3U\n1.mp3\n{}\n", TWO);
    let res = ui.upload("relativa.m3u", m3u.as_bytes()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let playlists = ui.db.playlists_of("ana").await.unwrap();
    assert_eq!(ui.songs(playlists[0].id).await, [ONE, TWO]);
}

#[tokio::test]
async fn duplicate_names_get_a_suffix() {
    let ui = Ui::new().await;
    let m3u = format!("#EXTM3U\n{ONE}\n");
    let first = ui.upload("mix.m3u", m3u.as_bytes()).await;
    assert_eq!(first.status(), StatusCode::OK);
    let second = ui.upload("mix.m3u", m3u.as_bytes()).await;
    assert_eq!(second.status(), StatusCode::OK);
    let body = Ui::text(second).await;
    assert!(body.contains("Importada «mix (2)»"));
    let names: Vec<String> = ui
        .db
        .playlists_of("ana")
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["mix", "mix (2)"]);
}

#[tokio::test]
async fn nothing_valid_creates_no_playlist() {
    let ui = Ui::new().await;
    let m3u = format!("#EXTM3U\n{GONE}\n");
    let res = ui.upload("fantasma.m3u", m3u.as_bytes()).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = Ui::text(res).await;
    assert!(body.contains("Ninguna de las 1 pistas"));
    assert_eq!(ui.db.playlists_of("ana").await.unwrap().len(), 0);
}

#[tokio::test]
async fn empty_or_header_only_file_is_rejected() {
    let ui = Ui::new().await;
    let res = ui
        .upload("vacio.m3u", b"#EXTM3U\n# solo un comentario\n")
        .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(ui.db.playlists_of("ana").await.unwrap().len(), 0);
}

#[tokio::test]
async fn oversize_uploads_are_rejected() {
    let ui = Ui::new().await;
    let mut data = format!("#EXTM3U\n{ONE}\n").into_bytes();
    // Un padding enorme para superar el límite de 1 MB.
    data.extend(vec![b'#'; 1024 * 1024]);
    let res = ui.upload("grande.m3u", &data).await;
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(ui.db.playlists_of("ana").await.unwrap().len(), 0);
}

#[tokio::test]
async fn invalid_utf8_is_not_a_panic_and_does_not_resolve() {
    let ui = Ui::new().await;
    let mut data = format!("#EXTM3U\n{ONE}\n").into_bytes();
    data.extend_from_slice(b"/m/\xff\xfe roto.mp3\n");
    let res = ui.upload("roto.m3u", &data).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = Ui::text(res).await;
    assert!(body.contains("con 1 de 2 pistas"));
}

#[tokio::test]
async fn import_requires_a_session() {
    let ui = Ui::new().await;
    let request = Request::get("/playlists/import")
        .body(Body::empty())
        .unwrap();
    let res = ui.app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/login");
}

#[tokio::test]
async fn form_is_served_to_logged_in_users() {
    let ui = Ui::new().await;
    let request = Request::get("/playlists/import")
        .header("cookie", &ui.cookie)
        .body(Body::empty())
        .unwrap();
    let res = ui.app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = Ui::text(res).await;
    assert!(body.contains("Importar playlist"));
    assert!(body.contains("multipart/form-data"));
}

#[tokio::test]
async fn post_without_a_file_field_is_rejected() {
    let ui = Ui::new().await;
    // Multipart válido pero sin el campo `file` (y con otro campo de por
    // medio, para cubrir el `continue` del loop).
    const BOUNDARY: &str = "----rusonic-test";
    let body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"nota\"\r\n\r\nhola\r\n--{BOUNDARY}--\r\n"
    )
    .into_bytes();
    let request = Request::post("/playlists/import")
        .header("cookie", &ui.cookie)
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .unwrap();
    let res = ui.app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = Ui::text(res).await;
    assert!(body.contains("Elegí un archivo"));
    assert_eq!(ui.db.playlists_of("ana").await.unwrap().len(), 0);
}

#[tokio::test]
async fn suffix_increments_until_the_name_is_free() {
    let ui = Ui::new().await;
    // Con "mix" y "mix (2)" ya tomadas, el siguiente import debe ser "mix (3)".
    for name in ["mix", "mix (2)"] {
        let id = ui.playlist(name, "ana", &[ONE]).await;
        assert!(id > 0);
    }
    let m3u = format!("#EXTM3U\n{ONE}\n");
    let res = ui.upload("mix.m3u", m3u.as_bytes()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = Ui::text(res).await;
    assert!(body.contains("Importada «mix (3)»"));
}

#[tokio::test]
async fn unresolvable_relative_paths_are_listed_as_missing() {
    let ui = Ui::new().await;
    // Una relativa que no resuelve con ninguna raíz visible + una existente.
    let m3u = format!("#EXTM3U\nno/existe.mp3\n{}\n", ONE);
    let res = ui.upload("rel.m3u", m3u.as_bytes()).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = Ui::text(res).await;
    assert!(body.contains("con 1 de 2 pistas"));
    assert!(body.contains("no/existe.mp3"));
    let playlists = ui.db.playlists_of("ana").await.unwrap();
    assert_eq!(ui.songs(playlists[0].id).await, [ONE]);
}
