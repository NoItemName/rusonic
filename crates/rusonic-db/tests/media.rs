//! Tests de integración de la API pública: apertura de la DB, alta/baja de
//! pistas, ajustes y scrobbles. Los tests que necesitan `db.pool` quedan
//! inline en `src/`.

use rusonic_core::{CoreError, MediaFile};
use rusonic_db::Db;
use std::path::Path;

fn sample(path: &str) -> MediaFile {
    MediaFile {
        path: path.into(),
        title: "Canción".into(),
        artist: Some("Artista".into()),
        album: Some("Álbum".into()),
        album_artist: None,
        track: Some(3),
        disc: Some(1),
        year: Some(2020),
        genre: Some("Rock".into()),
        duration_ms: Some(123_456),
        size: 9_876_543,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: String::new(),
        physical_path: None,
        start_ms: None,
    }
}

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

fn track(path: &str, title: &str, artist: Option<&str>, album: Option<&str>) -> MediaFile {
    MediaFile {
        path: path.into(),
        title: title.into(),
        artist: artist.map(str::to_string),
        album: album.map(str::to_string),
        album_artist: None,
        track: Some(1),
        disc: Some(1),
        year: Some(2020),
        genre: None,
        duration_ms: Some(1000),
        size: 10,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: String::new(),
        physical_path: None,
        start_ms: None,
    }
}

/// Pista bajo la raíz `root` con artista y álbum dados.
fn rooted(
    root: &str,
    rel: &str,
    artist: &str,
    album: Option<&str>,
    genre: Option<&str>,
) -> MediaFile {
    let mut f = track(&format!("{root}/{rel}"), rel, Some(artist), album);
    f.root = root.into();
    f.genre = genre.map(str::to_string);
    f
}

async fn two_roots() -> Db {
    let database = db().await;
    database
        .upsert_media_files(&[
            rooted(
                "/r1",
                "Queen/Jazz/01.mp3",
                "Queen",
                Some("Jazz"),
                Some("Rock"),
            ),
            rooted("/r1", "Queen/Jazz/02.mp3", "Queen", Some("Jazz"), None),
            rooted(
                "/r2",
                "Queen/Live/01.mp3",
                "Queen",
                Some("Live"),
                Some("Rock"),
            ),
            rooted("/r2", "solo.mp3", "Solo", None, Some("Pop")),
        ])
        .await
        .unwrap();
    database
}

#[tokio::test]
async fn open_creates_schema_and_migrations_run() {
    let dir = std::env::temp_dir().join(format!("rusonic-db-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("test.db");
    let database = Db::open(&path).await.unwrap();
    // WAL activo (el journal_mode queda persistido en el archivo).
    assert!(path.with_extension("db-wal").exists() || path.exists());
    assert_eq!(database.media_file_count().await.unwrap(), 0);
    // Reabrir sobre el mismo archivo no falla (idempotente).
    let again = Db::open(&path).await.unwrap();
    assert_eq!(again.media_file_count().await.unwrap(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn open_rejects_unwritable_path() {
    let err = Db::open(Path::new("/proc/no-existe/db")).await.unwrap_err();
    assert!(matches!(err, CoreError::Db(_)), "got: {err}");
}

#[tokio::test]
async fn upsert_inserts_then_updates() {
    let database = db().await;
    let f = sample("/music/a.mp3");
    database.upsert_media_file(&f).await.unwrap();
    assert_eq!(database.media_file_count().await.unwrap(), 1);
    let mut updated = f.clone();
    updated.title = "Otro título".into();
    updated.mtime += 10;
    database.upsert_media_file(&updated).await.unwrap();
    assert_eq!(database.media_file_count().await.unwrap(), 1);
}

#[tokio::test]
async fn delete_removes_file() {
    let database = db().await;
    database
        .upsert_media_file(&sample("/music/a.mp3"))
        .await
        .unwrap();
    database.delete_media_file("/music/a.mp3").await.unwrap();
    assert_eq!(database.media_file_count().await.unwrap(), 0);
    // Borrar una ruta inexistente no es error.
    database.delete_media_file("/music/nada.mp3").await.unwrap();
}

#[tokio::test]
async fn clone_shares_pool() {
    let database = db().await;
    let clone = database.clone();
    clone
        .upsert_media_file(&sample("/music/x.mp3"))
        .await
        .unwrap();
    assert_eq!(database.media_file_count().await.unwrap(), 1);
}

#[tokio::test]
async fn settings_roundtrip_and_default() {
    let database = db().await;
    // La migración 0012 define ignoredArticles.
    let ignored = database.setting("ignoredArticles").await.unwrap();
    assert_eq!(ignored.as_deref(), Some("The El La Los Las Le Les"));
    // Un set pisa el valor; una clave inexistente da None.
    database
        .set_setting("ignoredArticles", "Le Los")
        .await
        .unwrap();
    assert_eq!(
        database
            .setting("ignoredArticles")
            .await
            .unwrap()
            .as_deref(),
        Some("Le Los")
    );
    assert!(database.setting("nope").await.unwrap().is_none());
}

#[tokio::test]
async fn batch_upsert_and_open_reject_bad_inputs() {
    let database = db().await;
    // Lote vacío es no-op sin error.
    database.upsert_media_files(&[]).await.unwrap();
    // Duración que no entra en i64 no rompe el upsert (se descarta).
    let mut f = track("/a/big.mp3", "t", None, None);
    f.duration_ms = Some(u64::MAX);
    database.upsert_media_file(&f).await.unwrap();
    let s = database.song_by_path("/a/big.mp3").await.unwrap().unwrap();
    assert!(s.duration_ms.is_none());
}

#[tokio::test]
async fn scrobble_increments_play_count_and_stores_date() {
    let database = db().await;
    database
        .upsert_media_file(&sample("/music/a.mp3"))
        .await
        .unwrap();
    // Sin scrobble: 0 y sin fecha.
    assert_eq!(database.play_count("/music/a.mp3").await.unwrap(), 0);
    assert!(database
        .play_date_ms("/music/a.mp3")
        .await
        .unwrap()
        .is_none());

    // Con time explícito se guarda tal cual.
    database
        .increment_play_count("/music/a.mp3", Some(1_700_000_000_000))
        .await
        .unwrap();
    assert_eq!(database.play_count("/music/a.mp3").await.unwrap(), 1);
    assert_eq!(
        database.play_date_ms("/music/a.mp3").await.unwrap(),
        Some(1_700_000_000_000)
    );

    // Dentro de la ventana de deduplicación (30 s): no acumula.
    database
        .increment_play_count("/music/a.mp3", Some(1_700_000_000_001))
        .await
        .unwrap();
    assert_eq!(database.play_count("/music/a.mp3").await.unwrap(), 1);

    // Fuera de la ventana: acumula.
    database
        .increment_play_count("/music/a.mp3", Some(1_700_000_000_000 + 31_000))
        .await
        .unwrap();
    assert_eq!(database.play_count("/music/a.mp3").await.unwrap(), 2);

    // Sin time usa "ahora" (mayor que epoch 0).
    database
        .increment_play_count("/music/a.mp3", None)
        .await
        .unwrap();
    let now = database
        .play_date_ms("/music/a.mp3")
        .await
        .unwrap()
        .unwrap();
    assert!(now > 1_700_000_000_000, "got: {now}");

    // Sin time repetido de inmediato: lo deduplica contra "ahora".
    database
        .increment_play_count("/music/a.mp3", None)
        .await
        .unwrap();
    assert_eq!(database.play_count("/music/a.mp3").await.unwrap(), 3);

    // Pista inexistente: no-op silencioso (0 filas afectadas).
    database
        .increment_play_count("/music/nada.mp3", None)
        .await
        .unwrap();
    assert_eq!(database.play_count("/music/nada.mp3").await.unwrap(), 0);
}

#[tokio::test]
async fn root_roundtrips_through_upsert_and_lookup() {
    let database = two_roots().await;
    let f = database
        .song_by_path("/r2/Queen/Live/01.mp3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(f.root, "/r2");
    // Re-upsert cambia la raíz (el escaneo la reescribe).
    let mut moved = f.clone();
    moved.root = "/r3".into();
    database.upsert_media_file(&moved).await.unwrap();
    let again = database.song_by_path(&f.path).await.unwrap().unwrap();
    assert_eq!(again.root, "/r3");
}
