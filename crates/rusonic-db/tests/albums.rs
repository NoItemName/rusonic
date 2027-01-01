//! Tests de integración de las vistas de álbumes: listas (ordenes,
//! agregados, compilados), álbumes de un artista y filtros por raíz.

use rusonic_core::MediaFile;
use rusonic_db::{AlbumInfo, Db};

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

/// Como `track`, con artista de álbum.
fn owned(path: &str, artist: Option<&str>, album: Option<&str>, owner: &str) -> MediaFile {
    let mut song = track(path, "t", artist, album);
    song.album_artist = Some(owner.into());
    song
}

/// (artista, nombre, pistas) de cada álbum.
fn brief(albums: &[AlbumInfo]) -> Vec<(&str, &str, u64)> {
    let brief = albums.iter().map(|a| (&*a.artist, &*a.name, a.songs));
    brief.collect()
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
async fn album_list_keeps_a_compilation_together() {
    let database = db().await;
    let mut songs = [
        track("/a/1.mp3", "t1", Some("Queen"), Some("Éxitos")),
        track("/a/2.mp3", "t2", Some("ABBA"), Some("Éxitos")),
    ];
    for song in &mut songs {
        song.album_artist = Some("Varios".into());
    }
    database.upsert_media_files(&songs).await.unwrap();
    let list = database
        .album_list("alphabeticalByName", 10, None)
        .await
        .unwrap();
    let list: Vec<_> = list.iter().map(|a| (a.artist.as_str(), a.songs)).collect();
    assert_eq!(list, [("Varios", 2)]);
}

#[tokio::test]
async fn album_list_sorts_and_limits() {
    let database = db().await;
    database
        .upsert_media_files(&[
            genred("/a/1.mp3", Some("Beta"), Some(1999), None),
            genred("/a/2.mp3", Some("Alpha"), Some(2020), None),
            genred("/a/3.mp3", Some("Gamma"), None, None),
        ])
        .await
        .unwrap();

    // alphabeticalByName: Alpha, Beta, Gamma.
    let list = database
        .album_list("alphabeticalByName", 10, None)
        .await
        .unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].name, "Alpha");

    // newest: Alpha (2020) primero; Gamma sin año al final.
    let list = database.album_list("newest", 10, None).await.unwrap();
    assert_eq!(list[0].name, "Alpha");
    assert_eq!(list[2].name, "Gamma");

    // Límite respetado.
    let list = database.album_list("random", 2, None).await.unwrap();
    assert_eq!(list.len(), 2);

    // Sort desconocido cae al default sin error.
    let list = database.album_list("nope", 10, None).await.unwrap();
    assert_eq!(list.len(), 3);

    // Sort por artista también funciona.
    let list = database
        .album_list("alphabeticalByArtist", 10, None)
        .await
        .unwrap();
    assert_eq!(list.len(), 3);
}

#[tokio::test]
async fn album_list_highest_and_frequent_sort_by_total_plays() {
    let database = db().await;
    database
        .upsert_media_files(&[
            track("/a/alpha1.mp3", "t1", Some("A"), Some("Alpha")),
            track("/a/alpha2.mp3", "t2", Some("A"), Some("Alpha")),
            track("/a/beta1.mp3", "t1", Some("B"), Some("Beta")),
            track("/a/gamma1.mp3", "t1", Some("C"), Some("Gamma")),
        ])
        .await
        .unwrap();
    // Scrobbles espaciados fuera de la ventana de deduplicación (30 s).
    // Beta termina con 5, Alpha con 2 (una por pista) y Gamma con 0.
    let base = 1_700_000_000_000;
    for i in 0..5 {
        database
            .increment_play_count("/a/beta1.mp3", Some(base + i * 60_000))
            .await
            .unwrap();
    }
    database
        .increment_play_count("/a/alpha1.mp3", Some(base))
        .await
        .unwrap();
    database
        .increment_play_count("/a/alpha2.mp3", Some(base + 60_000))
        .await
        .unwrap();

    // highest y frequent comparten orden: por SUM(play_count) del álbum.
    for sort in ["highest", "frequent"] {
        let list = database.album_list(sort, 10, None).await.unwrap();
        let names: Vec<_> = list.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Beta", "Alpha", "Gamma"], "sort {sort}: {names:?}");
    }
}

#[tokio::test]
async fn album_list_aggregates_metadata_and_groups_by_artist() {
    let database = db().await;
    let mut t1 = track("/a/1.mp3", "t1", Some("Queen"), Some("Greatest Hits"));
    t1.duration_ms = Some(1500);
    t1.year = Some(1995);
    t1.genre = Some("Rock".into());
    t1.mtime = 1_700_000_000;
    let mut t2 = track("/a/2.mp3", "t2", Some("Queen"), Some("Greatest Hits"));
    t2.duration_ms = Some(2500);
    t2.year = Some(1999);
    t2.genre = Some("Pop".into());
    t2.mtime = 1_600_000_000;
    // Mismo nombre de álbum, otro artista: álbum propio (como el viejo).
    let mut t3 = track("/b/1.mp3", "t3", Some("ABBA"), Some("Greatest Hits"));
    t3.duration_ms = Some(1000);
    database.upsert_media_files(&[t1, t2, t3]).await.unwrap();

    let list = database
        .album_list("alphabeticalByName", 10, None)
        .await
        .unwrap();
    // Dos álbumes: (Greatest Hits, ABBA) y (Greatest Hits, Queen).
    assert_eq!(list.len(), 2);
    let queen = list.iter().find(|a| a.artist == "Queen").unwrap();
    assert_eq!(queen.songs, 2);
    // round((1500 + 2500) / 1000) = 4 s.
    assert_eq!(queen.duration, 4);
    assert_eq!(queen.year, Some(1999)); // MAX
    assert_eq!(queen.genre, Some("Rock".into())); // MAX: Rock > Pop
    assert_eq!(queen.created, "2020-09-13T12:26:40Z"); // mtime mínimo (t2)
    let abba = list.iter().find(|a| a.artist == "ABBA").unwrap();
    assert_eq!(abba.songs, 1);
    assert_eq!(abba.duration, 1);
    assert_eq!(abba.created, "2023-11-14T22:13:20Z");
}

#[tokio::test]
async fn album_list_excludes_tracks_without_album_or_artist() {
    let database = db().await;
    // Sin album.
    database
        .upsert_media_file(&track("/a/1.mp3", "t1", Some("Queen"), None))
        .await
        .unwrap();
    // Con album pero sin artista.
    let mut no_artist = track("/a/2.mp3", "t2", None, Some("Solo"));
    no_artist.album_artist = None;
    database.upsert_media_file(&no_artist).await.unwrap();
    // Con album y album_artist: cuenta.
    let mut with_aa = track("/a/3.mp3", "t3", Some("x"), Some("Concert"));
    with_aa.album_artist = Some("Queen".into());
    database.upsert_media_file(&with_aa).await.unwrap();

    let list = database
        .album_list("alphabeticalByName", 10, None)
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Concert");
    assert_eq!(list[0].artist, "Queen");
}

#[tokio::test]
async fn albums_with_artist_joins_own_tracks_and_own_albums() {
    let database = db().await;
    let hits = Some("Greatest Hits");
    database
        .upsert_media_files(&[
            track("/q/1", "t1", Some("Queen"), hits),
            track("/a/1", "t2", Some("ABBA"), hits),
            // Compilado con una pista de Queen, otra de ABBA y otra anónima.
            owned("/v/3", Some("Queen"), hits, "Varios"),
            owned("/v/2", Some("ABBA"), hits, "Varios"),
            owned("/v/1", None, hits, "Varios"),
            // Álbum de Queen con una pista de otro.
            owned("/q/2", Some("Bowie"), Some("Duetos"), "Queen"),
        ])
        .await
        .unwrap();

    let queen = database.albums_with_artist("Queen", None).await.unwrap();
    let expected = [
        ("Queen", "Duetos", 1),
        ("Queen", "Greatest Hits", 1),
        ("Varios", "Greatest Hits", 3),
    ];
    assert_eq!(brief(&queen), expected);
    assert_eq!(queen[2].cover, "/v/1");
    let varios = database.albums_with_artist("Varios", None).await.unwrap();
    assert_eq!(brief(&varios), [("Varios", "Greatest Hits", 3)]);
    for album in &queen {
        let songs = database
            .album_tracks(&album.artist, &album.name, None)
            .await;
        let songs = songs.unwrap();
        assert_eq!(songs.len() as u64, album.songs, "{album:?}");
        assert!(songs.iter().any(|s| s.path == album.cover), "{album:?}");
    }
    assert!(database
        .albums_with_artist("Nadie", None)
        .await
        .unwrap()
        .is_empty());

    // El conteo coincide. "Varios" no tiene pistas propias: no se lista.
    let counts = database.artist_album_counts(None).await.unwrap();
    let names: Vec<&str> = counts.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(names, ["ABBA", "Bowie", "Desconocido", "Queen"]);
    for (artist, count) in &counts {
        let albums = database.albums_with_artist(artist, None).await.unwrap();
        assert_eq!(albums.len() as u64, *count, "{artist}");
    }
}

#[tokio::test]
async fn albums_keep_all_their_tracks_when_filtered_by_folder() {
    let database = two_roots().await;
    // "Jazz" tiene dos pistas en /r1; esta agrega una en /r2.
    let song = rooted("/r2", "Queen/Extra/03.mp3", "Queen", Some("Jazz"), None);
    database.upsert_media_file(&song).await.unwrap();
    let live = ("Queen", "Live", 1);
    let jazz = ("Queen", "Jazz", 3);

    let list = database
        .album_list("alphabeticalByName", 10, Some("/r2"))
        .await
        .unwrap();
    assert_eq!(brief(&list), [jazz, live]);
    let under = |prefix| database.albums_under("/r2", prefix);
    let extra = under("/r2/Queen/Extra/").await.unwrap();
    assert_eq!(brief(&extra), [jazz]);
    let all = under("/r2/").await.unwrap();
    assert_eq!(brief(&all), [jazz, live, ("Solo", "solo.mp3", 1)]);
    assert!(under("/r1/").await.unwrap().is_empty());

    let counts = database.artist_album_counts(Some("/r1")).await.unwrap();
    assert_eq!(counts, [("Queen".to_string(), 1)]);
}

#[tokio::test]
async fn album_list_and_search_media_in_filter_by_root() {
    let database = two_roots().await;
    let r2 = database
        .album_list("alphabeticalByName", 10, Some("/r2"))
        .await
        .unwrap();
    assert_eq!(r2.len(), 1);
    assert_eq!(r2[0].name, "Live");
    let all = database
        .album_list("alphabeticalByName", 10, None)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    // search_media sin raíz ve todo; con raíz, solo esa.
    assert_eq!(
        database
            .search_media_in("01", 10, None)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        database
            .search_media_in("01", 10, Some("/r1"))
            .await
            .unwrap()
            .len(),
        1
    );
}
