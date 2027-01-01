//! Integration tests de pistas virtuales de cues: la portada y la letra se
//! resuelven contra el archivo físico (el id `#NN` no existe en disco) y el
//! stream sale SIEMPRE transcodeado desde el offset del cue.
//!
//! El fixture necesita ffmpeg real (FLAC + cover); sin él los tests se
//! saltean (patrón de `cover_size.rs`).

mod common;

use std::path::PathBuf;
use std::process::Command;

use rusonic_subsonic::SubsonicState;

/// Dir con un FLAC real de 10s, un cue de 2 pistas de 5s, cover.jpg y una
/// letra junto al físico. `None` si ffmpeg no está.
fn fixture(name: &str) -> Option<PathBuf> {
    let dir = common::music_dir(name);
    let album = dir.join("A/Album");
    std::fs::create_dir_all(&album).unwrap();

    let audio = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=10",
        ])
        .args(["-y"])
        .arg(album.join("album.flac"))
        .status();
    let cover = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=400x400"])
        .args(["-frames:v", "1", "-y"])
        .arg(album.join("cover.jpg"))
        .status();
    if !audio.is_ok_and(|s| s.success()) || !cover.is_ok_and(|s| s.success()) {
        eprintln!("ffmpeg no disponible: test de pista virtual salteado");
        std::fs::remove_dir_all(&dir).ok();
        return None;
    }

    std::fs::write(
        album.join("album.cue"),
        "FILE \"album.flac\" FLAC\n\
         TRACK 01 AUDIO\n  INDEX 01 00:00:00\n\
         TRACK 02 AUDIO\n  INDEX 01 00:05:00\n",
    )
    .unwrap();
    // La letra vive en la carpeta del físico, no junto al id virtual.
    std::fs::write(album.join("album.lrc"), "[00:00.00]hello cue\n").unwrap();
    Some(dir)
}

/// Estado escaneado con el fixture de `name`.
async fn scanned(name: &str) -> Option<SubsonicState> {
    let dir = fixture(name)?;
    let st = common::state_with_dir(dir).await;
    st.scanner.scan().await.unwrap();
    Some(st)
}

/// Id virtual de la pista 2, con `%23` (un `#` crudo cortaría la query).
fn track2_id(dir: &std::path::Path) -> String {
    let path = dir.join("A/Album/album.flac#02");
    format!("id={}", common::urlencode(&path.to_string_lossy()))
}

#[tokio::test]
async fn cover_art_resolves_virtual_track_via_physical_path() {
    let Some(st) = scanned("cue-cover").await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("rusonic-sub-cue-cover-{}", std::process::id()));
    let uri = format!(
        "/rest/getCoverArt?{}&{}&size=200",
        common::AUTH,
        track2_id(&dir)
    );
    let res = common::get_st(&uri, st).await;
    assert_eq!(res.status(), axum::http::StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/jpeg");
}

#[tokio::test]
async fn lyrics_are_read_from_the_physical_path_folder() {
    let Some(st) = scanned("cue-lyrics").await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("rusonic-sub-cue-lyrics-{}", std::process::id()));
    let uri = format!("/rest/getLyrics?{}&{}", common::AUTH, track2_id(&dir));
    let res = common::get_st(&uri, st).await;
    assert_eq!(res.status(), axum::http::StatusCode::OK);
    let body = common::body_of(res).await;
    assert!(body.contains("hello cue"), "got: {body}");
}

/// Duración en segundos de un archivo, decodificándolo entero (ffprobe no
/// sirve para un remux FLAC: el STREAMINFO hereda el total del original).
fn decode_duration(path: &std::path::Path) -> f64 {
    let out = Command::new("ffmpeg")
        .args(["-v", "info", "-i"])
        .arg(path)
        .arg("-f")
        .arg("null")
        .args(["-"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err.lines().rev().find(|l| l.contains("time=")).unwrap();
    let t = line
        .split("time=")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let hms: Vec<&str> = t.split(':').collect();
    hms[0].parse::<f64>().unwrap() * 3600.0
        + hms[1].parse::<f64>().unwrap() * 60.0
        + hms[2].parse::<f64>().unwrap()
}

#[tokio::test]
async fn stream_virtual_track_transcodes_from_the_cue_offset() {
    let Some(st) = scanned("cue-stream").await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("rusonic-sub-cue-stream-{}", std::process::id()));
    let auth = common::AUTH;

    // Pista 2 (empieza en 5s del físico): el mp3 servido debe durar ~5s,
    // no los 10s del álbum entero.
    let uri = format!(
        "/rest/stream?{auth}&{}&format=mp3&maxBitRate=128",
        track2_id(&dir)
    );
    let res = common::get_st(&uri, st.clone()).await;
    assert_eq!(res.status(), axum::http::StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "audio/mpeg");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(!bytes.is_empty());
    let tmp = std::env::temp_dir().join("rusonic-cue-track2.mp3");
    std::fs::write(&tmp, &bytes).unwrap();
    let dur = decode_duration(&tmp);
    std::fs::remove_file(&tmp).ok();
    assert!(
        (4.0..6.5).contains(&dur),
        "la pista debe durar ~5s (track 2 del cue), got {dur}s"
    );

    // Sin pedir formato: nunca salen bytes crudos; remux al propio
    // contenedor (flac) desde el offset, también ~5s.
    let uri = format!("/rest/stream?{auth}&{}", track2_id(&dir));
    let res = common::get_st(&uri, st).await;
    assert_eq!(res.status(), axum::http::StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "audio/flac");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let tmp = std::env::temp_dir().join("rusonic-cue-track2.flac");
    std::fs::write(&tmp, &bytes).unwrap();
    let dur = decode_duration(&tmp);
    std::fs::remove_file(&tmp).ok();
    assert!(
        (4.0..6.5).contains(&dur),
        "el remux debe durar ~5s, got {dur}s"
    );
}
