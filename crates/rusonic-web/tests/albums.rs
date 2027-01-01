//! Integration test de la navegación artista -> álbum -> pistas.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_web::{router, WebState};
use tower::ServiceExt;

const ARTIST: &str = "AC/DC";

fn track(path: &str, title: &str, album: Option<&str>) -> MediaFile {
    MediaFile {
        path: path.into(),
        title: title.into(),
        artist: Some(ARTIST.into()),
        album: album.map(str::to_owned),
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

async fn page(app: &Router, cookie: &str, uri: &str) -> String {
    let req = Request::get(uri)
        .header("cookie", cookie)
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{uri}");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Valores de un atributo que empiezan con `prefix`, en orden de aparición.
fn values<'a>(html: &'a str, attr: &str, prefix: &str) -> Vec<&'a str> {
    html.split(&format!(" {attr}=\""))
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|value| value.starts_with(prefix))
        .collect()
}

#[tokio::test]
async fn every_album_card_opens_its_tracks() {
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("ana", "secreto", None, false).await.unwrap();
    db.sync_folders(&["/m".into()]).await.unwrap();
    db.set_user_folders("ana", &[rusonic_db::folder_id("/m")])
        .await
        .unwrap();
    db.upsert_media_files(&[
        track("/m/1.mp3", "Tema 1", Some("Rock & Roll / Vivo")),
        track("/m/2.mp3", "Tema 2", Some("Rock & Roll / Vivo")),
        track("/m/3.mp3", "Suelta: ¿50%?", None),
        track("/m/4.mp3", "Intro/Outro", None),
    ])
    .await
    .unwrap();
    let app = router(WebState::new(db));
    let login = Request::post("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("username=ana&password=secreto"))
        .unwrap();
    let res = app.clone().oneshot(login).await.unwrap();
    let cookie = res.headers()["set-cookie"].to_str().unwrap();

    let artists = page(&app, cookie, "/artists").await;
    let artist = values(&artists, "href", "/artist/");
    assert_eq!(artist.len(), 1, "{artists}");
    let albums = page(&app, cookie, artist[0]).await;
    let mut opened = Vec::new();
    for link in values(&albums, "href", "/album/") {
        let album = page(&app, cookie, link).await;
        let paths = values(&album, "data-path", "");
        opened.push(paths.join(" "));
    }
    opened.sort();
    assert_eq!(opened, ["/m/1.mp3 /m/2.mp3", "/m/3.mp3", "/m/4.mp3"]);
}
