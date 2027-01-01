//! Tests de integración de la vista de librería: artistas, canciones,
//! géneros y consultas acotadas por raíz.
//!
//! Los tests que necesitan `db.pool` quedan inline en `src/`.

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

fn genred(path: &str, album: Option<&str>, year: Option<i32>, genre: Option<&str>) -> MediaFile {
    let mut f = track(path, "t", Some("A"), album);
    f.year = year;
    f.genre = genre.map(str::to_string);
    f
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

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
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
async fn artist_index_groups_and_counts_albums() {
    let database = db().await;
    database
        .upsert_media_files(&[
            track("/a/1.mp3", "t1", Some("Queen"), Some("Jazz")),
            track("/a/2.mp3", "t2", Some("Queen"), Some("Jazz")),
            track("/a/3.mp3", "t3", Some("ABBA"), Some("Hits")),
            track("/a/4.mp3", "t4", None, None),
        ])
        .await
        .unwrap();
    let idx = database.artist_index(None).await.unwrap();
    // Orden alfabético: ABBA < Desconocido < Queen.
    assert_eq!(
        idx,
        vec![
            ("ABBA".to_string(), 1),
            ("Desconocido".to_string(), 1),
            ("Queen".to_string(), 1),
        ]
    );
}

#[tokio::test]
async fn albums_and_songs_of_artist() {
    let database = db().await;
    database
        .upsert_media_files(&[
            track("/a/1.mp3", "t1", Some("Queen"), Some("Jazz")),
            track("/a/2.mp3", "t2", Some("Queen"), Some("Jazz")),
            track("/a/3.mp3", "t3", Some("Queen"), Some("Opera")),
            track("/a/4.mp3", "t4", Some("ABBA"), Some("Hits")),
        ])
        .await
        .unwrap();

    let albums = database.albums_of_artist("Queen", None).await.unwrap();
    assert_eq!(albums.len(), 2);
    // Orden por año/álbum: Jazz < Opera.
    assert_eq!(albums[0].0, "Jazz");
    assert_eq!(albums[0].1, 2);
    assert_eq!(albums[0].3, "/a/1.mp3");
    assert_eq!(albums[1].0, "Opera");
    assert_eq!(albums[1].3, "/a/3.mp3");

    let songs = database.songs_of_album("Queen", "Jazz").await.unwrap();
    assert_eq!(songs.len(), 2);
    assert!(songs.iter().all(|s| s.album.as_deref() == Some("Jazz")));
    assert!(database
        .albums_of_artist("Nadie", None)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn tracks_without_album_are_albums_of_their_own() {
    let database = db().await;
    database
        .upsert_media_files(&[
            track("/a/1.mp3", "Suelta A", Some("Queen"), None),
            track("/a/2.mp3", "Suelta B", Some("Queen"), None),
            track("/a/3.mp3", "t3", Some("Queen"), Some("Jazz")),
            // Se llama como un álbum: comparte su tarjeta y su página.
            track("/a/4.mp3", "Jazz", Some("Queen"), None),
        ])
        .await
        .unwrap();

    let mut albums = database.albums_of_artist("Queen", None).await.unwrap();
    albums.sort();
    let names: Vec<_> = albums.iter().map(|a| (a.0.as_str(), a.1)).collect();
    assert_eq!(names, [("Jazz", 2), ("Suelta A", 1), ("Suelta B", 1)]);
    // Cada álbum abre tantas pistas como anuncia, incluida la de su portada.
    for (name, count, _, first) in albums {
        let songs = database.songs_of_album("Queen", &name).await.unwrap();
        assert_eq!(songs.len() as u64, count, "{name}");
        assert!(songs.iter().any(|s| s.path == first), "{name}");
    }
}

#[tokio::test]
async fn song_by_path_roundtrips() {
    let database = db().await;
    let f = track("/a/1.mp3", "Título", Some("Queen"), Some("Jazz"));
    database.upsert_media_file(&f).await.unwrap();
    assert_eq!(database.song_by_path("/a/1.mp3").await.unwrap(), Some(f));
    assert!(database
        .song_by_path("/a/nope.mp3")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn genres_counts_songs_and_albums() {
    let database = db().await;
    database
        .upsert_media_files(&[
            genred("/a/1.mp3", Some("Jazz"), Some(2000), Some("Rock")),
            genred("/a/2.mp3", Some("Jazz"), Some(2000), Some("Rock")),
            genred("/a/3.mp3", Some("Hits"), Some(2001), Some("Pop")),
            genred("/a/4.mp3", None, None, None),
        ])
        .await
        .unwrap();
    let genres = database.genres(None).await.unwrap();
    // Orden alfabético; sin género no aparece.
    assert_eq!(
        genres,
        vec![("Pop".to_string(), 1, 1), ("Rock".to_string(), 2, 1),]
    );
}

#[tokio::test]
async fn genres_skip_blank_and_trim_names() {
    let database = db().await;
    database
        .upsert_media_files(&[
            genred("/a/1.mp3", Some("Jazz"), Some(2000), Some("Rock")),
            genred("/a/2.mp3", Some("Jazz"), Some(2000), Some("")),
            genred("/a/3.mp3", Some("Hits"), Some(2001), Some("  Pop  ")),
        ])
        .await
        .unwrap();
    let genres = database.genres(None).await.unwrap();
    // El vacío no aparece; el nombre con espacios sale sin ellos.
    assert_eq!(
        genres,
        vec![("Pop".to_string(), 1, 1), ("Rock".to_string(), 1, 1),]
    );
}

#[tokio::test]
async fn genres_count_albums_with_the_same_name_apart() {
    let database = db().await;
    let mut songs = [
        track("/q/1", "t1", Some("Queen"), Some("Greatest Hits")),
        track("/q/2", "t2", Some("Queen"), Some("Greatest Hits")),
        track("/a/1", "t3", Some("ABBA"), Some("Greatest Hits")),
    ];
    for song in &mut songs {
        song.genre = Some("Pop".into());
    }
    database.upsert_media_files(&songs).await.unwrap();
    let genres = database.genres(None).await.unwrap();
    assert_eq!(genres, [("Pop".to_string(), 3, 2)]);
}

#[tokio::test]
async fn artist_album_counts_filters_by_root() {
    let database = two_roots().await;
    let all = database.artist_album_counts(None).await.unwrap();
    assert_eq!(all, [("Queen".to_string(), 2), ("Solo".to_string(), 1)]);
    let r2 = database.artist_album_counts(Some("/r2")).await.unwrap();
    assert_eq!(r2, [("Queen".to_string(), 1), ("Solo".to_string(), 1)]);
    let none = database.artist_album_counts(Some("/nope")).await.unwrap();
    assert!(none.is_empty());
}

#[tokio::test]
async fn artist_track_paths_returns_artist_root_and_path() {
    let database = two_roots().await;
    let rows = database.artist_track_paths(Some("/r1")).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|(a, r, p)| a == "Queen" && r == "/r1" && p.starts_with("/r1/")));
    assert_eq!(database.artist_track_paths(None).await.unwrap().len(), 4);
}

#[tokio::test]
async fn songs_under_matches_literal_prefix_within_root() {
    let database = two_roots().await;
    let q = database
        .songs_under("/r1", "/r1/Queen/Jazz/")
        .await
        .unwrap();
    assert_eq!(q.len(), 2);
    // El prefijo es literal (no LIKE) y debe coincidir la raíz.
    assert!(database
        .songs_under("/r2", "/r1/Queen/")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(database.songs_under("/r1", "/r1/").await.unwrap().len(), 2);
}

#[tokio::test]
async fn random_songs_filters_root_genre_and_limit() {
    let database = two_roots().await;
    assert_eq!(
        database.random_songs(None, None, 10).await.unwrap().len(),
        4
    );
    assert_eq!(
        database
            .random_songs(Some("/r2"), None, 10)
            .await
            .unwrap()
            .len(),
        2
    );
    let rock = database.random_songs(None, Some("Rock"), 10).await.unwrap();
    assert_eq!(rock.len(), 2);
    assert_eq!(database.random_songs(None, None, 1).await.unwrap().len(), 1);
}

#[tokio::test]
async fn web_navigation_counts_match_what_each_folder_opens() {
    let database = db().await;
    let song = |root: &str, name: &str, artist, album| MediaFile {
        root: root.into(),
        ..track(&format!("{root}/{name}"), name, Some(artist), album)
    };
    database
        .upsert_media_files(&[
            // Jazz está repartido entre las dos carpetas.
            song("/r1", "1.mp3", "Queen", Some("Jazz")),
            song("/r2", "2.mp3", "Queen", Some("Jazz")),
            song("/r1", "3.mp3", "Queen", Some("Opera")),
            song("/r2", "Suelta", "Queen", None),
            song("/r2", "5.mp3", "ABBA", Some("Hits")),
        ])
        .await
        .unwrap();

    // (raíz, artistas con sus álbumes, álbumes de Queen con sus pistas)
    type Counts<'a> = &'a [(&'a str, u64)];
    let cases: [(Option<&str>, Counts, Counts); 4] = [
        (
            None,
            &[("ABBA", 1), ("Queen", 3)],
            &[("Jazz", 2), ("Opera", 1), ("Suelta", 1)],
        ),
        (Some("/r1"), &[("Queen", 2)], &[("Jazz", 2), ("Opera", 1)]),
        (
            Some("/r2"),
            &[("ABBA", 1), ("Queen", 2)],
            &[("Jazz", 2), ("Suelta", 1)],
        ),
        (Some("/nada"), &[], &[]),
    ];
    for (root, artists, albums) in cases {
        let index = database.artist_index(root).await.unwrap();
        let index: Vec<_> = index.iter().map(|(a, n)| (a.as_str(), *n)).collect();
        assert_eq!(index, artists, "{root:?}");
        let cards = database.albums_of_artist("Queen", root).await.unwrap();
        let shown: Vec<_> = cards.iter().map(|c| (c.0.as_str(), c.1)).collect();
        assert_eq!(shown, albums, "{root:?}");
        for (name, count, _, cover) in &cards {
            let songs = database.songs_of_album("Queen", name).await.unwrap();
            assert_eq!(songs.len() as u64, *count, "{root:?} {name}");
            // La portada no cambia con el filtro.
            let first = songs.iter().map(|s| &s.path).min();
            assert_eq!(first, Some(cover), "{root:?} {name}");
        }
    }
}

#[tokio::test]
async fn starred_songs_filter_by_root_and_skip_missing_files() {
    let database = two_roots().await;
    let (one, two) = ("/r1/Queen/Jazz/01.mp3", "/r2/Queen/Live/01.mp3");
    for path in [one, two, "/r1/borrada.mp3"] {
        database.set_starred("u", path).await.unwrap();
    }
    for (user, root, expected) in [
        ("u", None, &[one, two][..]),
        ("u", Some("/r2"), &[two]),
        ("u", Some("/nada"), &[]),
        ("otro", None, &[]),
    ] {
        let songs = database.starred_songs(user, root).await.unwrap();
        let paths: Vec<_> = songs.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, expected, "{user} {root:?}");
    }
}
