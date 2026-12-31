//! startScan / getScanStatus.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{body_of, state_with_dir, AUTH};
use rusonic_subsonic::router;
use tower::ServiceExt;

#[tokio::test]
async fn get_scan_status_returns_scan_status_xml() {
    let res = common::get(&format!("/rest/getScanStatus?{AUTH}")).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap(),
        "application/xml"
    );
    let body = body_of(res).await;
    assert!(body.contains(r#"status="ok""#), "got: {body}");
    assert!(
        body.contains(r#"<scanStatus scanning="false" count="0"/>"#),
        "got: {body}"
    );
    assert!(body.contains(r#"version="1.16.1""#), "got: {body}");
}

#[tokio::test]
async fn start_scan_indexes_library_then_reports_count() {
    let dir = common::music_dir("scan");
    std::fs::create_dir_all(dir.join("Album")).unwrap();
    std::fs::write(dir.join("Album/uno.mp3"), b"x").unwrap();
    std::fs::write(dir.join("Album/dos.mp3"), b"y").unwrap();

    let st = state_with_dir(dir.clone()).await;
    let res = router(st.clone())
        .oneshot(
            Request::builder()
                .uri(format!("/rest/startScan?{AUTH}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // El scan corre en background: esperar a que termine y verificar.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let s = st.scanner.status().await.unwrap();
        if !s.running && s.finished_at.is_some() {
            assert_eq!(s.files, 2, "got: {s:?}");
            assert_eq!(st.db.media_file_count().await.unwrap(), 2);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "el scan no terminó en 5s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // getScanStatus ahora reporta los archivos indexados.
    let res = router(st)
        .oneshot(
            Request::builder()
                .uri(format!("/rest/getScanStatus?{AUTH}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = body_of(res).await;
    assert!(
        body.contains(r#"<scanStatus scanning="false" count="2"/>"#),
        "got: {body}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
