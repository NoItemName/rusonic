//! stream/download vía HTTP: entrega del original, Range y transcode.

mod common;

use axum::http::StatusCode;
use common::{body_of, browse_state, get_range, get_st, media_at, music_dir, wav_bytes, AUTH};

#[tokio::test]
async fn stream_without_id_is_code_10() {
    let st = browse_state("stream-10").await;
    let body = body_of(get_st(&format!("/rest/stream?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn stream_unknown_path_is_code_70() {
    let st = browse_state("stream-70").await;
    let body = body_of(get_st(&format!("/rest/stream?{AUTH}&id=/no/existe.mp3"), st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn stream_row_without_file_is_code_70() {
    let st = browse_state("stream-gone").await;
    // Fila en DB pero el archivo no existe en disco.
    st.db
        .upsert_media_file(&media_at(std::path::Path::new("/no/existe.mp3")))
        .await
        .unwrap();
    let body = body_of(get_st(&format!("/rest/stream?{AUTH}&id=/no/existe.mp3"), st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn stream_serves_file_bytes_with_content_type() {
    let st = browse_state("stream-ok").await;
    let dir = music_dir("stream-ok");
    let file = dir.join("01t.mp3");
    std::fs::write(&file, b"ID3fake123").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_st(&format!("/rest/stream?{AUTH}&id={}", file.display()), st).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-type"],
        "audio/mpeg",
        "got: {:?}",
        res.headers()
    );
    assert_eq!(res.headers()["content-length"], "10");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"ID3fake123");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn download_sets_attachment_disposition() {
    let st = browse_state("download-ok").await;
    let dir = music_dir("download-ok");
    let file = dir.join("cancion.mp3");
    std::fs::write(&file, b"audio-data").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_st(&format!("/rest/download?{AUTH}&id={}", file.display()), st).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-disposition"],
        r#"attachment; filename="cancion.mp3""#
    );
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"audio-data");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_range_returns_partial_content() {
    let st = browse_state("stream-range").await;
    let dir = music_dir("stream-range");
    let file = dir.join("t.mp3");
    std::fs::write(&file, b"ID3fake123").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_range(
        &format!("/rest/stream?{AUTH}&id={}", file.display()),
        "bytes=2-4",
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()["content-length"], "3");
    assert_eq!(res.headers()["content-range"], "bytes 2-4/10");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"3fa");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_range_suffix_returns_last_bytes() {
    let st = browse_state("stream-suffix").await;
    let dir = music_dir("stream-suffix");
    let file = dir.join("t.mp3");
    std::fs::write(&file, b"ID3fake123").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_range(
        &format!("/rest/stream?{AUTH}&id={}", file.display()),
        "bytes=-4",
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()["content-range"], "bytes 6-9/10");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"e123");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_unsatisfiable_range_is_416() {
    let st = browse_state("stream-416").await;
    let dir = music_dir("stream-416");
    let file = dir.join("t.mp3");
    std::fs::write(&file, b"ID3fake123").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_range(
        &format!("/rest/stream?{AUTH}&id={}", file.display()),
        "bytes=99-",
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(res.headers()["content-range"], "bytes */10");
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&body).contains("file size: 10"),
        "got: {body:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_multi_range_returns_multipart_body() {
    let st = browse_state("stream-multi").await;
    let dir = music_dir("stream-multi");
    let file = dir.join("t.mp3");
    std::fs::write(&file, b"ID3fake123").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_range(
        &format!("/rest/stream?{AUTH}&id={}", file.display()),
        "bytes=0-1,6-9",
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    let ctype = res.headers()["content-type"].to_str().unwrap().to_owned();
    assert!(
        ctype.starts_with("multipart/byteranges; boundary="),
        "got: {ctype}"
    );
    // Extraer el boundary del header.
    let boundary = ctype
        .strip_prefix("multipart/byteranges; boundary=")
        .unwrap()
        .to_owned();
    let expected_len = res
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        expected_len,
        bytes.len().to_string(),
        "content-length debe coincidir con el cuerpo"
    );
    let body = String::from_utf8_lossy(&bytes);
    let sep = format!("--{boundary}\r\n");
    // Dos partes, cada una con su Content-Type y Content-Range.
    assert!(body.contains("Content-Type: audio/mpeg"), "got: {body}");
    assert!(body.contains("Content-Range: bytes 0-1/10"), "got: {body}");
    assert!(body.contains("Content-Range: bytes 6-9/10"), "got: {body}");
    // Los bytes de cada rango, en orden. El split no matchea el cierre
    // (`--boundary--`), así que quedan 3 pedazos: preámbulo, parte 1, parte 2.
    let chunks: Vec<&str> = body.split(sep.as_str()).collect();
    assert_eq!(chunks.len(), 3, "got: {body}");
    assert!(chunks[0].is_empty());
    assert!(chunks[1].contains("ID"), "got: {body}"); // bytes 0-1
    assert!(chunks[2].contains("e123"), "got: {body}"); // bytes 6-9
    assert!(
        chunks[2].contains(format!("--{boundary}--").as_str()),
        "got: {body}"
    ); // cierre
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_multi_range_drops_unsatisfiable_part() {
    let st = browse_state("stream-multi-part").await;
    let dir = music_dir("stream-multi-part");
    let file = dir.join("t.mp3");
    std::fs::write(&file, b"ID3fake123").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    // Un rango válido + uno insatisfiable: la lista queda con uno ->
    // 206 simple (no multipart).
    let res = get_range(
        &format!("/rest/stream?{AUTH}&id={}", file.display()),
        "bytes=2-4,999-",
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()["content-range"], "bytes 2-4/10");
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"3fa");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_unsupported_format_is_code_10() {
    let st = browse_state("stream-fmt-bad").await;
    let body = body_of(
        get_st(
            &format!("/rest/stream?{AUTH}&id=/m/Queen/Jazz/01%20t.mp3&format=xyz"),
            st,
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn stream_transcodes_wav_to_mp3_via_ffmpeg() {
    let st = browse_state("stream-tc").await;
    let dir = music_dir("stream-tc");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.wav");
    std::fs::write(&file, wav_bytes()).unwrap();
    let mut mf = media_at(&file);
    mf.format = "wav".into();
    st.db.upsert_media_file(&mf).await.unwrap();

    let res = get_st(
        &format!("/rest/stream?{AUTH}&id={}&format=mp3", file.display()),
        st,
    )
    .await;
    if res.headers()["content-type"] == "application/xml" {
        // ffmpeg no disponible en esta máquina: el handler degrada.
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains("transcoding is not available"),
            "got: {body:?}"
        );
    } else {
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "audio/mpeg");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let ok = bytes.starts_with(b"ID3")
            || (bytes.len() > 1 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0);
        assert!(ok, "salida no parece mp3 ({} bytes)", bytes.len());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_over_max_bitrate_is_converted_to_opus() {
    let st = browse_state("stream-max").await;
    if !st.transcoder.available() {
        eprintln!("ffmpeg no disponible: test salteado");
        return;
    }
    let dir = music_dir("stream-max");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.wav");
    std::fs::write(&file, wav_bytes()).unwrap();
    let mut mf = media_at(&file);
    mf.format = "wav".into();
    mf.duration_ms = None; // no se sabe el bitrate: gana el límite
    st.db.upsert_media_file(&mf).await.unwrap();

    for (endpoint, extra, mime) in [
        ("stream", "&maxBitRate=64", "audio/ogg"),
        ("stream", "&maxBitRate=64&format=wav", "audio/ogg"),
        ("stream", "&maxBitRate=64&format=mp3", "audio/mpeg"),
        ("stream", "&maxBitRate=64&format=raw", "audio/wav"),
        ("stream", "&maxBitRate=0", "audio/wav"),
        ("stream", "&maxBitRate=nada", "audio/wav"),
        ("download", "&maxBitRate=64", "audio/wav"),
    ] {
        let uri = format!("/rest/{endpoint}?{AUTH}&id={}{extra}", file.display());
        let res = get_st(&uri, st.clone()).await;
        assert_eq!(res.headers()["content-type"], mime, "{endpoint}{extra}");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await;
        let bytes = bytes.unwrap();
        match mime {
            "audio/ogg" => assert!(bytes.starts_with(b"OggS"), "{extra}"),
            "audio/wav" => assert_eq!(bytes, wav_bytes(), "{extra}"),
            _ => assert!(!bytes.is_empty(), "{extra}"),
        }
    }

    // El archivo ya no está: mismo código que con el original.
    std::fs::remove_file(&file).unwrap();
    let uri = format!("/rest/stream?{AUTH}&id={}&maxBitRate=64", file.display());
    let body = body_of(get_st(&uri, st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn stream_format_same_as_native_serves_original() {
    let st = browse_state("stream-native-fmt").await;
    let dir = music_dir("stream-native-fmt");
    let file = dir.join("t.mp3");
    std::fs::write(&file, b"ID3fake123").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let res = get_st(
        &format!("/rest/stream?{AUTH}&id={}&format=mp3", file.display()),
        st,
    )
    .await;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"ID3fake123");
    let _ = std::fs::remove_dir_all(&dir);
}
