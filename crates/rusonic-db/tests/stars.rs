//! Favoritos: marcar/desmarcar pistas, álbumes y artistas vía la API pública.
//!
//! Los tests que necesitan `db.pool` (fechas arbitrarias y planes de consulta)
//! quedan inline en `src/stars.rs`.

use rusonic_core::{CoreError, MediaFile};
use rusonic_db::{Db, Star};

fn track(root: &str, path: &str, artist: &str, album: &str, owner: Option<&str>) -> MediaFile {
    MediaFile {
        path: path.into(),
        title: "T".into(),
        artist: Some(artist.into()),
        album: Some(album.into()),
        album_artist: owner.map(Into::into),
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: Some(1000),
        size: 1,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: root.into(),
        physical_path: None,
        start_ms: None,
    }
}

fn song(path: &str) -> Star {
    Star::Song(path.into())
}

fn album(artist: &str, name: &str) -> Star {
    let (artist, name) = (artist.into(), name.into());
    Star::Album { artist, name }
}

fn artist(name: &str) -> Star {
    Star::Artist(name.into())
}

/// Dos raíces, dos álbumes homónimos y un compilado repartido.
async fn library() -> Db {
    let db = Db::open_in_memory().await.unwrap();
    db.upsert_media_files(&[
        track("/r1", "/r1/q.mp3", "Queen", "Hits", None),
        track("/r2", "/r2/a.mp3", "ABBA", "Hits", None),
        track("/r1", "/r1/c.mp3", "Queen", "Comp", Some("Varios")),
        track("/r2", "/r2/c.mp3", "ABBA", "Comp", Some("Varios")),
    ])
    .await
    .unwrap();
    db
}

/// (artistas con su conteo, álbumes con sus pistas, pistas)
async fn names(db: &Db, root: Option<&str>) -> (Vec<String>, Vec<String>, Vec<String>) {
    let found = db.starred("u", root).await.unwrap();
    (
        found
            .artists
            .iter()
            .map(|(name, albums)| format!("{name} {albums}"))
            .collect(),
        found
            .albums
            .iter()
            .map(|a| format!("{}/{} {}", a.artist, a.name, a.songs))
            .collect(),
        found.songs.iter().map(|s| s.path.clone()).collect(),
    )
}

#[tokio::test]
async fn an_unknown_item_cancels_the_whole_request() {
    let db = library().await;
    let known = [song("/r1/q.mp3"), album("Queen", "Hits"), artist("Queen")];
    for unknown in [
        song("/no.mp3"),
        album("Queen", "No"),
        album("ABBA", "Comp"),
        artist("No"),
    ] {
        let mut stars = known.to_vec();
        stars.push(unknown);
        let result = db.set_stars("u", &stars, true).await;
        assert!(matches!(result, Err(CoreError::NotFound(_))), "{stars:?}");
        assert_eq!(names(&db, None).await, Default::default(), "{stars:?}");

        db.set_stars("u", &known, true).await.unwrap();
        let before = names(&db, None).await;
        let result = db.set_stars("u", &stars, false).await;
        assert!(matches!(result, Err(CoreError::NotFound(_))), "{stars:?}");
        assert_eq!(names(&db, None).await, before, "{stars:?}");
        db.set_stars("u", &known, false).await.unwrap();
    }
}

#[tokio::test]
async fn stars_of_something_gone_are_hidden_and_can_be_removed() {
    let db = library().await;
    let stars = [song("/r1/q.mp3"), album("Queen", "Hits"), artist("Queen")];
    db.set_stars("u", &stars, true).await.unwrap();
    db.delete_media_file("/r1/q.mp3").await.unwrap();
    db.delete_media_file("/r1/c.mp3").await.unwrap();
    assert_eq!(names(&db, None).await, Default::default());
    db.set_stars("u", &stars, false).await.unwrap();
    assert!(db.starred_paths("u").await.unwrap().is_empty());
    // Ya no queda rastro: ahora sí es desconocido.
    let again = db.set_stars("u", &stars, false).await;
    assert!(matches!(again, Err(CoreError::NotFound(_))));
}

#[tokio::test]
async fn song_stars_are_the_ones_of_the_web() {
    let db = library().await;
    db.set_starred("u", "/r1/q.mp3").await.unwrap();
    assert!(db.stars("u").await.unwrap().song("/r1/q.mp3").is_some());
    db.set_stars("u", &[song("/r2/a.mp3")], true).await.unwrap();
    db.set_stars("u", &[song("/r1/q.mp3")], false)
        .await
        .unwrap();
    assert_eq!(db.starred_paths("u").await.unwrap(), ["/r2/a.mp3"]);
}

#[tokio::test]
async fn starring_works_while_others_write() {
    let dir = std::env::temp_dir().join(format!("rusonic-db-stars-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // En archivo: el pool usa varias conexiones, como en el servidor.
    let db = Db::open(&dir.join("t.db")).await.unwrap();
    let tracks: Vec<_> = (0..40)
        .map(|n| track("/r", &format!("/r/{n}"), "A", "B", None))
        .collect();
    db.upsert_media_files(&tracks).await.unwrap();
    let tasks: Vec<_> = tracks
        .into_iter()
        .map(|file| {
            let db = db.clone();
            tokio::spawn(async move {
                let star = song(&file.path);
                db.upsert_media_file(&file).await.unwrap();
                db.set_stars("u", &[star, artist("A")], true).await.unwrap();
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(db.starred_paths("u").await.unwrap().len(), 40);
    std::fs::remove_dir_all(&dir).unwrap();
}
