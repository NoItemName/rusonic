//! Integration tests de la edición de playlists: agregar y quitar pistas,
//! renombrar, privacidad y permisos.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_web::{router, WebState};
use tower::ServiceExt;

const ONE: &str = "/m/1.mp3";
const TWO: &str = "/m/2.mp3";
/// Un path que solo sobrevive bien escapado.
const ODD: &str = "/m/l'été & \"co\" 100%+.mp3";
const GONE: &str = "/m/gone.mp3";

/// UI con la sesión de "ana" y tres pistas en la biblioteca.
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
        let res = ui.post("/login", &login).await;
        ui.cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
        ui
    }

    async fn post(&self, uri: &str, fields: &[(&str, &str)]) -> Response {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let request = Request::post(uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("cookie", &self.cookie)
            .body(Body::from(body))
            .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn page(&self, uri: &str) -> String {
        let request = Request::get(uri).header("cookie", &self.cookie);
        let request = request.body(Body::empty()).unwrap();
        let res = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        text(res).await
    }

    /// Crea una playlist directo en la DB.
    async fn playlist(&self, owner: &str, songs: &[&str]) -> i64 {
        let songs: Vec<String> = songs.iter().map(|s| s.to_string()).collect();
        self.db.create_playlist("Mix", owner, &songs).await.unwrap()
    }

    /// Paths visibles de una playlist.
    async fn songs(&self, id: i64) -> Vec<String> {
        let songs = self.db.playlist_songs(id).await.unwrap();
        songs.into_iter().map(|s| s.path).collect()
    }
}

async fn text(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn adds_tracks_at_the_end_and_allows_duplicates() {
    let ui = Ui::new().await;
    let id = ui.playlist("ana", &[ONE]).await;
    let uri = format!("/playlist/{id}/tracks");

    let res = ui.post(&uri, &[("path", ONE)]).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(text(res).await, "Pista agregada a «Mix».");

    let res = ui.post(&uri, &[("path", TWO), ("path", ODD)]).await;
    assert_eq!(text(res).await, "2 pistas agregadas a «Mix».");
    assert_eq!(ui.songs(id).await, [ONE, ONE, TWO, ODD]);
}

#[tokio::test]
async fn rejects_tracks_outside_the_library() {
    let ui = Ui::new().await;
    let id = ui.playlist("ana", &[ONE]).await;
    let add = format!("/playlist/{id}/tracks");

    // Con una sola inválida no se agrega ninguna.
    let res = ui.post(&add, &[("path", TWO), ("path", GONE)]).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert!(text(res).await.contains("ya no está en la biblioteca"));
    assert_eq!(ui.songs(id).await, [ONE]);

    let res = ui.post(&add, &[]).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let fields = [("name", "Nueva"), ("path", GONE)];
    let res = ui.post("/playlists/tracks", &fields).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    assert_eq!(ui.db.playlists_of("ana").await.unwrap().len(), 1);
}

#[tokio::test]
async fn creates_a_playlist_with_tracks() {
    let ui = Ui::new().await;
    let name = "Rock 80's <b>";
    let fields = [("name", name), ("path", ODD), ("path", ONE)];
    let res = ui.post("/playlists/tracks", &fields).await;
    assert_eq!(res.status(), StatusCode::OK);
    // Texto plano: el navegador no lo puede interpretar como HTML.
    let kind = res.headers()["content-type"].to_str().unwrap().to_owned();
    assert!(kind.starts_with("text/plain"), "{kind}");
    assert_eq!(text(res).await, format!("2 pistas agregadas a «{name}»."));

    let playlists = ui.db.playlists_of("ana").await.unwrap();
    assert_eq!(playlists[0].name, name);
    assert!(!playlists[0].public);
    assert_eq!(ui.songs(playlists[0].id).await, [ODD, ONE]);

    for name in ["", "  "] {
        let fields = [("name", name), ("path", ONE)];
        let res = ui.post("/playlists/tracks", &fields).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(ui.db.playlists_of("ana").await.unwrap().len(), 1);
}

#[tokio::test]
async fn options_list_only_own_playlists_escaped() {
    let ui = Ui::new().await;
    assert!(ui
        .page("/playlists/options")
        .await
        .contains("no tenés playlists"));

    let own = ui.playlist("ana", &[ONE]).await;
    let name = Some("Rock 80's <b>");
    ui.db.update_playlist(own, name, false, None).await.unwrap();
    let other = ui.playlist("bob", &[]).await;
    ui.db
        .update_playlist(other, None, true, None)
        .await
        .unwrap();

    let html = ui.page("/playlists/options").await;
    assert!(html.contains("Rock 80&#39;s &#60;b&#62;"), "{html}");
    assert!(html.contains("1 pista<"), "{html}");
    assert!(html.contains(&format!("/playlist/{own}/tracks")), "{html}");
    assert!(!html.contains(&format!("/playlist/{other}/")), "{html}");
}

#[tokio::test]
async fn removes_by_position_even_with_duplicates_and_missing_tracks() {
    let ui = Ui::new().await;
    let id = ui.playlist("ana", &[GONE, ONE, ODD, ONE]).await;
    let page = ui.page(&format!("/playlist/{id}")).await;
    // Las posiciones son las reales, sin contar mal por la omitida.
    for position in [1, 2, 3] {
        let field = format!(r#"name="position" value="{position}""#);
        assert!(page.contains(&field), "{field}: {page}");
    }
    assert!(page.contains("1 pista de esta playlist ya no está en la biblioteca."));

    let uri = format!("/playlist/{id}/tracks/remove");
    let first = [("position", "1"), ("path", ONE)];
    let res = ui.post(&uri, &first).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], format!("/playlist/{id}"));
    assert_eq!(ui.songs(id).await, [ODD, ONE]);
    // La omitida sigue guardada: vuelve si el archivo vuelve.
    let playlist = ui.db.playlist_by_id(id).await.unwrap().unwrap();
    assert_eq!(playlist.song_count, 3);

    // Posición desactualizada: error claro y sin cambios.
    for stale in [first, [("position", "2"), ("path", ONE)]] {
        let res = ui.post(&uri, &stale).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert!(text(res).await.contains("La playlist cambió"));
    }
    assert_eq!(ui.songs(id).await, [ODD, ONE]);
}

#[tokio::test]
async fn owner_renames_and_changes_privacy() {
    let ui = Ui::new().await;
    let id = ui.playlist("ana", &[GONE, ONE]).await;
    let uri = format!("/playlist/{id}/edit");

    let fields = [("name", " Rock 80's <b> "), ("public", "true")];
    let res = ui.post(&uri, &fields).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let page = ui.page(&format!("/playlist/{id}")).await;
    assert!(page.contains(r#"value="Rock 80&#39;s &#60;b&#62;""#));
    assert!(page.contains("value=\"true\" checked"), "{page}");
    assert!(page.contains("· pública"), "{page}");

    // Nombre vacío: no cambia nada, tampoco la privacidad.
    let res = ui.post(&uri, &[("name", " ")]).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let playlist = ui.db.playlist_by_id(id).await.unwrap().unwrap();
    assert_eq!(playlist.name, "Rock 80's <b>");
    assert!(playlist.public);

    // Checkbox sin marcar: privada. Las canciones no se tocan.
    ui.post(&uri, &[("name", "Mix")]).await;
    let playlist = ui.db.playlist_by_id(id).await.unwrap().unwrap();
    assert!(!playlist.public);
    assert_eq!(playlist.song_count, 2);
}

#[tokio::test]
async fn only_the_owner_can_modify() {
    let ui = Ui::new().await;
    let private = ui.playlist("bob", &[ONE]).await;
    let public = ui.playlist("bob", &[ONE]).await;
    ui.db
        .update_playlist(public, None, true, None)
        .await
        .unwrap();

    for id in [private, public, 999] {
        for action in ["tracks", "tracks/remove", "edit", "delete"] {
            let uri = format!("/playlist/{id}/{action}");
            let fields = [("name", "X"), ("position", "0"), ("path", ONE)];
            let res = ui.post(&uri, &fields).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{uri}");
        }
    }
    for id in [private, public] {
        let playlist = ui.db.playlist_by_id(id).await.unwrap().unwrap();
        assert_eq!(playlist.name, "Mix");
        assert_eq!(playlist.song_count, 1);
    }

    // La pública ajena se ve y se puede copiar, pero no editar.
    let page = ui.page(&format!("/playlist/{public}")).await;
    assert!(page.contains(r#"data-add="track""#), "{page}");
    for html in ["tracks/remove", "/edit", "/delete", "hx-vals"] {
        assert!(!page.contains(html), "{html}: {page}");
    }
}

#[tokio::test]
async fn effects_need_a_post_and_a_session() {
    let mut ui = Ui::new().await;
    let id = ui.playlist("ana", &[ONE]).await;
    let actions = [
        "/playlists/tracks".to_string(),
        format!("/playlist/{id}/tracks"),
        format!("/playlist/{id}/tracks/remove"),
        format!("/playlist/{id}/edit"),
    ];
    for uri in &actions {
        let request = Request::get(uri).header("cookie", &ui.cookie);
        let request = request.body(Body::empty()).unwrap();
        let res = ui.app.clone().oneshot(request).await.unwrap();
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED, "{uri}");
    }
    ui.cookie.clear();
    for uri in &actions {
        let fields = [("name", "X"), ("position", "0"), ("path", ONE)];
        let res = ui.post(uri, &fields).await;
        assert_eq!(res.headers()["location"], "/login", "{uri}");
    }
    assert_eq!(ui.songs(id).await, [ONE]);
    assert_eq!(ui.db.playlists_of("ana").await.unwrap().len(), 1);
}

#[tokio::test]
async fn starring_a_playlist_row_keeps_its_remove_button() {
    let ui = Ui::new().await;
    let id = ui.playlist("ana", &[GONE, ONE]).await;
    let page = ui.page(&format!("/playlist/{id}")).await;
    let vals = format!(r#"hx-vals='{{"playlist":{id},"position":1}}'"#);
    assert!(page.contains(&vals), "{page}");

    let entry = id.to_string();
    let entry = [("path", ONE), ("playlist", &entry), ("position", "1")];
    for (uri, extra) in [
        ("/track/star", None),
        ("/track/rate", Some(("rating", "4"))),
    ] {
        let fields: Vec<_> = entry.into_iter().chain(extra).collect();
        let row = text(ui.post(uri, &fields).await).await;
        assert!(
            row.contains(&vals) && row.contains("tracks/remove"),
            "{row}"
        );
    }
    // Desde las demás listas la fila vuelve sin ese botón.
    let row = text(ui.post("/track/star", &entry[..1]).await).await;
    assert!(!row.contains("tracks/remove"), "{row}");
}

#[tokio::test]
async fn every_list_offers_to_add_and_the_empty_text_matches_the_owner() {
    let ui = Ui::new().await;
    ui.db.set_starred("ana", ONE).await.unwrap();
    for uri in ["/album/Queen/Jazz", "/search?q=Tema", "/starred"] {
        let page = ui.page(uri).await;
        assert!(page.contains(r#"data-add="track""#), "{uri}");
        assert!(page.contains(r#"<dialog id="add-dialog""#), "{uri}");
        assert_eq!(page.contains(r#"data-add="all""#), uri.contains("album"));
        assert!(!page.contains("tracks/remove"), "{uri}");
    }
    assert!(!ui
        .page("/album/Queen/Nada")
        .await
        .contains(r#"data-add="all""#));

    const EMPTY: &str = "Esta playlist está vacía";
    const HOW_TO: &str = "usá el botón +";
    let own = ui.playlist("ana", &[]).await;
    let page = ui.page(&format!("/playlist/{own}")).await;
    assert!(page.contains(EMPTY) && page.contains(HOW_TO));

    let other = ui.playlist("bob", &[GONE]).await;
    ui.db
        .update_playlist(other, None, true, None)
        .await
        .unwrap();
    let page = ui.page(&format!("/playlist/{other}")).await;
    assert!(!page.contains(EMPTY) && !page.contains(HOW_TO));
}
