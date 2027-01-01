//! Integration test de `size` en getCoverArt.

use std::process::Command;

use axum::body::Body;
use axum::http::Request;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use tower::ServiceExt;

/// Ancho y alto de un JPEG, según su cabecera.
fn jpeg_size(bytes: &[u8]) -> (u16, u16) {
    let mut at = 2;
    loop {
        let word = |i: usize| u16::from_be_bytes([bytes[i], bytes[i + 1]]);
        if let 0xc0..=0xc2 = bytes[at + 1] {
            return (word(at + 7), word(at + 5));
        }
        at += 2 + usize::from(word(at + 2));
    }
}

#[tokio::test]
async fn size_returns_a_smaller_copy() {
    let dir = std::env::temp_dir().join(format!("rusonic-cover-size-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=800x400"])
        .args(["-frames:v", "1", "-y"])
        .arg(dir.join("cover.jpg"))
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("ffmpeg no disponible: test de size salteado");
        return;
    }

    let db = Db::open_in_memory().await.unwrap();
    db.create_user("ana", "secreto", None, false).await.unwrap();
    let root = dir.to_string_lossy().into_owned();
    db.sync_folders(std::slice::from_ref(&root)).await.unwrap();
    db.set_user_folders("ana", &[rusonic_db::folder_id(&root)])
        .await
        .unwrap();
    let song = MediaFile {
        path: dir.join("t.mp3").to_string_lossy().into_owned(),
        title: "Tema".into(),
        artist: None,
        album: None,
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: None,
        size: 1,
        mtime: 1,
        format: "mp3".into(),
        root: root.clone(),
        physical_path: None,
        start_ms: None,
    };
    std::fs::write(&song.path, b"x").unwrap();
    db.upsert_media_file(&song).await.unwrap();
    let app = router(SubsonicState {
        scanner: Scanner::new(&db, std::slice::from_ref(&dir)).unwrap(),
        transcoder: Transcoder::new(),
        db,
        lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
    });

    // Los inválidos son como si no vinieran.
    for (size, expected) in [
        ("&size=300", (512, 256)),
        ("&size=5000", (800, 400)),
        ("", (800, 400)),
        ("&size=0", (800, 400)),
        ("&size=-1", (800, 400)),
        ("&size=grande", (800, 400)),
    ] {
        let auth = "u=ana&p=secreto&v=1.16.1&c=test";
        let uri = format!("/rest/getCoverArt?{auth}&id={}{size}", song.path);
        let req = Request::get(uri).body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.headers()["content-type"], "image/jpeg", "{size}");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(jpeg_size(&bytes), expected, "{size}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
