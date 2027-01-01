//! Harness compartido de los integration tests de rusonic-subsonic.

#![allow(dead_code)]

use axum::body::Body;
use axum::http::Request;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use std::path::{Path, PathBuf};
use tower::ServiceExt;

pub fn music_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusonic-sub-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub async fn state(name: &str) -> SubsonicState {
    let dir = music_dir(name);
    state_with_dir(dir).await
}

/// Estado con un usuario `admin`/`pass` (api key `testkey`) listo para usar.
pub async fn state_with_dir(dir: std::path::PathBuf) -> SubsonicState {
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("admin", "pass", Some("testkey"), true)
        .await
        .unwrap();
    SubsonicState {
        // Clone comparte el mismo pool: `st.db` sigue viendo la misma DB.
        db: db.clone(),
        transcoder: Transcoder::new(),
        scanner: Scanner::new(&db, &[dir]).unwrap(),
        lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
    }
}

/// Query de autenticación válido (u + p + v + c obligatorios).
pub const AUTH: &str = "u=admin&p=pass&v=1.16.1&c=test";

pub async fn get(uri: &str) -> axum::response::Response {
    router(state("t").await)
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

pub async fn body_of(res: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Estado con dos artistas indexados para los tests de browse.
pub async fn browse_state(name: &str) -> SubsonicState {
    let st = state(name).await;
    // Raíz ficticia "/m" (no configurada): basta para getIndexes sin filtro.
    let tracks = [
        MediaFile {
            path: "/m/Queen/Jazz/01 t.mp3".into(),
            title: "T1".into(),
            artist: Some("Queen".into()),
            album: Some("Jazz".into()),
            album_artist: None,
            track: Some(1),
            disc: Some(1),
            year: Some(1975),
            genre: Some("Rock".into()),
            duration_ms: Some(3000),
            size: 10,
            mtime: 1_700_000_000,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        },
        MediaFile {
            path: "/m/Queen/Jazz/02 u.mp3".into(),
            title: "T2".into(),
            artist: Some("Queen".into()),
            album: Some("Jazz".into()),
            album_artist: None,
            track: Some(2),
            disc: Some(1),
            year: Some(1975),
            genre: Some("Rock".into()),
            duration_ms: Some(2000),
            size: 10,
            mtime: 1_700_000_000,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        },
        MediaFile {
            path: "/m/ABBA/Hits/01 v.mp3".into(),
            title: "V1".into(),
            artist: Some("ABBA".into()),
            album: Some("Hits".into()),
            album_artist: None,
            track: Some(1),
            disc: Some(1),
            year: Some(1980),
            genre: None,
            duration_ms: None,
            size: 10,
            mtime: 1_700_000_000,
            format: "flac".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        },
    ];
    st.db.upsert_media_files(&tracks).await.unwrap();
    st
}

/// Estado con un artista que empieza con dígito y un álbum sin año.
pub async fn weird_state(name: &str) -> SubsonicState {
    let st = state(name).await;
    let mf = MediaFile {
        path: "/m/1999/Purple/01 p.mp3".into(),
        title: "P1".into(),
        artist: Some("1999".into()),
        album: Some("Purple".into()),
        album_artist: None,
        track: Some(1),
        disc: None,
        year: None,
        genre: None,
        duration_ms: None,
        size: 10,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: "/m".into(),
        physical_path: None,
        start_ms: None,
    };
    st.db.upsert_media_file(&mf).await.unwrap();
    st
}

pub async fn get_st(uri: &str, st: SubsonicState) -> axum::response::Response {
    router(st)
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

pub fn media_at(path: &Path) -> MediaFile {
    MediaFile {
        path: path.display().to_string(),
        title: "T".into(),
        artist: None,
        album: None,
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: None,
        size: 11,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: "/m".into(),
        physical_path: None,
        start_ms: None,
    }
}

/// Petición con header Range (los tests de stream usan esto).
pub async fn get_range(uri: &str, range: &str, st: SubsonicState) -> axum::response::Response {
    router(st)
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(axum::http::header::RANGE, range)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// WAV PCM mono 16-bit de 1s a 8kHz (a mano, sin ffmpeg).
pub fn wav_bytes() -> Vec<u8> {
    let samples: Vec<i16> = (0..8000).map(|i| ((i % 100) as i16) * 100).collect();
    let data_len = (samples.len() * 2) as u32;
    let mut v = Vec::new();
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&8000u32.to_le_bytes());
    v.extend_from_slice(&16000u32.to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in &samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// Percent-encode mínimo para paths con espacios en las queries.
pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
