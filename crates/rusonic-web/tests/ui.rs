//! Integration tests del HTML de la UI web: navegación con htmx,
//! playlists y reproductor. Usan el router real con `http::Request`
//! directo (sin servidor).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_web::{router, WebState};
use tower::ServiceExt;

/// UI con el usuario "ana" logueado y un álbum de dos pistas.
struct Ui {
    app: Router,
    db: Db,
    cookie: String,
}

fn track(n: u32) -> MediaFile {
    MediaFile {
        path: format!("/m/Queen/Jazz/{n}.mp3"),
        title: format!("Tema {n}"),
        artist: Some("Queen".into()),
        album: Some("Jazz".into()),
        album_artist: None,
        track: Some(n),
        disc: Some(1),
        year: Some(1978),
        genre: None,
        duration_ms: Some(3000),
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
        db.upsert_media_files(&[track(1), track(2)]).await.unwrap();
        let app = router(WebState::new(db.clone()));
        let login = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=ana&password=secreto"))
            .unwrap();
        let res = app.clone().oneshot(login).await.unwrap();
        let cookie = res.headers()["set-cookie"].to_str().unwrap();
        let cookie = cookie.split(';').next().unwrap().to_string();
        Ui { app, db, cookie }
    }

    async fn send(&self, req: axum::http::request::Builder, body: &str) -> Response {
        let req = req
            .header("cookie", &self.cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap();
        self.app.clone().oneshot(req).await.unwrap()
    }

    /// GET autenticado que tiene que dar 200; devuelve el HTML.
    async fn page(&self, uri: &str) -> String {
        let res = self.send(Request::get(uri), "").await;
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        html(res).await
    }
}

async fn html(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Contenido de `<main>` (lo que se reemplaza al navegar) y lo que sigue.
fn split_main(body: &str) -> (&str, &str) {
    let (_, rest) = body
        .split_once("<main id=\"main\" hx-history-elt>")
        .unwrap();
    rest.split_once("</main>").unwrap()
}

#[tokio::test]
async fn player_and_scripts_stay_outside_the_swapped_main() {
    let ui = Ui::new().await;
    for uri in [
        "/artists",
        "/artist/Queen",
        "/search?q=Tema",
        "/starred",
        "/playlists",
    ] {
        let body = ui.page(uri).await;
        assert!(body.contains("<body hx-boost=\"true\">"), "{uri}");
        // El CSS de la shell es un asset externo cacheable.
        assert!(
            body.contains("<link rel=\"stylesheet\" href=\"/assets/app.css\">"),
            "{uri}"
        );
        let (main, after) = split_main(&body);
        assert!(!main.contains("<audio") && !main.contains("<script"));
        assert!(after.contains("<audio id=\"player\""), "{uri}");
        // Los scripts de la shell son assets externos, incluido el del diálogo
        // de agregar (fase opcional del plan, ya hecha).
        assert!(
            after.contains("<script src=\"/assets/nav.js\" defer>"),
            "{uri}"
        );
        assert!(
            after.contains("<script src=\"/assets/add_dialog.js\" defer>"),
            "{uri}"
        );
        assert!(
            after.contains("<script type=\"module\" src=\"/assets/player.js\">"),
            "{uri}"
        );
    }
}

#[tokio::test]
async fn base_html_has_no_inline_style() {
    // El `<style>` de la shell se movió a /assets/app.css, el del diálogo de
    // agregar a /assets/add_dialog.js y los scripts a /assets/nav.js +
    // /assets/player.js (module): no queda nada inline en las páginas.
    let ui = Ui::new().await;
    for uri in ["/artists", "/settings/account", "/settings/users"] {
        let body = match uri {
            "/settings/users" => {
                // La lista de usuarios es solo para admins.
                ui.db
                    .create_user("root", "secreto", None, true)
                    .await
                    .unwrap();
                let cookie = {
                    let res = ui
                        .app
                        .clone()
                        .oneshot(
                            Request::post("/login")
                                .header("content-type", "application/x-www-form-urlencoded")
                                .body(Body::from("username=root&password=secreto"))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
                    cookie.split(';').next().unwrap().to_string()
                };
                let res = ui
                    .app
                    .clone()
                    .oneshot(
                        Request::get(uri)
                            .header("cookie", &cookie)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(res.status(), StatusCode::OK, "{uri}");
                html(res).await
            }
            _ => ui.page(uri).await,
        };
        assert!(!body.contains("<style"), "{uri}: got: {body}");
        assert!(!body.contains("<script>"), "{uri}: got: {body}");
    }

    let body = ui.page("/artists").await;
    assert!(body.contains("<script src=\"/assets/nav.js\" defer>"));
    assert!(body.contains("<script src=\"/assets/add_dialog.js\" defer>"));
    assert!(body.contains("<script type=\"module\" src=\"/assets/player.js\">"));
    // htmx se carga con defer, antes que nav.js (mismo orden de documento).
    assert!(body.contains("<script src=\"/assets/htmx.min.js\" defer></script>"));
}

#[tokio::test]
async fn login_page_has_no_inline_style() {
    // El CSS del login vive en /assets/login.css, servido sin sesión.
    let res = router(WebState::new(Db::open_in_memory().await.unwrap()))
        .oneshot(
            Request::builder()
                .uri("/login")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = html(res).await;
    assert!(
        body.contains("<link rel=\"stylesheet\" href=\"/assets/login.css\">"),
        "got: {body}"
    );
    assert!(!body.contains("<style"), "got: {body}");
}

#[tokio::test]
async fn player_has_labelled_controls_and_a_closed_queue() {
    let body = Ui::new().await.page("/artists").await;
    let (_, player) = split_main(&body);
    for html in [
        "id=\"player-prev\" aria-label=\"Pista anterior\"",
        "id=\"player-next\" aria-label=\"Pista siguiente\"",
        "id=\"player-shuffle\" aria-label=\"Aleatorio desactivado\" title=\"Aleatorio desactivado\" aria-pressed=\"false\"",
        "id=\"player-repeat\" data-mode=\"off\" aria-label=\"Repetición desactivada\" title=\"Repetición desactivada\"",
        "id=\"queue-toggle\" aria-expanded=\"false\" aria-controls=\"queue\"",
        "id=\"queue\" class=\"queue\" aria-label=\"Cola de reproducción\" hidden",
    ] {
        assert!(player.contains(html), "falta {html}");
    }
    // Los títulos vienen de los tags de los archivos: nunca como HTML.
    assert!(!player.contains("innerHTML"));
}

#[tokio::test]
async fn player_asset_wires_shuffle_repeat_and_listeners() {
    // El wiring del reproductor vive en el asset externo (ya no en el HTML).
    let ui = Ui::new().await;
    let res = ui.send(Request::get("/assets/player.js"), "").await;
    assert_eq!(res.status(), StatusCode::OK);
    let js = html(res).await;
    // La lógica pura (shuffle, repeat, orden) se importa de player-core.js.
    assert!(js.contains("from './player-core.js'"), "falta el import");
    // Cablea shuffle y repeat (definición + listeners).
    assert!(js.contains("function setShuffle("), "falta setShuffle");
    assert!(js.contains("function setRepeat("), "falta setRepeat");
    assert!(js.contains("shuffleBtn.addEventListener('click'"));
    assert!(js.contains("repeatBtn.addEventListener('click'"));
}

#[tokio::test]
async fn track_rows_carry_escaped_data_for_the_queue() {
    let ui = Ui::new().await;
    let mut song = track(3);
    song.title = "\"><img src=x>".into();
    song.album = Some("Rock 80's".into());
    ui.db.upsert_media_files(&[song]).await.unwrap();
    let body = ui.page("/album/Queen/Rock%2080%27s").await;
    let (main, _) = split_main(&body);
    assert!(main.contains("data-album=\"Rock 80&#39;s\""), "got: {main}");
    assert!(
        main.contains("aria-label=\"Reproducir &#34;&#62;&#60;img src=x&#62;\""),
        "got: {main}"
    );
    assert!(!main.contains("<img src=x"), "got: {main}");
}

#[tokio::test]
async fn logout_form_is_not_boosted() {
    let body = Ui::new().await.page("/artists").await;
    assert!(body.contains("<form action=\"/logout\" method=\"post\" hx-boost=\"false\">"));
}

#[tokio::test]
async fn track_forms_do_not_inherit_a_select() {
    let ui = Ui::new().await;
    // Un hx-select heredado filtraría la fila que devuelven estos hx-post.
    let body = ui.page("/search?q=Tema").await;
    assert!(body.contains("hx-post=\"/track/star\" hx-target=\"closest tr\""));
    assert!(!body.contains("hx-select="), "got: {body}");

    let req = Request::post("/track/star").header("HX-Request", "true");
    let res = ui.send(req, "path=/m/Queen/Jazz/1.mp3").await;
    assert_eq!(res.status(), StatusCode::OK);
    let row = html(res).await;
    assert!(row.trim_start().starts_with("<tr "), "got: {row}");
    assert!(row.contains("star on"), "got: {row}");
}

#[tokio::test]
async fn playlist_names_never_reach_inline_js() {
    let ui = Ui::new().await;
    // Rock 80's "x"
    let res = ui
        .send(Request::post("/playlists"), "name=Rock+80%27s+%22x%22")
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let detail = res.headers()["location"].to_str().unwrap().to_string();

    for uri in ["/playlists", &detail] {
        let body = ui.page(uri).await;
        assert!(
            body.contains("hx-confirm=\"¿Borrar Rock 80&#39;s &#34;x&#34;?\""),
            "{uri}: {body}"
        );
        assert!(!body.contains("onsubmit"), "{uri}");
    }
}

#[tokio::test]
async fn play_all_depends_on_tracks_and_delete_on_ownership() {
    const PLAY: &str = "<button type=\"button\" data-action=\"play-all\"";
    let ui = Ui::new().await;
    ui.db.create_user("bob", "otro", None, false).await.unwrap();
    let song = [track(1).path];
    // (dueño, pistas, se ve "Reproducir todo", se ve "Borrar")
    let cases: [(&str, &[String], bool, bool); 4] = [
        ("bob", &song, true, false),
        ("bob", &[], false, false),
        ("ana", &song, true, true),
        ("ana", &[], false, true),
    ];
    for (owner, songs, play, delete) in cases {
        let id = ui.db.create_playlist("Mix", owner, songs).await.unwrap();
        ui.db.update_playlist(id, None, true, None).await.unwrap();
        let body = ui.page(&format!("/playlist/{id}")).await;
        let (main, _) = split_main(&body);
        let case = format!("{owner}, {} pistas: {main}", songs.len());
        assert_eq!(main.contains(PLAY), play, "{case}");
        assert_eq!(main.contains("/delete"), delete, "{case}");
    }
}

#[tokio::test]
async fn expired_session_sends_htmx_to_login() {
    let mut ui = Ui::new().await;
    ui.cookie = "rusonic_sess=vencida".into();
    let req = Request::get("/artists").header("HX-Request", "true");
    let res = ui.send(req, "").await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(res.headers()["hx-redirect"], "/login");

    // Sin htmx sigue siendo un redirect común.
    let res = ui.send(Request::get("/artists"), "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(res.headers()["location"], "/login");
}
