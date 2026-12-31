//! getUser / getUsers vía HTTP.

mod common;

use common::{body_of, browse_state, get_st, AUTH};

#[tokio::test]
async fn get_user_self_or_admin_ok() {
    let st = browse_state("users").await;
    // Usuario propio (admin en este test).
    let body =
        body_of(get_st(&format!("/rest/getUser?{AUTH}&username=admin"), st.clone()).await).await;
    assert!(body.contains(r#"<user username="admin""#), "got: {body}");
    assert!(body.contains(r#"adminRole="true""#), "got: {body}");
}

#[tokio::test]
async fn get_user_unknown_is_code_70() {
    let st = browse_state("users-70").await;
    let body = body_of(get_st(&format!("/rest/getUser?{AUTH}&username=nadie"), st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn get_user_without_username_is_code_10() {
    let st = browse_state("users-10").await;
    let body = body_of(get_st(&format!("/rest/getUser?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn get_users_as_admin_lists_all() {
    let st = browse_state("users-all").await;
    st.db.create_user("nobody", "p", None, false).await.unwrap();
    let body = body_of(get_st(&format!("/rest/getUsers?{AUTH}"), st).await).await;
    assert!(body.contains(r#"<users>"#), "got: {body}");
    assert!(body.contains(r#"<user username="admin""#), "got: {body}");
    assert!(body.contains(r#"<user username="nobody""#), "got: {body}");
}

#[tokio::test]
async fn get_users_as_non_admin_is_code_50() {
    let st = browse_state("users-50").await;
    st.db
        .create_user("nobody", "pass2", None, false)
        .await
        .unwrap();
    let uri = "/rest/getUsers?u=nobody&p=pass2&v=1.16.1&c=test";
    let body = body_of(get_st(uri, st).await).await;
    assert!(body.contains(r#"code="50""#), "got: {body}");
}

#[tokio::test]
async fn get_music_folders_exposes_scanner_dir() {
    let st = browse_state("folders").await;
    let root = st.scanner.music_dirs()[0].to_string_lossy().into_owned();
    let body = body_of(get_st(&format!("/rest/getMusicFolders?{AUTH}"), st).await).await;
    // El id es el hash estable de la ruta (no la posición 1-based).
    let expected = format!(r#"<musicFolder id="{}""#, rusonic_db::folder_id(&root));
    assert!(body.contains(&expected), "got: {body}");
    assert!(!body.contains(r#"id="1""#), "got: {body}");
    // El nombre es el directorio temporal del test (músic + nombre).
    assert!(body.contains("name="), "got: {body}");
}
