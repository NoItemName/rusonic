//! getLyrics / getLyricsBySongId vía HTTP, incluida la caché LRCLIB.

mod common;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusonic_db::{CachedLyrics, LyricsStatus};
use rusonic_subsonic::{
    LrcTransport, LrclibClient, SubsonicState, TransportFuture, TransportReply,
};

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

// ---------------------------------------------------------------------------
// LRCLIB (transporte falso guionado, sin red)

/// Transporte LRCLIB falso: respuestas en orden y registro de llamadas.
#[derive(Debug, Clone, Default)]
struct FakeLrc {
    replies: Arc<Mutex<VecDeque<TransportReply>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

impl FakeLrc {
    fn new(replies: Vec<TransportReply>) -> Self {
        Self {
            replies: Arc::new(Mutex::new(replies.into())),
            ..Self::default()
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl LrcTransport for FakeLrc {
    fn get(&self, url: String) -> TransportFuture<'_> {
        self.calls.lock().unwrap().push(url);
        let reply = self.replies.lock().unwrap().pop_front();
        Box::pin(async move {
            reply.ok_or_else(|| {
                rusonic_subsonic::LrclibError::Transport("fake sin respuestas".into())
            })
        })
    }
}

fn reply(status: u16, body: &str) -> TransportReply {
    TransportReply {
        status,
        retry_after: Some(Duration::ZERO),
        body: body.to_string(),
    }
}

const FOUND_BODY: &str = r#"{"id":7,"trackName":"T1","artistName":"Queen","albumName":"Jazz",
    "duration":3,"instrumental":false,"plainLyrics":"hola\nmundo",
    "syncedLyrics":"[00:01.00] hola\n[00:02.00] mundo"}"#;

const TRACK_URL: &str =
    "/rest/getLyricsBySongId?u=admin&p=pass&v=1.16.1&c=test&id=/m/Queen/Jazz/01%20t.mp3";

async fn state_with_fake(name: &str, fake: FakeLrc) -> SubsonicState {
    let mut st = browse_state(name).await;
    st.lrclib = Arc::new(LrclibClient::with_transport(
        Arc::new(fake),
        "https://lrclib.net",
        Duration::ZERO,
    ));
    st
}

#[tokio::test]
async fn by_song_id_fetches_from_lrclib_once_then_serves_from_db() {
    let fake = FakeLrc::new(vec![reply(200, FOUND_BODY)]);
    let st = state_with_fake("lyrics-fetch", fake.clone()).await;

    let body = body_of(get_st(TRACK_URL, st.clone()).await).await;
    assert!(
        body.contains(r#"<structuredLyrics artist="Queen" title="T1">"#),
        "got: {body}"
    );
    assert!(
        body.contains(r#"<line start="1000" end="2000">hola</line>"#),
        "got: {body}"
    );
    assert!(
        body.contains(r#"<line start="2000" end="3000">mundo</line>"#),
        "got: {body}"
    );
    // La consulta salió con título/artista/álbum/duración de la pista.
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "calls: {calls:?}");
    assert!(calls[0].contains("track_name=T1"), "url: {}", calls[0]);
    assert!(calls[0].contains("artist_name=Queen"), "url: {}", calls[0]);
    assert!(calls[0].contains("album_name=Jazz"), "url: {}", calls[0]);
    assert!(calls[0].contains("duration=3"), "url: {}", calls[0]);

    // Quedó cacheada en la DB como encontrada.
    let cached = st
        .db
        .lyrics_by_path("/m/Queen/Jazz/01 t.mp3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.status, LyricsStatus::Found);
    assert_eq!(cached.lrclib_id, Some(7));
    assert!(cached.synced_lyrics.unwrap().contains("[00:01.00]"));

    // El segundo pedido sale de la DB: cero llamadas nuevas a la API.
    let body = body_of(get_st(TRACK_URL, st).await).await;
    assert!(body.contains(">hola</line>"), "got: {body}");
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn legacy_get_lyrics_also_uses_the_lrclib_cache() {
    let fake = FakeLrc::new(vec![reply(200, FOUND_BODY)]);
    let st = state_with_fake("lyrics-legacy-fetch", fake.clone()).await;
    let url = "/rest/getLyrics?u=admin&p=pass&v=1.16.1&c=test&id=/m/Queen/Jazz/01%20t.mp3";
    let body = body_of(get_st(url, st).await).await;
    assert!(body.contains("hola\nmundo"), "got: {body}");
    assert!(!body.contains("00:01"), "got: {body}");
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn lrclib_404_is_negative_cached_for_seven_days() {
    let fake = FakeLrc::new(vec![reply(404, r#"{"name":"TrackNotFound"}"#)]);
    let st = state_with_fake("lyrics-404", fake.clone()).await;

    let body = body_of(get_st(TRACK_URL, st.clone()).await).await;
    assert!(
        body.contains(r#"<structuredLyrics artist="Queen" title="T1"/>"#),
        "got: {body}"
    );
    let cached = st
        .db
        .lyrics_by_path("/m/Queen/Jazz/01 t.mp3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.status, LyricsStatus::NotFound);

    // Dentro del TTL no se vuelve a preguntar.
    let _ = body_of(get_st(TRACK_URL, st).await).await;
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn stale_negative_is_refetched_on_next_request() {
    let fake = FakeLrc::new(vec![reply(200, FOUND_BODY)]);
    let st = state_with_fake("lyrics-stale", fake.clone()).await;
    let eight_days_ago = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 8 * 24 * 3600;
    st.db
        .put_lyrics(
            "/m/Queen/Jazz/01 t.mp3",
            &CachedLyrics {
                lrclib_id: None,
                status: LyricsStatus::NotFound,
                plain_lyrics: None,
                synced_lyrics: None,
                fetched_at: eight_days_ago,
            },
        )
        .await
        .unwrap();

    let body = body_of(get_st(TRACK_URL, st.clone()).await).await;
    assert!(body.contains(">hola</line>"), "got: {body}");
    assert_eq!(fake.calls().len(), 1);
    let cached = st
        .db
        .lyrics_by_path("/m/Queen/Jazz/01 t.mp3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.status, LyricsStatus::Found);
}

#[tokio::test]
async fn lrclib_failure_is_unavailable_error_and_caches_nothing() {
    let fake = FakeLrc::new(vec![reply(503, "{}"), reply(503, "{}"), reply(503, "{}")]);
    let st = state_with_fake("lyrics-down", fake.clone()).await;

    let body = body_of(get_st(TRACK_URL, st.clone()).await).await;
    assert!(body.contains(r#"code="0""#), "got: {body}");
    assert!(body.contains("Lyrics service unavailable"), "got: {body}");
    assert_eq!(fake.calls().len(), 3, "agotó los reintentos");
    assert!(
        st.db
            .lyrics_by_path("/m/Queen/Jazz/01 t.mp3")
            .await
            .unwrap()
            .is_none(),
        "una falla no se cachea"
    );
}

#[tokio::test]
async fn instrumental_from_lrclib_is_cached_and_served_empty() {
    let body_json = r#"{"id":11,"instrumental":true,"plainLyrics":null,"syncedLyrics":null}"#;
    let fake = FakeLrc::new(vec![reply(200, body_json)]);
    let st = state_with_fake("lyrics-instrumental", fake.clone()).await;

    let body = body_of(get_st(TRACK_URL, st.clone()).await).await;
    assert!(
        body.contains(r#"<structuredLyrics artist="Queen" title="T1"/>"#),
        "got: {body}"
    );
    let cached = st
        .db
        .lyrics_by_path("/m/Queen/Jazz/01 t.mp3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.status, LyricsStatus::Instrumental);
    assert_eq!(cached.lrclib_id, Some(11));

    let _ = body_of(get_st(TRACK_URL, st).await).await;
    assert_eq!(fake.calls().len(), 1);
}

#[tokio::test]
async fn no_artist_means_no_lrclib_call() {
    let fake = FakeLrc::new(vec![reply(200, FOUND_BODY)]);
    let st = state_with_fake("lyrics-noartist", fake.clone()).await;
    let mut mf = media_at(std::path::Path::new("/m/sin-artista.mp3"));
    mf.title = "SinArtista".into();
    st.db.upsert_media_file(&mf).await.unwrap();

    let url = "/rest/getLyricsBySongId?u=admin&p=pass&v=1.16.1&c=test&id=/m/sin-artista.mp3";
    let body = body_of(get_st(url, st).await).await;
    assert!(
        body.contains(r#"<structuredLyrics artist="" title="SinArtista"/>"#),
        "got: {body}"
    );
    assert!(
        fake.calls().is_empty(),
        "sin artista no hay consulta: {:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn by_song_id_without_id_is_code_10_and_unknown_is_code_70() {
    let st = browse_state("lyrics-byid-codes").await;
    let body = body_of(
        get_st(
            "/rest/getLyricsBySongId?u=admin&p=pass&v=1.16.1&c=test",
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="10""#), "got: {body}");

    let body = body_of(
        get_st(
            "/rest/getLyricsBySongId?u=admin&p=pass&v=1.16.1&c=test&id=/no.mp3",
            st,
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn by_song_id_reads_local_lrc_as_structured_lines() {
    let st = browse_state("lyrics-byid-local").await;
    let dir = music_dir("lyrics-byid-local");
    let file = dir.join("cancion.mp3");
    std::fs::write(&file, b"audio").unwrap();
    std::fs::write(
        dir.join("cancion.lrc"),
        b"[00:01.00]Hola\n[00:02.00]mundo\n",
    )
    .unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let url = format!("/rest/getLyricsBySongId?{AUTH}&id={}", file.display());
    let body = body_of(get_st(&url, st).await).await;
    assert!(
        body.contains(r#"<line start="1000" end="2000">Hola</line>"#),
        "got: {body}"
    );
    assert!(body.contains(r#"<line start="2000""#), "got: {body}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn local_file_wins_over_lrclib_and_cache() {
    // Con .txt local no se llama a LRCLIB aunque haya transporte listo.
    let fake = FakeLrc::new(vec![reply(200, FOUND_BODY)]);
    let st = state_with_fake("lyrics-local-first", fake.clone()).await;
    let dir = music_dir("lyrics-local-first");
    let file = dir.join("cancion.mp3");
    std::fs::write(&file, b"audio").unwrap();
    std::fs::write(dir.join("cancion.txt"), b"letra local\n").unwrap();
    st.db.upsert_media_file(&media_at(&file)).await.unwrap();

    let url = format!("/rest/getLyricsBySongId?{AUTH}&id={}", file.display());
    let body = body_of(get_st(&url, st).await).await;
    assert!(body.contains("<line>letra local</line>"), "got: {body}");
    assert!(fake.calls().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
