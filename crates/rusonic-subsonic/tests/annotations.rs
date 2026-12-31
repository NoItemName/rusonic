//! setRating / getRatings y star / getStarred vía HTTP.

mod common;

use common::{body_of, browse_state, get_st, AUTH};

#[tokio::test]
async fn set_rating_requires_id_and_rating() {
    let st = browse_state("rating-req").await;
    let body = body_of(get_st(&format!("/rest/setRating?{AUTH}"), st.clone()).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
    let body =
        body_of(get_st(&format!("/rest/setRating?{AUTH}&id=/a/1.mp3"), st.clone()).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn set_rating_rejects_bad_values() {
    let st = browse_state("rating-bad").await;
    let body = body_of(
        get_st(
            &format!("/rest/setRating?{AUTH}&id=/a/1.mp3&rating=abc"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
    let body =
        body_of(get_st(&format!("/rest/setRating?{AUTH}&id=/a/1.mp3&rating=9"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn set_rating_then_get_ratings_roundtrip() {
    let st = browse_state("rating-ok").await;
    // Rating 0 = quitar.
    let body = body_of(
        get_st(
            &format!("/rest/setRating?{AUTH}&id=/a/1.mp3&rating=0"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");

    let body = body_of(
        get_st(
            &format!("/rest/setRating?{AUTH}&id=/a/1.mp3&rating=4"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    let body = body_of(
        get_st(
            &format!("/rest/setRating?{AUTH}&id=/b/2.mp3&rating=5"),
            st.clone(),
        )
        .await,
    )
    .await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");

    // El rating persiste y aparece en getRatings.
    let body = body_of(get_st(&format!("/rest/getRatings?{AUTH}"), st).await).await;
    assert!(body.contains(r#"id="/a/1.mp3">4"#), "got: {body}");
    assert!(body.contains(r#"id="/b/2.mp3">5"#), "got: {body}");
}

#[tokio::test]
async fn get_starred_empty_and_with_song() {
    let st = browse_state("starred").await;
    // Sin estrellas: lista vacía.
    let body = body_of(get_st(&format!("/rest/getStarred?{AUTH}"), st.clone()).await).await;
    assert!(body.contains(r#"<starred>"#), "got: {body}");

    // Con estrella (vía db; no hay endpoint setStar todavía).
    st.db
        .set_starred("admin", "/m/Queen/Jazz/01 t.mp3")
        .await
        .unwrap();
    let body = body_of(get_st(&format!("/rest/getStarred2?{AUTH}"), st).await).await;
    assert!(
        body.contains(r#"<song id="/m/Queen/Jazz/01 t.mp3""#),
        "got: {body}"
    );
    assert!(body.contains(r#"title="T1""#), "got: {body}");
}

#[tokio::test]
async fn get_starred_skips_missing_files() {
    let st = browse_state("starred-gone").await;
    // Estrella que apunta a un archivo inexistente: se ignora sin error.
    st.db.set_starred("admin", "/no/existe.mp3").await.unwrap();
    let body = body_of(get_st(&format!("/rest/getStarred?{AUTH}"), st).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert!(!body.contains("/no/existe.mp3"), "got: {body}");
}
