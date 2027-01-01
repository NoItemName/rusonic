//! Edición de playlists como la hace un cliente: crea, agrega con
//! `songIdToAdd` y quita con `songIndexToRemove`, contando sobre las entradas
//! que le mostró getPlaylist.

use axum::body::Body;
use axum::http::Request;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use serde_json::Value;
use tower::ServiceExt;

/// Biblioteca con las pistas `/a` .. `/e`.
async fn state() -> SubsonicState {
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("admin", "pass", Some("clave"), true)
        .await
        .unwrap();
    db.create_user("otro", "pass", Some("otra"), false)
        .await
        .unwrap();
    for name in ["a", "b", "c", "d", "e"] {
        db.upsert_media_file(&MediaFile {
            path: format!("/{name}"),
            title: name.into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(1000),
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        })
        .await
        .unwrap();
    }
    SubsonicState {
        scanner: Scanner::new(&db, &[std::env::temp_dir()]).unwrap(),
        transcoder: Transcoder::new(),
        db,
        lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
    }
}

async fn call(st: &SubsonicState, call: &str, key: &str) -> Value {
    let uri = format!("/rest/{call}&f=json&apiKey={key}&v=1.16.1&c=t");
    let req = Request::get(uri).body(Body::empty()).unwrap();
    let res = router(st.clone()).oneshot(req).await.unwrap();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let mut body: Value = serde_json::from_slice(&body).unwrap();
    body["subsonic-response"].take()
}

/// Un pedido que tiene que salir bien.
async fn done(st: &SubsonicState, uri: &str) -> Value {
    let response = call(st, uri, "clave").await;
    assert_eq!(response["status"], "ok", "{uri}: {response}");
    response
}

/// Títulos de las entradas de una playlist, juntos.
fn titles(response: &Value) -> String {
    let entries = response["playlist"]["entry"].as_array().unwrap();
    entries
        .iter()
        .map(|e| e["title"].as_str().unwrap())
        .collect()
}

async fn songs(st: &SubsonicState, id: &str) -> String {
    titles(&done(st, &format!("getPlaylist?id={id}")).await)
}

#[tokio::test]
async fn create_answers_the_playlist() {
    let st = state().await;
    let new = done(&st, "createPlaylist?name=Mix&songId=/a&songId=/b").await;
    let playlist = &new["playlist"];
    assert_eq!(playlist["name"], "Mix");
    assert_eq!(playlist["songCount"], 2);
    assert_eq!(playlist["owner"], "admin");
    assert_eq!(titles(&new), "ab");
    // Es la misma que da getPlaylist con ese id.
    let id = playlist["id"].as_str().unwrap();
    assert_eq!(new, done(&st, &format!("getPlaylist?id={id}")).await);

    let replaced = done(&st, &format!("createPlaylist?playlistId={id}&songId=/c")).await;
    assert_eq!(replaced["playlist"]["id"], id);
    assert_eq!(titles(&replaced), "c");

    // Las entradas dicen si son favoritas.
    assert!(replaced["playlist"]["entry"][0]["starred"].is_null());
    done(&st, "star?id=/c").await;
    let starred = done(&st, &format!("getPlaylist?id={id}")).await;
    assert!(starred["playlist"]["entry"][0]["starred"].is_string());
}

#[tokio::test]
async fn update_adds_and_removes_songs() {
    let st = state().await;
    let new = done(&st, "createPlaylist?name=Mix&songId=/a&songId=/b").await;
    let id = new["playlist"]["id"].as_str().unwrap();
    let update = format!("updatePlaylist?playlistId={id}");

    done(&st, &format!("{update}&songIdToAdd=/c&songIdToAdd=/a")).await;
    assert_eq!(songs(&st, id).await, "abca");
    // Los índices son los de antes del pedido, en cualquier orden.
    done(
        &st,
        &format!("{update}&songIndexToRemove=0&songIndexToRemove=2"),
    )
    .await;
    assert_eq!(songs(&st, id).await, "ba");
    // Quitar deja huecos en las posiciones guardadas: el índice no cambia.
    done(
        &st,
        &format!("{update}&songIndexToRemove=1&songIndexToRemove=1"),
    )
    .await;
    assert_eq!(songs(&st, id).await, "b");
    // Todo junto, y sin tocar lo que no se pidió.
    done(
        &st,
        &format!("{update}&songIdToAdd=/d&songIndexToRemove=0&name=Otra&public=true"),
    )
    .await;
    let after = done(&st, &format!("getPlaylist?id={id}")).await;
    assert_eq!(titles(&after), "d");
    assert_eq!(after["playlist"]["name"], "Otra");
    done(&st, &format!("{update}&songIdToAdd=/e")).await;
    let after = done(&st, &format!("getPlaylist?id={id}")).await;
    assert_eq!(titles(&after), "de");
    assert_eq!(after["playlist"]["name"], "Otra");
    assert_eq!(after["playlist"]["public"], true);
}

#[tokio::test]
async fn indexes_count_only_the_songs_the_client_sees() {
    let st = state().await;
    let new = done(
        &st,
        "createPlaylist?name=Mix&songId=/a&songId=/b&songId=/c&songId=/a&songId=/d",
    )
    .await;
    let id = new["playlist"]["id"].as_str().unwrap();
    // "/a" deja de estar en la biblioteca: el cliente ve "bcd".
    st.db.delete_media_file("/a").await.unwrap();
    assert_eq!(songs(&st, id).await, "bcd");
    let update = format!("updatePlaylist?playlistId={id}");
    done(&st, &format!("{update}&songIndexToRemove=2")).await;
    assert_eq!(songs(&st, id).await, "bc");
    done(&st, &format!("{update}&songIndexToRemove=0")).await;
    assert_eq!(songs(&st, id).await, "c");
    let beyond = format!("{update}&songIndexToRemove=1");
    assert_eq!(call(&st, &beyond, "clave").await["error"]["code"], 0);

    // Las omitidas siguen guardadas y vuelven con la pista.
    let mut a = st.db.song_by_path("/b").await.unwrap().unwrap();
    (a.path, a.title) = ("/a".into(), "a".into());
    st.db.upsert_media_file(&a).await.unwrap();
    assert_eq!(songs(&st, id).await, "aca");
}

#[tokio::test]
async fn an_invalid_update_changes_nothing() {
    let st = state().await;
    let new = done(&st, "createPlaylist?name=Mix&songId=/a&songId=/b").await;
    let id = new["playlist"]["id"].as_str().unwrap();
    let valid = "name=X&public=true&songIdToAdd=/c&songIndexToRemove=0";
    for (bad, code) in [
        ("songIndexToRemove=2", 0),
        ("songIndexToRemove=-1", 0),
        ("songIndexToRemove=x", 0),
        ("songIdToAdd=/no", 70),
        ("songIdToAdd=album:a/b", 70),
    ] {
        let uri = format!("updatePlaylist?playlistId={id}&{valid}&{bad}");
        let response = call(&st, &uri, "clave").await;
        assert_eq!(response["error"]["code"], code, "{bad}: {response}");
        let same = done(&st, &format!("getPlaylist?id={id}")).await;
        assert_eq!(same["playlist"], new["playlist"], "{bad}");
    }
    // Tampoco quien no es el dueño.
    let uri = format!("updatePlaylist?playlistId={id}&{valid}");
    assert_eq!(call(&st, &uri, "otra").await["error"]["code"], 50);
    assert_eq!(songs(&st, id).await, "ab");
}
