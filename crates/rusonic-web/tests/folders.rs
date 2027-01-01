//! Integration tests del filtro por carpeta de música (`?folder=`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_web::{router, Library, WebState};
use tower::ServiceExt;

struct Folders(&'static [&'static str]);

impl Library for Folders {
    fn start_scan(&self) {}

    fn folders(&self) -> Vec<String> {
        self.0.iter().map(|root| root.to_string()).collect()
    }
}

struct Ui {
    app: Router,
    cookie: String,
}

fn track(root: &str, artist: &str, album: &str, title: &str) -> MediaFile {
    MediaFile {
        path: format!("{root}/{title}.mp3"),
        title: title.into(),
        artist: Some(artist.into()),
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
        root: root.into(),
        physical_path: None,
        start_ms: None,
    }
}

const ANA: &str = "/home/ana/Music";
const BETO: &str = "/home/beto/Music";

impl Ui {
    async fn new(folders: &'static [&'static str]) -> Ui {
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("ana", "secreto", None, false).await.unwrap();
        let roots: Vec<String> = folders.iter().map(|r| r.to_string()).collect();
        db.sync_folders(&roots).await.unwrap();
        let ids: Vec<String> = roots.iter().map(|r| rusonic_db::folder_id(r)).collect();
        db.set_user_folders("ana", &ids).await.unwrap();
        let songs = [
            track(ANA, "AC/DC", "Vivo", "Tema 1"),
            track(BETO, "AC/DC", "Vivo", "Tema 2"),
            track(ANA, "AC/DC", "Power", "Tema 3"),
            track(BETO, "ABBA", "Hits", "Tema 4"),
        ];
        db.upsert_media_files(&songs).await.unwrap();
        for song in &songs {
            db.set_starred("ana", &song.path).await.unwrap();
        }
        let app = router(WebState::new(db).with_library(Arc::new(Folders(folders))));
        let login = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=ana&password=secreto"))
            .unwrap();
        let res = app.clone().oneshot(login).await.unwrap();
        let cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
        Ui { app, cookie }
    }

    /// `<main>` de una página que tiene que dar 200.
    async fn main(&self, uri: &str) -> String {
        let req = Request::get(uri)
            .header("cookie", &self.cookie)
            .body(Body::empty())
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        let (_, rest) = html.split_once("<main").unwrap();
        rest.split_once("</main>").unwrap().0.to_owned()
    }

    /// Página a la que lleva la opción `name` del control de `uri`.
    async fn choose(&self, uri: &str, name: &str) -> String {
        let main = self.main(uri).await;
        let option = links(&main).into_iter().find(|(_, text)| text == name);
        option.unwrap_or_else(|| panic!("falta {name}: {main}")).0
    }
}

/// Links de un HTML: (destino, texto).
fn links(html: &str) -> Vec<(String, String)> {
    html.split("<a ")
        .skip(1)
        .map(|rest| {
            let href = rest.split("href=\"").nth(1).unwrap();
            let href = href.split('"').next().unwrap().replace("&#38;", "&");
            let text = rest.split("</a>").next().unwrap();
            let text = text.rsplit('>').next().unwrap();
            (href, text.to_owned())
        })
        .collect()
}

/// Títulos de las pistas de una tabla, ordenados.
fn titles(html: &str) -> Vec<&str> {
    let rows = html.split("data-title=\"").skip(1);
    let mut titles: Vec<_> = rows.filter_map(|r| r.split('"').next()).collect();
    titles.sort();
    titles
}

#[tokio::test]
async fn the_choice_follows_from_artists_to_the_album_and_back() {
    let ui = Ui::new(&[ANA, BETO]).await;
    let all = ui.main("/artists").await;
    assert!(all.contains("ABBA") && all.contains("2 álbumes"), "{all}");

    // Homónimas: se distinguen por la carpeta de arriba.
    let artists = ui.choose("/artists", "beto/Music").await;
    assert!(!artists.contains("beto") && !artists.contains("home"));
    let page = ui.main(&artists).await;
    assert!(
        page.contains("ABBA") && !page.contains("2 álbumes"),
        "{page}"
    );

    let artist = ui.choose(&artists, "AC/DC").await;
    let page = ui.main(&artist).await;
    // El álbum compartido anuncia todas sus pistas, las que se ven al entrar.
    assert!(
        page.contains("2 pistas") && !page.contains("Power"),
        "{page}"
    );

    let album = ui.choose(&artist, "Vivo").await;
    let page = ui.main(&album).await;
    assert_eq!(titles(&page), ["Tema 1", "Tema 2"]);
    assert!(!page.contains("class=\"folders\""));
    assert_eq!(ui.choose(&album, "AC/DC").await, artist);

    let unfiltered = ui.choose(&artist, "Todas").await;
    assert_eq!(unfiltered, "/artist/AC%2FDC");
}

#[tokio::test]
async fn search_and_starred_show_only_the_chosen_folder() {
    let ui = Ui::new(&[ANA, BETO]).await;
    for uri in ["/search?q=Tema", "/starred"] {
        assert_eq!(titles(&ui.main(uri).await).len(), 4, "{uri}");
        let filtered = ui.choose(uri, "ana/Music").await;
        assert!(filtered.starts_with(uri), "{filtered}");
        let page = ui.main(&filtered).await;
        assert_eq!(titles(&page), ["Tema 1", "Tema 3"], "{uri}");
        assert_eq!(page.matches("aria-current=\"true\"").count(), 1, "{uri}");
    }
}

#[tokio::test]
async fn empty_pages_blame_the_folder() {
    let ui = Ui::new(&[ANA, BETO, "/srv/vacia"]).await;
    for uri in ["/artists", "/artist/ABBA", "/search?q=Tema", "/starred"] {
        let page = ui.main(&ui.choose(uri, "vacia").await).await;
        assert!(page.contains("en esta carpeta."), "{uri}: {page}");
    }
}

#[tokio::test]
async fn unknown_folder_shows_everything_with_a_notice() {
    let ui = Ui::new(&[ANA, BETO]).await;
    for folder in ["nada", "/home/ana/Music", "%ff", "%00&folder=x"] {
        let page = ui.main(&format!("/starred?folder={folder}")).await;
        assert_eq!(titles(&page).len(), 4, "{folder}");
        assert!(page.contains("La carpeta pedida no existe"), "{folder}");
    }
}

#[tokio::test]
async fn a_single_folder_shows_no_control() {
    let ui = Ui::new(&[ANA]).await;
    for uri in [
        "/artists",
        "/artist/ABBA?folder=nada",
        "/search",
        "/starred",
    ] {
        let page = ui.main(uri).await;
        assert!(!page.contains("class=\"folders\""), "{uri}: {page}");
    }
}

#[tokio::test]
async fn unassigned_roots_are_neither_offered_nor_visible() {
    const EXTRA: &str = "/srv/extra";
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("ana", "secreto", None, false).await.unwrap();
    db.sync_folders(&[ANA.into(), BETO.into(), EXTRA.into()])
        .await
        .unwrap();
    db.set_user_folders(
        "ana",
        &[rusonic_db::folder_id(ANA), rusonic_db::folder_id(EXTRA)],
    )
    .await
    .unwrap();
    db.upsert_media_files(&[
        track(ANA, "AC/DC", "Vivo", "Tema 1"),
        track(BETO, "AC/DC", "Vivo", "Tema 2"),
        track(EXTRA, "Zeta", "Disco", "Tema 3"),
    ])
    .await
    .unwrap();
    let app = router(WebState::new(db).with_library(Arc::new(Folders(&[ANA, BETO, EXTRA]))));
    let login = Request::post("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("username=ana&password=secreto"))
        .unwrap();
    let res = app.clone().oneshot(login).await.unwrap();
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
    let ui = Ui { app, cookie };

    let all = ui.main("/artists").await;
    assert!(all.contains("Zeta"), "{all}");
    let options: Vec<_> = links(&all).into_iter().map(|(_, text)| text).collect();
    assert!(options.contains(&"Music".to_owned()), "{options:?}");
    assert!(options.contains(&"extra".to_owned()), "{options:?}");
    assert!(!options.contains(&"beto/Music".to_owned()), "{options:?}");

    // Pedir la carpeta no asignada no la habilita: sigue filtrando por las
    // raíces asignadas y avisa que el id no existe para este usuario.
    let beto = rusonic_db::folder_id(BETO);
    let page = ui.main(&format!("/artist/AC%2FDC?folder={beto}")).await;
    assert!(!page.contains("Tema 2"), "{page}");
    assert!(page.contains("La carpeta pedida no existe"), "{page}");
    let search = ui.main(&format!("/search?q=Tema&folder={beto}")).await;
    assert!(
        search.contains("Tema 1") && !search.contains("Tema 2"),
        "{search}"
    );
}
