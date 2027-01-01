//! Tests de integración de la caché de letras: escritura, lectura,
//! reemplazo y el ciclo negativa → encontrada.

use rusonic_db::{CachedLyrics, Db, LyricsStatus};

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

fn cached(status: LyricsStatus) -> CachedLyrics {
    CachedLyrics {
        lrclib_id: Some(139),
        status,
        plain_lyrics: Some("hola\nmundo".into()),
        synced_lyrics: Some("[00:01.00] hola\n[00:02.00] mundo".into()),
        fetched_at: 1_700_000_100,
    }
}

#[tokio::test]
async fn put_then_get_lyrics_by_path() {
    let db = db().await;
    assert!(db.lyrics_by_path("/m/tema.mp3").await.unwrap().is_none());
    let expected = cached(LyricsStatus::Found);
    db.put_lyrics("/m/tema.mp3", &expected).await.unwrap();
    assert_eq!(
        db.lyrics_by_path("/m/tema.mp3").await.unwrap(),
        Some(expected)
    );
    // Otra pista no ve la fila ajena.
    assert!(db.lyrics_by_path("/m/otra.mp3").await.unwrap().is_none());
}

#[tokio::test]
async fn negative_then_found_replaces_the_row() {
    let db = db().await;
    let negative = CachedLyrics {
        lrclib_id: None,
        status: LyricsStatus::NotFound,
        plain_lyrics: None,
        synced_lyrics: None,
        fetched_at: 1_700_000_000,
    };
    db.put_lyrics("/m/tema.mp3", &negative).await.unwrap();
    assert_eq!(
        db.lyrics_by_path("/m/tema.mp3").await.unwrap(),
        Some(negative)
    );

    let found = cached(LyricsStatus::Found);
    db.put_lyrics("/m/tema.mp3", &found).await.unwrap();
    assert_eq!(db.lyrics_by_path("/m/tema.mp3").await.unwrap(), Some(found));
}

#[tokio::test]
async fn instrumental_row_roundtrips_without_texts() {
    let db = db().await;
    let row = CachedLyrics {
        lrclib_id: Some(5),
        status: LyricsStatus::Instrumental,
        plain_lyrics: None,
        synced_lyrics: None,
        fetched_at: 42,
    };
    db.put_lyrics("/m/instrumental.flac", &row).await.unwrap();
    assert_eq!(
        db.lyrics_by_path("/m/instrumental.flac").await.unwrap(),
        Some(row)
    );
}
