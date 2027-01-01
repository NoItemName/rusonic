//! Tests de integración de las carpetas de música (raíces) y su asignación
//! por usuario: id estable, sincronización, reemplazo de asignaciones y
//! consultas acotadas por raíz.

use rusonic_core::CoreError;
use rusonic_db::{folder_id, scope, Db};

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

#[tokio::test]
async fn folder_id_is_stable_and_distinct() {
    assert_eq!(folder_id(""), "cbf29ce484222325");
    assert_eq!(folder_id("/var/music"), folder_id("/var/music"));
    assert_ne!(folder_id("/var/music"), folder_id("/var/users/gaby"));
}

#[tokio::test]
async fn sync_folders_upserts_and_removes_stale() {
    let db = db().await;
    let roots = vec!["/m/a".to_owned(), "/m/b".to_owned()];
    db.sync_folders(&roots).await.unwrap();
    let folders = db.folders().await.unwrap();
    assert_eq!(folders.len(), 2);
    assert_eq!(folders[0].path, "/m/a");
    assert_eq!(folders[0].id, folder_id("/m/a"));
    assert_eq!(folders[0].name, "a");

    db.sync_folders(&["/m/b".to_owned(), "/m/c".to_owned()])
        .await
        .unwrap();
    let paths: Vec<_> = db
        .folders()
        .await
        .unwrap()
        .into_iter()
        .map(|f| f.path)
        .collect();
    assert_eq!(paths, ["/m/b", "/m/c"]);
}

#[tokio::test]
async fn assignment_is_replaced_and_kept_when_folder_disappears() {
    let db = db().await;
    db.create_user("ana", "p", None, false).await.unwrap();
    db.sync_folders(&["/m/a".into(), "/m/b".into()])
        .await
        .unwrap();
    let id_a = folder_id("/m/a");
    let id_b = folder_id("/m/b");
    db.set_user_folders("ana", &[id_a.clone(), id_b.clone()])
        .await
        .unwrap();
    let mut ids = db.user_folder_ids("ana").await.unwrap();
    ids.sort();
    let mut expected = vec![id_a.clone(), id_b.clone()];
    expected.sort();
    assert_eq!(ids, expected);
    assert_eq!(
        db.user_folders("ana").await.unwrap(),
        ["/m/a".to_owned(), "/m/b".to_owned()]
    );
    // Duplicados no fallan.
    db.set_user_folders("ana", &[id_a.clone(), id_a.clone()])
        .await
        .unwrap();
    assert_eq!(db.user_folder_ids("ana").await.unwrap(), vec![id_a.clone()]);

    // La carpeta desaparece del arranque: la asignación queda guardada.
    db.sync_folders(&["/m/b".into()]).await.unwrap();
    assert_eq!(db.user_folder_ids("ana").await.unwrap(), vec![id_a.clone()]);
    assert!(db.user_folders("ana").await.unwrap().is_empty());

    // Reaparece: vuelve a valer.
    db.sync_folders(&["/m/a".into()]).await.unwrap();
    assert_eq!(db.user_folders("ana").await.unwrap(), ["/m/a".to_owned()]);
}

#[tokio::test]
async fn assignment_rejects_unknown_user_or_folder() {
    let db = db().await;
    db.sync_folders(&["/m/a".into()]).await.unwrap();
    let id = folder_id("/m/a");
    assert!(matches!(
        db.set_user_folders("nadie", std::slice::from_ref(&id))
            .await,
        Err(CoreError::NotFound(_))
    ));
    db.create_user("ana", "p", None, false).await.unwrap();
    let err = db
        .set_user_folders("ana", &["nope".into()])
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::InvalidInput(_)));
    assert!(db.user_folder_ids("ana").await.unwrap().is_empty());
}

#[tokio::test]
async fn deleting_user_removes_assignments() {
    let db = db().await;
    db.create_user("root", "p", None, true).await.unwrap();
    db.create_user("ana", "p", None, false).await.unwrap();
    db.sync_folders(&["/m/a".into()]).await.unwrap();
    let id = folder_id("/m/a");
    db.set_user_folders("ana", std::slice::from_ref(&id))
        .await
        .unwrap();
    db.delete_user("ana").await.unwrap();
    assert!(db.user_folder_ids("ana").await.unwrap().is_empty());
}

#[tokio::test]
async fn scoped_queries_union_roots_and_empty_scope_is_default_closed() {
    use rusonic_core::MediaFile;
    use rusonic_db::Star;

    let db = db().await;
    let song = |root: &str, name: &str| MediaFile {
        path: format!("{root}/{name}"),
        title: format!("Tema {name}"),
        artist: Some("Queen".into()),
        album: Some("Jazz".into()),
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: Some("Rock".into()),
        duration_ms: Some(1000),
        size: 1,
        mtime: 0,
        format: "mp3".into(),
        root: root.into(),
        physical_path: None,
        start_ms: None,
    };
    db.upsert_media_files(&[song("/r1", "1.mp3"), song("/r2", "2.mp3")])
        .await
        .unwrap();
    db.set_stars(
        "ana",
        &[
            Star::Song("/r1/1.mp3".into()),
            Star::Song("/r2/2.mp3".into()),
            Star::Album {
                artist: "Queen".into(),
                name: "Jazz".into(),
            },
            Star::Artist("Queen".into()),
        ],
        true,
    )
    .await
    .unwrap();

    let both = scope(&["/r1".into(), "/r2".into()]);
    let only_r1 = scope(&["/r1".into()]);
    let none = Some("");
    assert_eq!(db.artist_index(Some(&both)).await.unwrap().len(), 1);
    assert_eq!(db.artist_index(Some(&both)).await.unwrap()[0].1, 1);
    assert!(db.artist_index(none).await.unwrap().is_empty());
    assert_eq!(
        db.albums_of_artist("Queen", Some(&both))
            .await
            .unwrap()
            .len(),
        1
    );
    let cards = db.albums_of_artist("Queen", Some(&only_r1)).await.unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].0, "Jazz");
    assert_eq!(
        db.album_tracks("Queen", "Jazz", Some(&both))
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(db
        .album_tracks("Queen", "Jazz", none)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        db.songs_of_album_in("Queen", "Jazz", Some(&both))
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        db.songs_of_album_in("Queen", "Jazz", Some(&only_r1))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(db
        .songs_of_album_in("Queen", "Jazz", none)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        db.search_media_in("Tema", 10, Some(&both))
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(db
        .search_media_in("Tema", 10, none)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(db.artist_album_counts(Some(&both)).await.unwrap().len(), 1);
    assert!(db.artist_album_counts(none).await.unwrap().is_empty());
    assert_eq!(
        db.albums_with_artist("Queen", Some(&both))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(db
        .albums_with_artist("Queen", none)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(db.genres(Some(&both)).await.unwrap().len(), 1);
    assert!(db.genres(none).await.unwrap().is_empty());
    assert_eq!(
        db.album_list("alphabeticalByArtist", 10, Some(&both))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(db
        .album_list("alphabeticalByArtist", 10, none)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        db.random_songs(Some(&both), None, 10).await.unwrap().len(),
        2
    );
    assert!(db.random_songs(none, None, 10).await.unwrap().is_empty());
    let starred = db.starred("ana", Some(&both)).await.unwrap();
    assert_eq!(
        (
            starred.songs.len(),
            starred.albums.len(),
            starred.artists.len()
        ),
        (2, 1, 1)
    );
    let starred = db.starred("ana", none).await.unwrap();
    assert_eq!(
        (
            starred.songs.len(),
            starred.albums.len(),
            starred.artists.len()
        ),
        (0, 0, 0)
    );
    assert_eq!(db.starred_songs("ana", Some(&both)).await.unwrap().len(), 2);
    assert!(db.starred_songs("ana", none).await.unwrap().is_empty());
}
