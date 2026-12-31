//! Tests de integración de las anotaciones vía la API pública: ratings y
//! favoritos (star roundtrip básico).

use rusonic_db::Db;

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

#[tokio::test]
async fn rating_roundtrip_and_remove() {
    let database = db().await;
    // Sin rating: None.
    assert!(database
        .get_rating("u", "/a/1.mp3")
        .await
        .unwrap()
        .is_none());

    database.set_rating("u", "/a/1.mp3", Some(4)).await.unwrap();
    assert_eq!(database.get_rating("u", "/a/1.mp3").await.unwrap(), Some(4));

    // Upsert: cambia el rating existente.
    database.set_rating("u", "/a/1.mp3", Some(2)).await.unwrap();
    assert_eq!(database.get_rating("u", "/a/1.mp3").await.unwrap(), Some(2));

    // Aislado por usuario.
    assert!(database
        .get_rating("otro", "/a/1.mp3")
        .await
        .unwrap()
        .is_none());

    // ratings() lista todos los del usuario.
    database.set_rating("u", "/b/2.mp3", Some(5)).await.unwrap();
    assert_eq!(
        database.ratings("u").await.unwrap(),
        vec![("/a/1.mp3".to_string(), 2), ("/b/2.mp3".to_string(), 5),]
    );

    // None quita el rating.
    database.set_rating("u", "/a/1.mp3", None).await.unwrap();
    assert!(database
        .get_rating("u", "/a/1.mp3")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn star_roundtrip() {
    let database = db().await;
    assert!(database.starred_paths("u").await.unwrap().is_empty());

    database.set_starred("u", "/a/1.mp3").await.unwrap();
    // Idempotente.
    database.set_starred("u", "/a/1.mp3").await.unwrap();
    database.set_starred("u", "/b/2.mp3").await.unwrap();
    assert_eq!(
        database.starred_paths("u").await.unwrap(),
        vec!["/a/1.mp3".to_string(), "/b/2.mp3".to_string()]
    );

    database.unset_starred("u", "/a/1.mp3").await.unwrap();
    assert_eq!(
        database.starred_paths("u").await.unwrap(),
        vec!["/b/2.mp3".to_string()]
    );
}
