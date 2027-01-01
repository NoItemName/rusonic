//! Tests de integración de playlists vía la API pública.
//!
//! Los tests que usan el helper `stored()` (que consulta `db.pool`) y el de
//! tablas dropeadas quedan inline en `src/playlists.rs`.

use rusonic_core::MediaFile;
use rusonic_db::Db;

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

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

#[tokio::test]
async fn playlist_crud_roundtrip() {
    let database = db().await;
    database
        .upsert_media_files(&[
            track("/a/1.mp3", "t1", None, None),
            track("/a/2.mp3", "t2", None, None),
        ])
        .await
        .unwrap();

    // Crear con canciones.
    let id = database
        .create_playlist(
            "Mix",
            "u",
            &["/a/1.mp3".to_string(), "/a/2.mp3".to_string()],
        )
        .await
        .unwrap();
    let p = database.playlist_by_id(id).await.unwrap().unwrap();
    assert_eq!(p.name, "Mix");
    assert_eq!(p.owner, "u");
    assert!(!p.public);
    assert_eq!(p.song_count, 2);
    assert_eq!(database.playlist_songs(id).await.unwrap().len(), 2);

    // Actualizar: renombrar + reemplazar canciones + publicar.
    database
        .update_playlist(id, Some("Mejor"), true, Some(&["/a/2.mp3".to_string()]))
        .await
        .unwrap();
    let p = database.playlist_by_id(id).await.unwrap().unwrap();
    assert_eq!(p.name, "Mejor");
    assert!(p.public);
    assert_eq!(p.song_count, 1);
    let songs = database.playlist_songs(id).await.unwrap();
    assert_eq!(songs[0].path, "/a/2.mp3");

    // name/songs None: no cambian.
    database
        .update_playlist(id, None, false, None)
        .await
        .unwrap();
    let p = database.playlist_by_id(id).await.unwrap().unwrap();
    assert_eq!(p.name, "Mejor");
    assert_eq!(p.song_count, 1);

    // Borrar.
    database.delete_playlist(id).await.unwrap();
    assert!(database.playlist_by_id(id).await.unwrap().is_none());
}

#[tokio::test]
async fn playlists_of_shows_own_and_public_only() {
    let database = db().await;
    let a = database.create_playlist("Aya", "ana", &[]).await.unwrap();
    let b = database.create_playlist("Bve", "bob", &[]).await.unwrap();
    database.update_playlist(b, None, true, None).await.unwrap();

    // ana ve las suyas + la pública de bob.
    let visible = database.playlists_of("ana").await.unwrap();
    assert_eq!(visible.len(), 2);
    assert!(visible.iter().any(|p| p.id == a));
    assert!(visible.iter().any(|p| p.id == b));

    // carla solo ve la pública.
    let visible = database.playlists_of("carla").await.unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, b);
}

#[tokio::test]
async fn playlist_songs_skips_missing_files() {
    let database = db().await;
    database
        .upsert_media_file(&track("/a/1.mp3", "t1", None, None))
        .await
        .unwrap();
    let id = database
        .create_playlist("P", "u", &["/a/1.mp3".to_string(), "/gone.mp3".to_string()])
        .await
        .unwrap();
    let songs = database.playlist_songs(id).await.unwrap();
    // La inexistente se omite.
    assert_eq!(songs.len(), 1);
}
