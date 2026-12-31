//! getLyrics vía HTTP.

mod common;

use common::{body_of, browse_state, get_st, media_at, music_dir, AUTH};

#[tokio::test]
async fn get_lyrics_without_params_is_code_10() {
    let st = browse_state("lyrics-10").await;
    let body = body_of(get_st(&format!("/rest/getLyrics?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn get_lyrics_unknown_id_is_code_70() {
    let st = browse_state("lyrics-70").await;
    let body = body_of(get_st(&format!("/rest/getLyrics?{AUTH}&id=/no.mp3"), st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn get_lyrics_no_lyrics_file_returns_empty() {
    let st = browse_state("lyrics-empty").await;
    let body = body_of(
        get_st(
            &format!("/rest/getLyrics?{AUTH}&id=/m/Queen/Jazz/01%20t.mp3"),
            st,
        )
        .await,
    )
    .await;
    assert!(
        body.contains(r#"<lyrics artist="Queen" title="T1"/>"#),
        "got: {body}"
    );
}

#[tokio::test]
async fn get_lyrics_reads_lrc_next_to_track() {
    let st = browse_state("lyrics-lrc").await;
    let dir = music_dir("lyrics-lrc");
    let file = dir.join("cancion.mp3");
    std::fs::write(&file, b"audio").unwrap();
    std::fs::write(
        dir.join("cancion.lrc"),
        b"[00:01.00]Hola\n[00:02.00]mundo\n",
    )
    .unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let body =
        body_of(get_st(&format!("/rest/getLyrics?{AUTH}&id={}", file.display()), st).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert!(body.contains("Hola\nmundo"), "got: {body}");
    assert!(!body.contains("00:01"), "got: {body}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn get_lyrics_falls_back_to_txt() {
    let st = browse_state("lyrics-txt").await;
    let dir = music_dir("lyrics-txt");
    let file = dir.join("cancion.mp3");
    std::fs::write(&file, b"audio").unwrap();
    std::fs::write(dir.join("cancion.txt"), b"letra simple\n").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let body =
        body_of(get_st(&format!("/rest/getLyrics?{AUTH}&id={}", file.display()), st).await).await;
    assert!(body.contains("letra simple"), "got: {body}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn get_lyrics_by_artist_and_title() {
    let st = browse_state("lyrics-at").await;
    let dir = music_dir("lyrics-at");
    let file = dir.join("Z9.mp3");
    std::fs::write(&file, b"audio").unwrap();
    std::fs::write(dir.join("Z9.txt"), b"de Queen\n").unwrap();
    let mut mf = media_at(&file);
    mf.title = "Z9".into();
    mf.artist = Some("Queen".into());
    st.db.upsert_media_file(&mf).await.unwrap();

    let body = body_of(
        get_st(
            &format!("/rest/getLyrics?{AUTH}&artist=Queen&title=Z9"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains("de Queen"), "got: {body}");
    // Búsqueda sin match: lyrics vacío sin error.
    let body =
        body_of(get_st(&format!("/rest/getLyrics?{AUTH}&artist=X&title=nope"), st).await).await;
    assert!(body.contains(r#"<lyrics artist="X""#), "got: {body}");
    let _ = std::fs::remove_dir_all(&dir);
}
