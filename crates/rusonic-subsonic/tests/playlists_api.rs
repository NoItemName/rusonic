//! CRUD de playlists vía HTTP (el harness de edición está en tests/playlists.rs).

mod common;

use common::{body_of, browse_state, get_st, AUTH};

#[tokio::test]
async fn create_playlist_requires_name() {
    let st = browse_state("pl-req").await;
    let body = body_of(get_st(&format!("/rest/createPlaylist?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn playlist_crud_over_http() {
    let st = browse_state("pl-crud").await;
    // Crear con una canción.
    let body = body_of(
        get_st(
            &format!("/rest/createPlaylist?{AUTH}&name=Mix&songId=/m/Queen/Jazz/01%20t.mp3"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");

    // Listar: aparece la playlist con sus datos.
    let body = body_of(get_st(&format!("/rest/getPlaylists?{AUTH}"), st.clone()).await).await;
    assert!(body.contains(r#"<playlists>"#), "got: {body}");
    assert!(body.contains(r#"name="Mix""#), "got: {body}");
    assert!(body.contains(r#"songCount="1""#), "got: {body}");
    assert!(body.contains(r#"created="20"#), "got: {body}");

    // Extraer el id para el detalle.
    let id = body
        .split("id=\"")
        .nth(1)
        .and_then(|s| s.split('\"').next())
        .and_then(|s| s.parse::<i64>().ok())
        .expect("id en body");

    // Detalle con la entrada.
    let body =
        body_of(get_st(&format!("/rest/getPlaylist?{AUTH}&id={id}"), st.clone()).await).await;
    assert!(
        body.contains(r#"<playlist id=""#) || body.contains(&format!("id=\"{id}\"")),
        "got: {body}"
    );
    assert!(
        body.contains(r#"<entry id="/m/Queen/Jazz/01 t.mp3""#),
        "got: {body}"
    );

    // Actualizar: renombrar.
    let body = body_of(
        get_st(
            &format!("/rest/updatePlaylist?{AUTH}&playlistId={id}&name=Mejor"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");

    // Borrar: ya no aparece (deletePlaylist usa `id` como el reference).
    let body =
        body_of(get_st(&format!("/rest/deletePlaylist?{AUTH}&id={id}"), st.clone()).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    let body = body_of(get_st(&format!("/rest/getPlaylists?{AUTH}"), st).await).await;
    assert!(!body.contains("Mejor"), "got: {body}");
}

#[tokio::test]
async fn get_playlist_missing_or_bad_id() {
    let st = browse_state("pl-miss").await;
    // Sin id -> 10.
    let body = body_of(get_st(&format!("/rest/getPlaylist?{AUTH}"), st.clone()).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
    // id no numérico -> 10.
    let body = body_of(get_st(&format!("/rest/getPlaylist?{AUTH}&id=abc"), st.clone()).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
    // inexistente -> 70.
    let body = body_of(get_st(&format!("/rest/getPlaylist?{AUTH}&id=999"), st.clone()).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn other_users_private_playlist_is_code_50() {
    let st = browse_state("pl-50").await;
    st.db
        .create_user("otro", "pass2", None, false)
        .await
        .unwrap();
    let id = st.db.create_playlist("Secreto", "otro", &[]).await.unwrap();

    // El dueño SÍ la ve.
    let uri = format!("/rest/getPlaylist?u=otro&p=pass2&v=1.16.1&c=test&id={id}");
    let body = body_of(get_st(&uri, st.clone()).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");

    // Un admin NO tiene permiso especial (igual que el reference).
    let body =
        body_of(get_st(&format!("/rest/getPlaylist?{AUTH}&id={id}"), st.clone()).await).await;
    assert!(body.contains(r#"code="50""#), "got: {body}");

    // Un tercero cualquiera tampoco.
    st.db
        .create_user("tercero", "pass3", None, false)
        .await
        .unwrap();
    let uri = format!("/rest/getPlaylist?u=tercero&p=pass3&v=1.16.1&c=test&id={id}");
    let body = body_of(get_st(&uri, st.clone()).await).await;
    assert!(body.contains(r#"code="50""#), "got: {body}");

    // Si la publica, todos la ven.
    st.db.update_playlist(id, None, true, None).await.unwrap();
    let uri = format!("/rest/getPlaylist?u=tercero&p=pass3&v=1.16.1&c=test&id={id}");
    let body = body_of(get_st(&uri, st).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
}

#[tokio::test]
async fn update_delete_foreign_playlist_is_code_50() {
    let st = browse_state("pl-write-50").await;
    st.db
        .create_user("otro", "pass2", None, false)
        .await
        .unwrap();
    let id = st.db.create_playlist("Secreto", "otro", &[]).await.unwrap();
    // Admin intenta escribir: 50 (sin permiso especial de admin).
    let body = body_of(
        get_st(
            &format!("/rest/updatePlaylist?{AUTH}&playlistId={id}&name=X"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="50""#), "got: {body}");
    let body =
        body_of(get_st(&format!("/rest/deletePlaylist?{AUTH}&id={id}"), st.clone()).await).await;
    assert!(body.contains(r#"code="50""#), "got: {body}");
}

#[tokio::test]
async fn playlist_handler_param_errors() {
    let st = browse_state("pl-params").await;
    // createPlaylist con playlistId no numérico -> 0.
    let body = body_of(
        get_st(
            &format!("/rest/createPlaylist?{AUTH}&playlistId=abc"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="0""#), "got: {body}");
    // createPlaylist con playlistId inexistente -> 70.
    let body = body_of(
        get_st(
            &format!("/rest/createPlaylist?{AUTH}&playlistId=999"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
    // updatePlaylist sin playlistId -> 10; con id malo -> 0; inexistente -> 70.
    let body = body_of(get_st(&format!("/rest/updatePlaylist?{AUTH}"), st.clone()).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
    let body = body_of(
        get_st(
            &format!("/rest/updatePlaylist?{AUTH}&playlistId=xyz"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="0""#), "got: {body}");
    let body = body_of(
        get_st(
            &format!("/rest/updatePlaylist?{AUTH}&playlistId=999"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
    // deletePlaylist sin id -> 10; id malo -> 0; inexistente -> 70.
    let body = body_of(get_st(&format!("/rest/deletePlaylist?{AUTH}"), st.clone()).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
    let body =
        body_of(get_st(&format!("/rest/deletePlaylist?{AUTH}&id=xyz"), st.clone()).await).await;
    assert!(body.contains(r#"code="0""#), "got: {body}");
    let body = body_of(get_st(&format!("/rest/deletePlaylist?{AUTH}&id=999"), st).await).await;
    assert!(body.contains(r#"code="70""#), "got: {body}");
}

#[tokio::test]
async fn update_playlist_public_and_songs() {
    let st = browse_state("pl-update-full").await;
    let id = st.db.create_playlist("P", "admin", &[]).await.unwrap();
    let body = body_of(
        get_st(
            &format!(
                "/rest/updatePlaylist?{AUTH}&playlistId={id}&public=true&songId=/m/Queen/Jazz/01%20t.mp3"
            ),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    let p = st.db.playlist_by_id(id).await.unwrap().unwrap();
    assert!(p.public);
    assert_eq!(p.song_count, 1);
}

#[tokio::test]
async fn create_playlist_with_playlist_id_replaces_songs() {
    let st = browse_state("pl-replace").await;
    let id = st.db.create_playlist("Vieja", "admin", &[]).await.unwrap();
    // createPlaylist con playlistId de una playlist propia reemplaza canciones.
    let body = body_of(
        get_st(
            &format!(
                "/rest/createPlaylist?{AUTH}&playlistId={id}&songId=/m/Queen/Jazz/01%20t.mp3&songId=/m/ABBA/Hits/01%20v.mp3"
            ),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    let p = st.db.playlist_by_id(id).await.unwrap().unwrap();
    assert_eq!(p.song_count, 2);
    // Sin songId deja la playlist vacía (comportamiento del reference).
    let body = body_of(
        get_st(
            &format!("/rest/createPlaylist?{AUTH}&playlistId={id}"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    let p = st.db.playlist_by_id(id).await.unwrap().unwrap();
    assert_eq!(p.song_count, 0);
}
