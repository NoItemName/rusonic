//! Integration tests de browse por carpeta de música: musicFolderId en
//! getIndexes/getArtists/getAlbumList2/search3/getRandomSongs, ids de
//! directorio en getIndexes y getMusicDirectory, y campos path/albumId/
//! musicFolderId en las pistas. Usan el router real con `http::Request`
//! directo (sin servidor).

use std::path::PathBuf;

use axum::body::Body;
use axum::http::Request;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use tower::ServiceExt;

const AUTH: &str = "u=admin&p=pass&v=1.16.1&c=test";

fn music_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusonic-folders-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn track(
    root: &str,
    rel: &str,
    artist: Option<&str>,
    album: Option<&str>,
    title: &str,
) -> MediaFile {
    MediaFile {
        path: format!("{root}/{rel}"),
        title: title.into(),
        artist: artist.map(Into::into),
        album: album.map(Into::into),
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: Some(2000),
        size: 1,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: root.into(),
        physical_path: None,
        start_ms: None,
    }
}

/// Dos raíces configuradas y pistas repartidas así: en la raíz A,
/// Queen/Jazz/01 t.mp3 (T1) y Queen/Jazz/02 u.mp3 (T2); en la raíz B,
/// Queen/Live/01 v.mp3 (V1) y solo.mp3 (S1, artista Solo, sin álbum).
///
/// Devuelve (estado, raíz A, raíz B) como texto canónico.
async fn two_roots(name: &str) -> (SubsonicState, String, String) {
    let a = music_dir(&format!("{name}-a"));
    let b = music_dir(&format!("{name}-b"));
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("admin", "pass", Some("testkey"), true)
        .await
        .unwrap();
    let scanner = Scanner::new(&db, &[a, b]).unwrap();
    let ra = scanner.music_dirs()[0].to_string_lossy().into_owned();
    let rb = scanner.music_dirs()[1].to_string_lossy().into_owned();
    let tracks = [
        track(
            &ra,
            "Queen/Jazz/01 t.mp3",
            Some("Queen"),
            Some("Jazz"),
            "T1",
        ),
        track(
            &ra,
            "Queen/Jazz/02 u.mp3",
            Some("Queen"),
            Some("Jazz"),
            "T2",
        ),
        track(
            &rb,
            "Queen/Live/01 v.mp3",
            Some("Queen"),
            Some("Live"),
            "V1",
        ),
        track(&rb, "solo.mp3", Some("Solo"), None, "S1"),
    ];
    db.upsert_media_files(&tracks).await.unwrap();
    let st = SubsonicState {
        db,
        transcoder: Transcoder::new(),
        scanner,
        lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
    };
    (st, ra, rb)
}

async fn get(st: &SubsonicState, uri: &str) -> String {
    // Los títulos de prueba tienen espacios: el request builder exige URI válida.
    let uri = uri.replace(' ', "%20");
    let res = router(st.clone())
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Id de carpeta (hash) de cada raíz, leído de getMusicFolders en orden.
async fn folder_ids(st: &SubsonicState) -> Vec<String> {
    let body = get(st, &format!("/rest/getMusicFolders?{AUTH}")).await;
    body.split(r#"<musicFolder id=""#)
        .skip(1)
        .map(|s| s.split('"').next().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn music_folders_ids_are_stable_hashes_not_positions() {
    let (st, _ra, _rb) = two_roots("mf").await;
    let ids = folder_ids(&st).await;
    assert_eq!(ids.len(), 2, "ids: {ids:?}");
    assert_eq!(ids[0].len(), 16);
    assert!(
        ids[0].chars().all(|c| c.is_ascii_hexdigit()),
        "ids: {ids:?}"
    );
    assert_ne!(ids[0], ids[1]);
    let body = get(&st, &format!("/rest/getMusicFolders?{AUTH}")).await;
    assert!(!body.contains(r#"id="1""#), "got: {body}");
}

#[tokio::test]
async fn get_indexes_artist_ids_are_directory_ids() {
    let (st, _ra, _rb) = two_roots("idx").await;
    let f = folder_ids(&st).await;
    let body = get(&st, &format!("/rest/getIndexes?{AUTH}")).await;
    // Queen tiene más pistas en la raíz A: su carpeta común es Queen/Jazz.
    assert!(
        body.contains(&format!(
            r#"<artist id="{}:Queen/Jazz" name="Queen"/>"#,
            f[0]
        )),
        "got: {body}"
    );
    assert!(body.contains("<indexes ignoredArticles="), "got: {body}");
}

#[tokio::test]
async fn get_indexes_respects_music_folder_id() {
    let (st, _ra, _rb) = two_roots("idxf").await;
    let f = folder_ids(&st).await;
    let in_b = get(
        &st,
        &format!("/rest/getIndexes?{AUTH}&musicFolderId={}", f[1]),
    )
    .await;
    assert!(in_b.contains(r#"name="Queen""#), "got: {in_b}");
    assert!(in_b.contains(r#"name="Solo""#), "got: {in_b}");
    // Queen en B es Queen/Live (su única carpeta allí).
    assert!(
        in_b.contains(&format!(r#"id="{}:Queen/Live""#, f[1])),
        "got: {in_b}"
    );
    let in_a = get(
        &st,
        &format!("/rest/getIndexes?{AUTH}&musicFolderId={}", f[0]),
    )
    .await;
    assert!(!in_a.contains(r#"name="Solo""#), "got: {in_a}");
    let unknown = get(&st, &format!("/rest/getIndexes?{AUTH}&musicFolderId=nope")).await;
    assert!(!unknown.contains("<artist "), "got: {unknown}");
}

#[tokio::test]
async fn get_artists_uses_artists_root_element() {
    let (st, _ra, _rb) = two_roots("arts").await;
    let body = get(&st, &format!("/rest/getArtists?{AUTH}")).await;
    assert!(body.contains("<artists ignoredArticles="), "got: {body}");
    assert!(
        body.contains(r#"<artist id="Queen" name="Queen" albumCount="2"/>"#),
        "got: {body}"
    );
    assert!(
        body.contains(r#"<artist id="Solo" name="Solo" albumCount="1"/>"#),
        "got: {body}"
    );

    // Por carpeta: solo los artistas y los álbumes de esa carpeta.
    let f = folder_ids(&st).await;
    let uri = format!("/rest/getArtists?{AUTH}&musicFolderId=");
    let in_a = get(&st, &format!("{uri}{}", f[0])).await;
    assert!(in_a.contains(r#"albumCount="1""#), "got: {in_a}");
    assert!(!in_a.contains("Solo"), "got: {in_a}");
    let unknown = get(&st, &format!("{uri}nope")).await;
    assert!(!unknown.contains("<artist "), "got: {unknown}");
}

#[tokio::test]
async fn get_music_directory_lists_subfolders_and_songs() {
    let (st, _ra, _rb) = two_roots("md").await;
    let f = folder_ids(&st).await;
    // Raíz A: una subcarpeta (Queen) y ninguna pista directa.
    let root = get(&st, &format!("/rest/getMusicDirectory?{AUTH}&id={}", f[0])).await;
    assert!(root.contains(r#"<directory id=""#), "got: {root}");
    assert!(
        root.contains(&format!(
            r#"<child id="{f0}:Queen" parent="{f0}" title="Queen" isDir="true""#,
            f0 = f[0]
        )),
        "got: {root}"
    );
    // Carpeta Queen/Jazz: dos pistas con path relativo, parent y albumId.
    let jazz = get(
        &st,
        &format!("/rest/getMusicDirectory?{AUTH}&id={}:Queen/Jazz", f[0]),
    )
    .await;
    assert!(jazz.contains(r#"title="T1""#), "got: {jazz}");
    assert!(jazz.contains(r#"title="T2""#), "got: {jazz}");
    assert!(
        jazz.contains(r#"path="Queen/Jazz/01 t.mp3" albumId="album:Queen/Jazz""#),
        "got: {jazz}"
    );
    assert!(
        jazz.contains(&format!(
            r#"parent="{}:Queen/Jazz" musicFolderId="{}""#,
            f[0], f[0]
        )),
        "got: {jazz}"
    );
    // Raíz B: la pista suelta cuelga de la raíz.
    let b = get(&st, &format!("/rest/getMusicDirectory?{AUTH}&id={}", f[1])).await;
    assert!(b.contains(r#"title="S1""#), "got: {b}");
    assert!(b.contains(&format!(r#"parent="{}""#, f[1])), "got: {b}");
}

#[tokio::test]
async fn get_music_directory_errors() {
    let (st, _ra, _rb) = two_roots("mde").await;
    let f = folder_ids(&st).await;
    let missing = get(&st, &format!("/rest/getMusicDirectory?{AUTH}")).await;
    assert!(missing.contains(r#"code="10""#), "got: {missing}");
    let unknown_folder = get(&st, &format!("/rest/getMusicDirectory?{AUTH}&id=0000")).await;
    assert!(
        unknown_folder.contains(r#"code="70""#),
        "got: {unknown_folder}"
    );
    let no_dir = get(
        &st,
        &format!("/rest/getMusicDirectory?{AUTH}&id={}:Nada/Aqui", f[0]),
    )
    .await;
    assert!(no_dir.contains(r#"code="70""#), "got: {no_dir}");
}

#[tokio::test]
async fn get_artist_accepts_directory_id() {
    let (st, _ra, _rb) = two_roots("art-dir").await;
    let f = folder_ids(&st).await;
    // Da igual que sea la carpeta del artista o la de su álbum.
    for dir in ["Queen", "Queen/Jazz"] {
        let id = format!("{}:{dir}", f[0]);
        let body = get(&st, &format!("/rest/getArtist?{AUTH}&id={id}")).await;
        assert!(
            body.contains(&format!(r#"<artist id="{id}" name="Queen">"#)),
            "got: {body}"
        );
        assert_eq!(body.matches("<album ").count(), 1, "got: {body}");
        let album = r#"<album id="album:Queen/Jazz" name="Jazz""#;
        assert!(body.contains(album), "got: {body}");
        assert!(body.contains(r#"songCount="2""#), "got: {body}");
    }
    // Una raíz mezcla artistas (y una pista sin álbum): el nombre es el suyo.
    let body = get(&st, &format!("/rest/getArtist?{AUTH}&id={}", f[1])).await;
    assert!(!body.contains(r#"name="Queen""#), "got: {body}");
    for id in ["album:Queen/Live", "album:Solo/S1"] {
        let album = format!(r#"<album id="{id}""#);
        assert!(body.contains(&album), "got: {body}");
    }
    let body = get(&st, &format!("/rest/getArtist?{AUTH}&id={}:Nada", f[0])).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn get_album_list2_respects_music_folder_id() {
    let (st, _ra, _rb) = two_roots("al2").await;
    let f = folder_ids(&st).await;
    let in_b = get(
        &st,
        &format!(
            "/rest/getAlbumList2?{AUTH}&type=alphabeticalByName&musicFolderId={}",
            f[1]
        ),
    )
    .await;
    assert!(in_b.contains(r#"name="Live""#), "got: {in_b}");
    assert!(!in_b.contains(r#"name="Jazz""#), "got: {in_b}");
    let unknown = get(
        &st,
        &format!("/rest/getAlbumList2?{AUTH}&type=alphabeticalByName&musicFolderId=zz"),
    )
    .await;
    assert!(!unknown.contains("<album "), "got: {unknown}");
}

#[tokio::test]
async fn search3_respects_music_folder_id() {
    let (st, _ra, _rb) = two_roots("s3").await;
    let f = folder_ids(&st).await;
    let all = get(&st, &format!("/rest/search3?{AUTH}&query=T1")).await;
    assert!(all.contains("<searchResult3"), "got: {all}");
    assert!(all.contains(r#"totalHits="1""#), "got: {all}");
    let in_b = get(
        &st,
        &format!("/rest/search3?{AUTH}&query=T1&musicFolderId={}", f[1]),
    )
    .await;
    assert!(in_b.contains(r#"totalHits="0""#), "got: {in_b}");
    let v = get(
        &st,
        &format!("/rest/search3?{AUTH}&query=V1&musicFolderId={}", f[1]),
    )
    .await;
    assert!(v.contains(r#"totalHits="1""#), "got: {v}");
}

#[tokio::test]
async fn get_random_songs_respects_music_folder_id_and_size() {
    let (st, _ra, _rb) = two_roots("rnd").await;
    let f = folder_ids(&st).await;
    let body = get(
        &st,
        &format!("/rest/getRandomSongs?{AUTH}&size=10&musicFolderId={}", f[1]),
    )
    .await;
    assert!(body.contains("<randomSongs>"), "got: {body}");
    assert!(body.contains(r#"title="V1""#), "got: {body}");
    assert!(body.contains(r#"title="S1""#), "got: {body}");
    assert!(!body.contains(r#"title="T1""#), "got: {body}");
    let one = get(&st, &format!("/rest/getRandomSongs?{AUTH}&size=1")).await;
    assert_eq!(one.matches("<song ").count(), 1, "got: {one}");
}

#[tokio::test]
async fn get_song_includes_relative_path_and_folder() {
    let (st, ra, _rb) = two_roots("gs").await;
    let f = folder_ids(&st).await;
    let uri = format!("/rest/getSong?{AUTH}&id={ra}/Queen/Jazz/01 t.mp3");
    let body = get(&st, &uri).await;
    assert!(
        body.contains(r#"path="Queen/Jazz/01 t.mp3""#),
        "got: {body}"
    );
    assert!(
        body.contains(&format!(r#"musicFolderId="{}""#, f[0])),
        "got: {body}"
    );
}
