//! Handlers de browse vía HTTP (indexes, artist, album, song, search, genres,
//! albumList2).

mod common;

use common::{body_of, browse_state, get_st, weird_state, AUTH};
use rusonic_core::MediaFile;

#[tokio::test]
async fn browse_endpoints_require_auth() {
    let st = browse_state("browse-auth").await;
    let res = get_st("/rest/getIndexes", st).await;
    let body = body_of(res).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn get_indexes_lists_artists_by_initial() {
    let st = browse_state("indexes").await;
    let body = body_of(get_st(&format!("/rest/getIndexes?{AUTH}"), st).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    // ABBA bajo A, Queen bajo Q.
    assert!(body.contains(r#"<index name="A">"#), "got: {body}");
    assert!(body.contains(r#"<index name="Q">"#), "got: {body}");
    assert!(body.contains(r#"name="ABBA""#), "got: {body}");
    assert!(body.contains(r#"name="Queen""#), "got: {body}");
}

#[tokio::test]
async fn get_indexes_keeps_each_initial_in_one_block() {
    // Mismo inicial en mayúsculas y minúsculas -> un solo bloque de índice.
    let st = browse_state("indexes-case").await;
    for artist in ["queen", "QUEEN"] {
        let mf = MediaFile {
            path: format!("/m/{artist}/X/01 x.mp3"),
            title: "X".into(),
            artist: Some(artist.into()),
            album: Some("X".into()),
            album_artist: None,
            track: Some(1),
            disc: None,
            year: None,
            genre: None,
            duration_ms: None,
            size: 10,
            mtime: 1_700_000_000,
            format: "mp3".into(),
            root: "/m".into(),
            physical_path: None,
            start_ms: None,
        };
        st.db.upsert_media_file(&mf).await.unwrap();
    }
    let body = body_of(get_st(&format!("/rest/getIndexes?{AUTH}"), st).await).await;
    // Cada nombre de índice aparece una única vez.
    for initial in ["A", "Q"] {
        let tag = format!(r#"<index name="{initial}">"#);
        assert_eq!(
            body.matches(&tag).count(),
            1,
            "initial {initial} duplicated: {body}"
        );
    }
}

#[tokio::test]
async fn get_indexes_ignores_configured_articles() {
    let st = browse_state("indexes-articles").await;
    // Default de la migración: "Los" se ignora -> bajo L no hay nada,
    // "Los Abuelos" indexa bajo A.
    let mf = MediaFile {
        path: "/m/Los Abuelos de la Nada/Jazz/01 x.mp3".into(),
        title: "X".into(),
        artist: Some("Los Abuelos de la Nada".into()),
        album: Some("Jazz".into()),
        album_artist: None,
        track: Some(1),
        disc: None,
        year: None,
        genre: None,
        duration_ms: None,
        size: 10,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: "/m".into(),
        physical_path: None,
        start_ms: None,
    };
    st.db.upsert_media_file(&mf).await.unwrap();
    let body = body_of(get_st(&format!("/rest/getIndexes?{AUTH}"), st.clone()).await).await;
    assert!(
        body.contains(r#"ignoredArticles="The El La Los Las Le Les""#),
        "got: {body}"
    );
    assert!(
        !body.contains(r#"<index name="L">"#),
        "L should be empty: {body}"
    );
    // El artista aparece dentro del bloque A (el mismo con Queen/ABBA).
    let a_block = body
        .split_once(r#"<index name="A">"#)
        .unwrap()
        .1
        .split_once("</index>")
        .unwrap()
        .0;
    assert!(
        a_block.contains(r#"name="Los Abuelos de la Nada""#),
        "got: {body}"
    );

    // La config es editable: sin artículos ignorados, vuelve bajo L.
    st.db.set_setting("ignoredArticles", "").await.unwrap();
    let body = body_of(get_st(&format!("/rest/getIndexes?{AUTH}"), st).await).await;
    assert!(
        body.contains(r#"<index name="L">"#),
        "L should appear: {body}"
    );
    assert!(
        !body.contains(r#"ignoredArticles="The El La Los Las Le Les""#),
        "got: {body}"
    );
}

#[tokio::test]
async fn get_artist_lists_albums() {
    let st = browse_state("artist").await;
    let uri = format!("/rest/getArtist?{AUTH}&id=Queen");
    let body = body_of(get_st(&uri, st).await).await;
    assert!(body.contains(r#"<artist id="Queen""#), "got: {body}");
    assert!(
        body.contains(
            r#"<album id="album:Queen/Jazz" name="Jazz" artist="Queen" artistId="Queen" coverArt="/m/Queen/Jazz/01 t.mp3""#
        ),
        "got: {body}"
    );
    assert!(body.contains(r#"songCount="2""#), "got: {body}");
    assert!(body.contains(r#"year="1975""#), "got: {body}");
}

#[tokio::test]
async fn get_artist_unknown_is_code_70() {
    let st = browse_state("artist-70").await;
    let uri = format!("/rest/getArtist?{AUTH}&id=Nadie");
    let body = body_of(get_st(&uri, st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn get_artist_without_id_is_code_10() {
    let st = browse_state("artist-10").await;
    let body = body_of(get_st(&format!("/rest/getArtist?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn get_album_lists_songs() {
    let st = browse_state("album").await;
    let uri = format!("/rest/getAlbum?{AUTH}&id=album:Queen/Jazz");
    let body = body_of(get_st(&uri, st).await).await;
    assert!(
        body.contains(
            r#"<album id="album:Queen/Jazz" name="Jazz" artist="Queen" artistId="Queen" coverArt="/m/Queen/Jazz/01 t.mp3" songCount="2" year="1975">"#
        ),
        "got: {body}"
    );
    assert!(body.contains(r#"title="T1""#), "got: {body}");
    assert!(body.contains(r#"title="T2""#), "got: {body}");
    // Orden por pista.
    let t1 = body.find(r#"title="T1""#).unwrap();
    let t2 = body.find(r#"title="T2""#).unwrap();
    assert!(t1 < t2, "got: {body}");
}

#[tokio::test]
async fn get_song_returns_metadata() {
    let st = browse_state("song").await;
    let uri = format!("/rest/getSong?{AUTH}&id=/m/Queen/Jazz/01%20t.mp3");
    let body = body_of(get_st(&uri, st).await).await;
    // Un solo elemento: anidado, el cliente lee una canción sin id.
    assert_eq!(body.matches("<song").count(), 1, "got: {body}");
    assert!(body.contains(r#"title="T1""#), "got: {body}");
    assert!(body.contains(r#"artist="Queen""#), "got: {body}");
    assert!(body.contains(r#"duration="3""#), "got: {body}");
    assert!(body.contains(r#"type="music""#), "got: {body}");
}

#[tokio::test]
async fn get_song_unknown_path_is_code_70() {
    let st = browse_state("song-70").await;
    let uri = format!("/rest/getSong?{AUTH}&id=/m/nope.mp3");
    let body = body_of(get_st(&uri, st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn search_matches_title_artist_album() {
    let st = browse_state("search").await;
    let body = body_of(get_st(&format!("/rest/search?{AUTH}&query=Jazz"), st.clone()).await).await;
    assert!(body.contains(r#"<searchResult2"#), "got: {body}");
    assert!(body.contains(r#"totalHits="2""#), "got: {body}");
    // El álbum Jazz aparece y las pistas T1/T2.
    assert!(
        body.contains(r#"<album id="album:Queen/Jazz""#),
        "got: {body}"
    );
    assert!(body.contains(r#"title="T1""#), "got: {body}");

    // Búsqueda por artista.
    let body = body_of(get_st(&format!("/rest/search?{AUTH}&query=ABBA"), st.clone()).await).await;
    assert!(body.contains(r#"<artist id="ABBA""#), "got: {body}");

    // Sin query -> 10.
    let body = body_of(get_st(&format!("/rest/search?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn get_indexes_groups_nonalpha_initials_under_hash() {
    let st = weird_state("hash").await;
    let body = body_of(get_st(&format!("/rest/getIndexes?{AUTH}"), st).await).await;
    assert!(body.contains(r##"<index name="#">"##), "got: {body}");
    assert!(body.contains(r#"name="1999""#), "got: {body}");
}

#[tokio::test]
async fn get_album_without_year_omits_year_attribute() {
    let st = weird_state("no-year").await;
    let uri = format!("/rest/getAlbum?{AUTH}&id=album:1999/Purple");
    let body = body_of(get_st(&uri, st).await).await;
    assert!(
        body.contains(r#"<album id="album:1999/Purple""#),
        "got: {body}"
    );
    assert!(!body.contains("year="), "got: {body}");
}

#[tokio::test]
async fn get_genres_counts_songs_and_albums() {
    let st = browse_state("genres").await;
    let body = body_of(get_st(&format!("/rest/getGenres?{AUTH}"), st).await).await;
    assert!(
        body.contains(r#"<genre songCount="2" albumCount="1">Rock</genre>"#),
        "got: {body}"
    );
    // Sin género (V1) no aparece.
    assert!(!body.contains(">Pop<"), "got: {body}");
}

#[tokio::test]
async fn get_genres_empty_library() {
    let st = browse_state("genres-empty").await;
    st.db.upsert_media_files(&[]).await.unwrap();
    // Biblioteca vacía -> lista vacía sin error.
    let body = body_of(get_st(&format!("/rest/getGenres?{AUTH}"), st).await).await;
    assert!(body.contains(r#"<genres>"#), "got: {body}");
}

#[tokio::test]
async fn get_genres_skips_blank_names() {
    // Un género vacío (o solo espacios) no debe aparecer en la lista.
    let st = browse_state("genres-blank").await;
    let mf = MediaFile {
        path: "/m/Blank/X/01 x.mp3".into(),
        title: "X".into(),
        artist: Some("Blank".into()),
        album: Some("X".into()),
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: Some("   ".into()),
        duration_ms: None,
        size: 10,
        mtime: 1_700_000_000,
        format: "mp3".into(),
        root: "/m".into(),
        physical_path: None,
        start_ms: None,
    };
    st.db.upsert_media_file(&mf).await.unwrap();
    let body = body_of(get_st(&format!("/rest/getGenres?{AUTH}"), st).await).await;
    assert!(!body.contains("> </genre>"), "got: {body}");
    assert!(!body.contains("<genre/>"), "got: {body}");
}

#[tokio::test]
async fn get_album_list2_requires_type() {
    let st = browse_state("list2-10").await;
    let body = body_of(get_st(&format!("/rest/getAlbumList2?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn get_album_list2_sorts_and_offsets() {
    let st = browse_state("list2").await;
    let uri = format!("/rest/getAlbumList2?{AUTH}&type=alphabeticalByName&size=10&offset=0");
    let body = body_of(get_st(&uri, st.clone()).await).await;
    assert!(body.contains(r#"<albumList2 offset="0""#), "got: {body}");
    // Orden alfabético: Hits < Jazz; ambos con songCount y artista.
    let hits = r#"<album id="album:ABBA/Hits""#;
    let hits = body.find(hits).expect("Hits en body");
    let jazz = r#"<album id="album:Queen/Jazz""#;
    let jazz = body.find(jazz).expect("Jazz en body");
    assert!(hits < jazz, "got: {body}");
    assert!(body.contains(r#"songCount="2""#), "got: {body}");
    assert!(body.contains(r#"year="1975""#), "got: {body}");
    // Atributos del reference: artistId, coverArt, duration, genre, created.
    assert!(body.contains(r#"artistId="Queen""#), "got: {body}");
    assert!(
        body.contains(r#"coverArt="/m/Queen/Jazz/01 t.mp3""#),
        "got: {body}"
    );
    assert!(body.contains(r#"duration="5""#), "got: {body}"); // 3+2 s
    assert!(body.contains(r#"genre="Rock""#), "got: {body}");
    assert!(
        body.contains(r#"created="2023-11-14T22:13:20Z""#),
        "got: {body}"
    );

    // Offset salta el primero.
    let uri = format!("/rest/getAlbumList2?{AUTH}&type=alphabeticalByName&size=10&offset=1");
    let body = body_of(get_st(&uri, st.clone()).await).await;
    assert!(!body.contains(r#"name="Hits""#), "got: {body}");
    assert!(body.contains(r#"name="Jazz""#), "got: {body}");
}

#[tokio::test]
async fn get_album_list2_default_and_unknown_sort() {
    let st = browse_state("list2-default").await;
    // type inválido cae al default sin error.
    let uri = format!("/rest/getAlbumList2?{AUTH}&type=nope");
    let body = body_of(get_st(&uri, st.clone()).await).await;
    assert!(body.contains(r#"<albumList2"#), "got: {body}");
    // size por defecto (10) sin parámetro size.
    let uri = format!("/rest/getAlbumList2?{AUTH}&type=random");
    let body = body_of(get_st(&uri, st.clone()).await).await;
    assert!(body.contains(r#"<albumList2"#), "got: {body}");
}

#[tokio::test]
async fn get_album_list2_highest_sorts_by_total_plays() {
    let st = browse_state("list2-highest").await;
    // Scrobbles espaciados fuera de la ventana de deduplicación (30 s):
    // Jazz acumula 3 y Hits ninguna, así que highest lo lidera.
    for i in 0..3 {
        st.db
            .increment_play_count(
                "/m/Queen/Jazz/01 t.mp3",
                Some(1_700_000_000_000 + i * 60_000),
            )
            .await
            .unwrap();
    }
    let uri = format!("/rest/getAlbumList2?{AUTH}&type=highest");
    let body = body_of(get_st(&uri, st).await).await;
    let jazz = body
        .find(r#"<album id="album:Queen/Jazz""#)
        .expect("Jazz en body");
    let hits = body
        .find(r#"<album id="album:ABBA/Hits""#)
        .expect("Hits en body");
    assert!(jazz < hits, "got: {body}");
}
