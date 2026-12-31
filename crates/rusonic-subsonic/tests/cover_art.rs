//! getCoverArt vía HTTP.

mod common;

use axum::http::StatusCode;
use common::{body_of, browse_state, get_st, media_at, music_dir, AUTH};

#[tokio::test]
async fn cover_art_missing_id_is_code_10() {
    let st = browse_state("cover-10").await;
    let body = body_of(get_st(&format!("/rest/getCoverArt?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn cover_art_unknown_id_is_code_70() {
    let st = browse_state("cover-70").await;
    let body = body_of(get_st(&format!("/rest/getCoverArt?{AUTH}&id=/no/existe"), st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn cover_art_no_image_on_disk_is_code_70() {
    let st = browse_state("cover-noimg").await;
    let dir = music_dir("cover-noimg");
    let file = dir.join("pista.mp3");
    std::fs::write(&file, b"audio").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let body = body_of(
        get_st(
            &format!("/rest/getCoverArt?{AUTH}&id={}", file.display()),
            st,
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cover_art_serves_jpeg_from_track_dir() {
    let st = browse_state("cover-ok").await;
    let dir = music_dir("cover-ok");
    let file = dir.join("pista.mp3");
    let img = dir.join("cover.jpg");
    std::fs::write(&file, b"audio").unwrap();
    std::fs::write(&img, b"\xff\xd8fake-jpeg").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_st(
        &format!("/rest/getCoverArt?{AUTH}&id={}", file.display()),
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/jpeg");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"\xff\xd8fake-jpeg");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cover_art_serves_png_and_reads_bytes() {
    let st = browse_state("cover-png").await;
    let dir = music_dir("cover-png");
    let file = dir.join("pista.mp3");
    let img = dir.join("anything.png");
    std::fs::write(&file, b"audio").unwrap();
    std::fs::write(&img, b"\x89PNGfake").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_st(
        &format!("/rest/getCoverArt?{AUTH}&id={}", file.display()),
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "image/png");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cover_art_serves_webp_and_gif() {
    // Firmas reconocibles por `Cover::from_bytes` (el mime sale del
    // contenido, no de la extensión).
    let webp = [b"RIFF".as_slice(), &0u32.to_le_bytes(), b"WEBP".as_slice()].concat();
    let gif = b"GIF89a\x00\x00\x00".to_vec();
    for (name, bytes, mime) in [
        ("cover.webp", webp, "image/webp"),
        ("cover.gif", gif, "image/gif"),
    ] {
        let st = browse_state(&format!("cover-{name}")).await;
        let dir = music_dir(&format!("cover-{name}"));
        let file = dir.join("pista.mp3");
        let img = dir.join(name);
        std::fs::write(&file, b"audio").unwrap();
        std::fs::write(&img, &bytes).unwrap();
        st.db.upsert_media_file(&media_at(&file)).await.unwrap();

        let res = get_st(
            &format!("/rest/getCoverArt?{AUTH}&id={}", file.display()),
            st,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK, "{name}");
        assert_eq!(res.headers()["content-type"], mime, "{name}");
        let served = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&served[..], &bytes[..], "{name}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[tokio::test]
async fn cover_art_falls_back_to_the_embedded_picture() {
    let st = browse_state("cover-embedded").await;
    let dir = music_dir("cover-embedded");
    let file = dir.join("pista.mp3");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=1"])
        .args(["-f", "lavfi", "-i", "color=red:s=16x16", "-map", "0"])
        .args(["-map", "1", "-frames:v", "1", "-c:v", "png"])
        .args(["-disposition:v", "attached_pic", "-y"])
        .arg(&file)
        .status();
    if made.is_ok_and(|s| s.success()) {
        let song = media_at(&file);
        st.db.upsert_media_file(&song).await.unwrap();
        // Por pista y por álbum (sin tag de álbum, su nombre es el título).
        let album = "album:Desconocido/T";
        for id in [song.path, album.to_string()] {
            let uri = format!("/rest/getCoverArt?{AUTH}&id={id}");
            let res = get_st(&uri, st.clone()).await;
            assert_eq!(res.headers()["content-type"], "image/png", "{id}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
