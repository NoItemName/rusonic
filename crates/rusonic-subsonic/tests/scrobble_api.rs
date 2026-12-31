//! scrobble vía HTTP.

mod common;

use common::{body_of, browse_state, get_st, urlencode, AUTH};

#[tokio::test]
async fn scrobble_without_id_is_code_10() {
    let st = browse_state("scrobble-10").await;
    let body = body_of(get_st(&format!("/rest/scrobble?{AUTH}"), st).await).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn scrobble_mismatched_times_is_code_0() {
    let st = browse_state("scrobble-ts").await;
    // 1 id con 2 times -> error genérico (mismo check que el reference).
    let uri = format!("/rest/scrobble?{AUTH}&id=/m/Queen/Jazz/01%20t.mp3&time=100&time=200");
    let body = body_of(get_st(&uri, st).await).await;
    assert!(body.contains(r#"code="0""#), "got: {body}");
}

#[tokio::test]
async fn scrobble_unknown_id_is_ok_and_skipped() {
    let st = browse_state("scrobble-miss").await;
    // Pista inexistente: se ignora en silencio (igual que el reference).
    let body = body_of(get_st(&format!("/rest/scrobble?{AUTH}&id=/no/existe.mp3"), st).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
}

#[tokio::test]
async fn scrobble_increments_play_count() {
    let st = browse_state("scrobble-ok").await;
    let path = "/m/Queen/Jazz/01 t.mp3";
    const T: i64 = 1_700_000_000_000;
    let scrobble = |time: Option<i64>| {
        let mut uri = format!("/rest/scrobble?{AUTH}&id={}", urlencode(path));
        if let Some(t) = time {
            uri.push_str(&format!("&time={t}"));
        }
        uri
    };
    // Primer scrobble con time explícito: se guarda ese valor.
    let body = body_of(get_st(&scrobble(Some(T)), st.clone()).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert_eq!(st.db.play_count(path).await.unwrap(), 1);
    assert_eq!(st.db.play_date_ms(path).await.unwrap(), Some(T));

    // Scrobble apenas 10 s después (dentro de la ventana de 30 s): no
    // acumula y no mueve la fecha.
    let body = body_of(get_st(&scrobble(Some(T + 10_000)), st.clone()).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert_eq!(st.db.play_count(path).await.unwrap(), 1);
    assert_eq!(st.db.play_date_ms(path).await.unwrap(), Some(T));

    // Apenas fuera de la ventana (31 s): sí acumula.
    let body = body_of(get_st(&scrobble(Some(T + 31_000)), st.clone()).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert_eq!(st.db.play_count(path).await.unwrap(), 2);
    assert_eq!(st.db.play_date_ms(path).await.unwrap(), Some(T + 31_000));

    // Sin time: ahora; repetido de inmediato se deduplica.
    let body = body_of(get_st(&scrobble(None), st.clone()).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert_eq!(st.db.play_count(path).await.unwrap(), 3);
    let now = st.db.play_date_ms(path).await.unwrap().unwrap();
    let body = body_of(get_st(&scrobble(None), st.clone()).await).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert_eq!(st.db.play_count(path).await.unwrap(), 3);
    assert_eq!(st.db.play_date_ms(path).await.unwrap(), Some(now));
}
