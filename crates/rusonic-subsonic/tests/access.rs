//! Acceso por carpetas en la API Subsonic: un usuario no admin solo ve y
//! modifica lo que está en sus raíces asignadas; sin asignaciones no ve
//! música (default-closed); el admin no se filtra.

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use serde_json::Value;
use tower::ServiceExt;

struct Fixture {
    st: SubsonicState,
    base: PathBuf,
    path_a: String,
    path_b: String,
    path_b3: String,
    id_a: String,
    id_b: String,
}

fn track(root: &str, path: &str, title: &str, artist: &str, album: &str, genre: &str) -> MediaFile {
    MediaFile {
        path: path.into(),
        title: title.into(),
        artist: Some(artist.into()),
        album: Some(album.into()),
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: Some(genre.into()),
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
    let base = std::env::temp_dir().join(format!(
        "rusonic-subsonic-access-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    let (dir_a, dir_b): (PathBuf, PathBuf) = (base.join("a"), base.join("b"));
    std::fs::create_dir_all(dir_a.join("Queen/Jazz")).unwrap();
    std::fs::create_dir_all(dir_b.join("Solo/Live")).unwrap();
    std::fs::create_dir_all(dir_b.join("Queen/Live")).unwrap();
    let db = Db::open_in_memory().await.unwrap();
    for (user, admin) in [("admin", true), ("ana", false), ("sin", false)] {
        db.create_user(user, "pass", None, admin).await.unwrap();
    }
    let scanner = Scanner::new(&db, &[dir_a, dir_b]).unwrap();
    let root_a = scanner.music_dirs()[0].to_string_lossy().into_owned();
    let root_b = scanner.music_dirs()[1].to_string_lossy().into_owned();
    let id_a = rusonic_db::folder_id(&root_a);
    let id_b = rusonic_db::folder_id(&root_b);
    db.sync_folders(&[root_a.clone(), root_b.clone()])
        .await
        .unwrap();
    db.set_user_folders("ana", std::slice::from_ref(&id_a))
        .await
        .unwrap();

    let path_a = format!("{root_a}/Queen/Jazz/01.mp3");
    let path_b = format!("{root_b}/Solo/Live/02.mp3");
    let path_b3 = format!("{root_b}/Queen/Live/03.mp3");
    std::fs::write(&path_a, b"audio-a").unwrap();
    std::fs::write(&path_b, b"audio-b").unwrap();
    std::fs::write(&path_b3, b"audio-b3").unwrap();
    db.upsert_media_files(&[
        track(&root_a, &path_a, "T1", "Queen", "Jazz", "Rock"),
        track(&root_b, &path_b, "T2", "Solo", "Live", "Pop"),
        track(&root_b, &path_b3, "T3", "Queen", "Live", "Rock"),
    ])
    .await
    .unwrap();
    db.set_starred("ana", &path_a).await.unwrap();
    db.set_starred("ana", &path_b).await.unwrap();
    Fixture {
        st: SubsonicState {
            db,
            scanner,
            transcoder: Transcoder::new(),
            lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
        },
        base,
        path_a,
        path_b,
        path_b3,
        id_a,
        id_b,
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

impl Fixture {
    async fn raw(&self, user: &str, pass: &str, call: &str, query: &str) -> Response {
        let sep = if query.is_empty() { "" } else { "&" };
        let uri = format!("/rest/{call}?{query}{sep}u={user}&p={pass}&v=1.16.1&c=test");
        router(self.st.clone())
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn body(&self, user: &str, pass: &str, call: &str, query: &str) -> Vec<u8> {
        let res = self.raw(user, pass, call, query).await;
        assert_eq!(res.status(), StatusCode::OK, "{call}?{query}");
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    async fn xml(&self, user: &str, pass: &str, call: &str, query: &str) -> String {
        String::from_utf8(self.body(user, pass, call, query).await).unwrap()
    }

    async fn json(&self, user: &str, pass: &str, call: &str, query: &str) -> Value {
        let sep = if query.is_empty() { "" } else { "&" };
        let raw = self
            .body(user, pass, call, &format!("{query}{sep}f=json"))
            .await;
        let value: Value = serde_json::from_slice(&raw).unwrap();
        value["subsonic-response"].clone()
    }

    async fn ok(&self, user: &str, pass: &str, call: &str, query: &str) -> Value {
        let response = self.json(user, pass, call, query).await;
        assert_eq!(response["status"], "ok", "{call}?{query}: {response}");
        response
    }

    async fn code(&self, user: &str, pass: &str, call: &str, query: &str) -> u64 {
        let response = self.json(user, pass, call, query).await;
        assert_eq!(response["status"], "failed", "{call}?{query}: {response}");
        response["error"]["code"].as_u64().unwrap()
    }
}

fn list<'a>(value: &'a Value, pointer: &str) -> Vec<&'a Value> {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

fn titles(value: &Value, pointer: &str) -> Vec<String> {
    list(value, pointer)
        .into_iter()
        .filter_map(|item| item["title"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn music_folders_and_browse_are_scoped_to_assignments() {
    let fx = fixture("browse").await;

    let folders = fx.ok("ana", "pass", "getMusicFolders", "").await;
    let ids: Vec<_> = list(&folders, "/musicFolders/musicFolder")
        .into_iter()
        .filter_map(|f| f["id"].as_str())
        .collect();
    assert_eq!(ids, [fx.id_a.as_str()]);
    let sin = fx.ok("sin", "pass", "getMusicFolders", "").await;
    assert!(list(&sin, "/musicFolders/musicFolder").is_empty());

    let search = fx.ok("ana", "pass", "search3", "query=T").await;
    assert_eq!(titles(&search, "/searchResult3/song"), ["T1"]);
    let sin_search = fx.ok("sin", "pass", "search3", "query=T").await;
    assert!(list(&sin_search, "/searchResult3/song").is_empty());

    let indexes = fx.xml("ana", "pass", "getIndexes", "").await;
    assert!(
        indexes.contains("Queen") && !indexes.contains("Solo"),
        "{indexes}"
    );
    let other = fx
        .xml(
            "ana",
            "pass",
            "getIndexes",
            &format!("musicFolderId={}", fx.id_b),
        )
        .await;
    assert!(!other.contains("<artist "), "{other}");

    let albums = fx
        .ok("ana", "pass", "getAlbumList2", "type=alphabeticalByName")
        .await;
    let names: Vec<_> = list(&albums, "/albumList2/album")
        .into_iter()
        .filter_map(|a| a["name"].as_str())
        .collect();
    assert_eq!(names, ["Jazz"]);
    let genres = fx.ok("ana", "pass", "getGenres", "").await;
    assert_eq!(list(&genres, "/genres/genre").len(), 1);
    let artist = fx.ok("ana", "pass", "getArtist", "id=Queen").await;
    assert_eq!(
        list(&artist, "/artist/album")
            .into_iter()
            .filter_map(|a| a["name"].as_str())
            .collect::<Vec<_>>(),
        ["Jazz"]
    );

    let random = fx.ok("ana", "pass", "getRandomSongs", "size=50").await;
    assert_eq!(titles(&random, "/randomSongs/song"), ["T1"]);
    assert_eq!(
        fx.ok("ana", "pass", "getSong", &format!("id={}", fx.path_a))
            .await["song"]["title"],
        "T1"
    );
    assert_eq!(
        fx.code("ana", "pass", "getSong", &format!("id={}", fx.path_b))
            .await,
        70
    );
    assert_eq!(
        fx.code("sin", "pass", "getSong", &format!("id={}", fx.path_a))
            .await,
        70
    );

    // El admin no se filtra y ve las dos raíces.
    let admin_folders = fx.ok("admin", "pass", "getMusicFolders", "").await;
    assert_eq!(list(&admin_folders, "/musicFolders/musicFolder").len(), 2);
    let admin_search = fx.ok("admin", "pass", "search3", "query=T").await;
    assert_eq!(titles(&admin_search, "/searchResult3/song").len(), 3);
}

#[tokio::test]
async fn streams_annotations_scrobbles_and_lyrics_respect_the_scope() {
    let fx = fixture("resources").await;

    let res = fx
        .raw("ana", "pass", "stream", &format!("id={}", fx.path_a))
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), b"audio-a");
    assert_eq!(
        fx.code("ana", "pass", "stream", &format!("id={}", fx.path_b))
            .await,
        70
    );
    assert_eq!(
        fx.code("ana", "pass", "download", &format!("id={}", fx.path_b))
            .await,
        70
    );
    assert_eq!(
        fx.code("sin", "pass", "stream", &format!("id={}", fx.path_a))
            .await,
        70
    );

    // Scrobble: el ajeno se ignora en silencio, el propio cuenta.
    fx.ok("ana", "pass", "scrobble", &format!("id={}", fx.path_b))
        .await;
    assert_eq!(fx.st.db.play_count(&fx.path_b).await.unwrap(), 0);
    fx.ok("ana", "pass", "scrobble", &format!("id={}", fx.path_a))
        .await;
    assert_eq!(fx.st.db.play_count(&fx.path_a).await.unwrap(), 1);

    // Ratings y favoritos ajenos son 70; los propios se guardan.
    assert_eq!(
        fx.code(
            "ana",
            "pass",
            "setRating",
            &format!("id={}&rating=5", fx.path_b)
        )
        .await,
        70
    );
    assert_eq!(
        fx.ok(
            "ana",
            "pass",
            "setRating",
            &format!("id={}&rating=4", fx.path_a)
        )
        .await["status"],
        "ok"
    );
    assert_eq!(
        fx.st.db.ratings("ana").await.unwrap(),
        [(fx.path_a.clone(), 4)]
    );
    let ratings = fx.ok("ana", "pass", "getRatings", "").await;
    let rated: Vec<_> = list(&ratings, "/ratings/rating")
        .into_iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    assert_eq!(rated, [fx.path_a.as_str()]);

    assert_eq!(
        fx.code("ana", "pass", "star", &format!("id={}", fx.path_b))
            .await,
        70
    );
    fx.ok("ana", "pass", "star", &format!("id={}", fx.path_a))
        .await;
    let starred = fx.ok("ana", "pass", "getStarred2", "").await;
    assert_eq!(titles(&starred, "/starred2/song"), ["T1"]);
    let sin_starred = fx.ok("sin", "pass", "getStarred2", "").await;
    assert!(list(&sin_starred, "/starred2/song").is_empty());

    // Álbum y artista de la raíz ajena no se pueden marcar.
    assert_eq!(fx.code("ana", "pass", "star", "artistId=Solo").await, 70);
    assert_eq!(
        fx.code("ana", "pass", "star", "albumId=album:Queen/Live")
            .await,
        70
    );
    fx.ok("ana", "pass", "star", "artistId=Queen").await;

    assert_eq!(
        fx.code("ana", "pass", "getLyrics", &format!("id={}", fx.path_b))
            .await,
        70
    );
    let lyrics = fx
        .ok("ana", "pass", "getLyrics", &format!("id={}", fx.path_a))
        .await;
    assert!(lyrics["lyrics"].is_object() || lyrics["lyrics"].is_null());

    // Portada: un id ajeno no llega al escáner/archivo.
    assert_eq!(
        fx.code("ana", "pass", "getCoverArt", &format!("id={}", fx.path_b))
            .await,
        70
    );
}

#[tokio::test]
async fn playlists_only_expose_and_accept_assigned_tracks() {
    let fx = fixture("playlists").await;

    let created = fx
        .ok(
            "ana",
            "pass",
            "createPlaylist",
            &format!("name=Ok&songId={}", fx.path_a),
        )
        .await;
    assert_eq!(titles(&created, "/playlist/entry"), ["T1"]);
    assert_eq!(
        fx.code(
            "ana",
            "pass",
            "createPlaylist",
            &format!("name=No&songId={}", fx.path_b),
        )
        .await,
        70
    );
    assert_eq!(
        fx.code(
            "sin",
            "pass",
            "createPlaylist",
            &format!("name=No&songId={}", fx.path_a),
        )
        .await,
        70
    );

    // Playlist propia con una pista visible y otra ajena: getPlaylist oculta
    // la ajena y los índices cuentan solo las visibles.
    let id = fx
        .st
        .db
        .create_playlist("Mix", "ana", &[fx.path_a.clone(), fx.path_b.clone()])
        .await
        .unwrap();
    let detail = fx
        .ok("ana", "pass", "getPlaylist", &format!("id={id}"))
        .await;
    assert_eq!(titles(&detail, "/playlist/entry"), ["T1"]);

    assert_eq!(
        fx.code(
            "ana",
            "pass",
            "updatePlaylist",
            &format!("playlistId={id}&songIdToAdd={}", fx.path_b)
        )
        .await,
        70
    );
    // El índice 0 es T1 (la única visible); T2 (ajena) no se toca.
    fx.ok(
        "ana",
        "pass",
        "updatePlaylist",
        &format!("playlistId={id}&songIndexToRemove=0"),
    )
    .await;
    let stored = fx.st.db.playlist_songs(id).await.unwrap();
    let names: Vec<_> = stored.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(names, [fx.path_b.as_str()]);

    // Una playlist pública ajena tampoco muestra las pistas ajenas.
    let public = fx
        .st
        .db
        .create_playlist("Admin", "admin", &[fx.path_a.clone(), fx.path_b3.clone()])
        .await
        .unwrap();
    fx.st
        .db
        .update_playlist(public, None, true, None)
        .await
        .unwrap();
    let seen = fx
        .ok("sin", "pass", "getPlaylist", &format!("id={public}"))
        .await;
    assert!(list(&seen, "/playlist/entry").is_empty());
    let seen = fx
        .ok("ana", "pass", "getPlaylist", &format!("id={public}"))
        .await;
    assert_eq!(titles(&seen, "/playlist/entry"), ["T1"]);
    // El dueño (admin) sí ve todas las entradas.
    let seen = fx
        .ok("admin", "pass", "getPlaylist", &format!("id={public}"))
        .await;
    assert_eq!(titles(&seen, "/playlist/entry"), ["T1", "T3"]);
}
