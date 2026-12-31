//! Tests de integración de usuarios: creación, validación, contraseñas,
//! claves de API, el último administrador y limpieza de datos al borrar.

use rusonic_core::CoreError;
use rusonic_db::Db;

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

fn message(result: Result<(), CoreError>) -> String {
    match result.unwrap_err() {
        CoreError::InvalidInput(message) => message,
        other => panic!("se esperaba InvalidInput: {other}"),
    }
}

#[tokio::test]
async fn create_user_then_get_user_by_name() {
    let db = db().await;
    db.create_user("admin", "secreto", Some("key-123"), true)
        .await
        .unwrap();
    let u = db.get_user("admin").await.unwrap().unwrap();
    assert_eq!(u.username, "admin");
    assert!(u.admin);
    // La contraseña se almacena como hash bcrypt, no en claro.
    assert!(
        u.password_hash.starts_with("$2b$"),
        "got: {}",
        u.password_hash
    );
    assert!(rusonic_core::password_matches("secreto", Some(&u)));
    assert!(!rusonic_core::password_matches("otro", Some(&u)));
    assert_eq!(u.api_key.as_deref(), Some("key-123"));
    assert!(db.get_user("nadie").await.unwrap().is_none());
}

#[tokio::test]
async fn create_user_validates_name_and_password() {
    let db = db().await;
    db.create_user("Pepe", "x", None, false).await.unwrap();
    for duplicate in ["Pepe", "pepe"] {
        let err = message(db.create_user(duplicate, "y", None, false).await);
        assert!(err.contains("ya existe"), "got: {err}");
    }
    message(db.create_user("con espacio", "x", None, false).await);
    message(db.create_user("ana", "", None, false).await);
    message(db.create_user("ana", &"x".repeat(73), None, false).await);
    assert_eq!(db.user_count().await.unwrap(), 1);
}

#[tokio::test]
async fn all_users_lists_everyone_sorted() {
    let db = db().await;
    assert_eq!(db.user_count().await.unwrap(), 0);
    db.create_user("zeke", "p", None, false).await.unwrap();
    db.create_user("alice", "p", None, true).await.unwrap();
    let users = db.all_users().await.unwrap();
    let users: Vec<_> = users
        .iter()
        .map(|u| (u.username.as_str(), u.admin))
        .collect();
    assert_eq!(users, [("alice", true), ("zeke", false)]);
    assert_eq!(db.user_count().await.unwrap(), 2);
}

#[tokio::test]
async fn set_password_replaces_the_hash_even_for_the_same_password() {
    let db = db().await;
    db.create_user("ana", "vieja", Some("k"), true)
        .await
        .unwrap();
    let before = db.get_user("ana").await.unwrap().unwrap();
    let after = db.set_password("ana", "nueva").await.unwrap();
    assert_eq!(db.get_user("ana").await.unwrap().unwrap(), after);
    assert!(rusonic_core::password_matches("nueva", Some(&after)));
    assert!(!rusonic_core::password_matches("vieja", Some(&after)));
    assert_eq!(after.api_key.as_deref(), Some("k"));
    assert!(after.admin);

    // La UI cierra sesiones comparando el hash: tiene que cambiar siempre.
    let again = db.set_password("ana", "nueva").await.unwrap();
    assert_ne!(again.password_hash, after.password_hash);
    assert_ne!(after.password_hash, before.password_hash);

    message(db.set_password("ana", "").await.map(|_| ()));
    let missing = db.set_password("nadie", "x").await.unwrap_err();
    assert!(matches!(missing, CoreError::NotFound(_)), "got: {missing}");
    assert_eq!(db.get_user("ana").await.unwrap().unwrap(), again);
}

#[tokio::test]
async fn api_key_is_assigned_replaced_and_revoked() {
    let db = db().await;
    db.create_user("ana", "p", None, false).await.unwrap();
    db.create_user("bob", "p", None, false).await.unwrap();
    for key in [Some("k1"), Some("k2"), None] {
        db.set_api_key("ana", key).await.unwrap();
        let ana = db.get_user("ana").await.unwrap().unwrap();
        assert_eq!(ana.api_key.as_deref(), key);
    }
    // Identifica al usuario por sí sola: no se puede repetir.
    db.set_api_key("ana", Some("k")).await.unwrap();
    assert!(db.set_api_key("bob", Some("k")).await.is_err());
    let missing = db.set_api_key("nadie", None).await.unwrap_err();
    assert!(matches!(missing, CoreError::NotFound(_)), "got: {missing}");
}

#[tokio::test]
async fn last_admin_cannot_leave() {
    let db = db().await;
    db.create_user("ana", "p", None, true).await.unwrap();
    db.create_user("bob", "p", None, false).await.unwrap();
    for result in [
        db.set_admin("ana", false).await,
        db.delete_user("ana").await,
    ] {
        let err = message(result);
        assert!(err.contains("único administrador"), "got: {err}");
    }
    assert!(db.get_user("ana").await.unwrap().unwrap().admin);

    // Confirmar el rol que ya tiene no es un cambio.
    db.set_admin("ana", true).await.unwrap();
    db.set_admin("bob", false).await.unwrap();

    db.set_admin("bob", true).await.unwrap();
    db.set_admin("ana", false).await.unwrap();
    assert!(!db.get_user("ana").await.unwrap().unwrap().admin);
    db.delete_user("ana").await.unwrap();
    for result in [
        db.set_admin("ana", true).await,
        db.set_admin("ana", false).await,
        db.delete_user("ana").await,
    ] {
        let err = result.unwrap_err();
        assert!(matches!(err, CoreError::NotFound(_)), "got: {err}");
    }
}

#[tokio::test]
async fn new_user_does_not_inherit_what_a_late_request_left() {
    let db = db().await;
    db.create_playlist("Tardía", "ana", &["/m/a.mp3".to_owned()])
        .await
        .unwrap();
    db.set_starred("ana", "/m/a.mp3").await.unwrap();
    db.create_user("ana", "p", None, false).await.unwrap();
    assert_eq!(db.playlist_count("ana").await.unwrap(), 0);
    assert!(db.starred_paths("ana").await.unwrap().is_empty());
}
