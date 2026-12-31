//! Tests de integración del ciclo de escaneo vía la API pública.
//!
//! El test que dropea la tabla `scan_status` (necesita `db.pool`) queda
//! inline en `src/scan.rs`.

use rusonic_core::ScanStatus;
use rusonic_db::Db;

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

#[tokio::test]
async fn scan_lifecycle_records_progress() {
    let database = db().await;
    let initial = database.scan_status().await.unwrap();
    assert!(!initial.running);
    assert_eq!(initial.files, 0);

    database.scan_start().await.unwrap();
    let running = database.scan_status().await.unwrap();
    assert!(running.running);
    assert!(running.started_at.is_some());
    assert!(running.finished_at.is_none());

    database.scan_progress(10, 1).await.unwrap();
    database.scan_progress(5, 0).await.unwrap();
    let mid = database.scan_status().await.unwrap();
    assert_eq!(mid.files, 15);
    assert_eq!(mid.errors, 1);

    database.scan_finish(None).await.unwrap();
    let done = database.scan_status().await.unwrap();
    assert!(!done.running);
    assert_eq!(done.files, 15);
    assert!(done.message.is_none());
    assert!(done.finished_at.is_some());

    database.scan_start().await.unwrap();
    database
        .scan_finish(Some("disco caído".into()))
        .await
        .unwrap();
    let failed = database.scan_status().await.unwrap();
    assert!(!failed.running);
    assert_eq!(failed.message.as_deref(), Some("disco caído"));
    // scan_start resetea contadores.
    assert_eq!(failed.files, 0);
}

#[tokio::test]
async fn scan_start_grants_a_single_turn() {
    let database = db().await;
    assert!(database.scan_start().await.unwrap());
    database.scan_progress(7, 0).await.unwrap();
    // El segundo no toma el turno ni pisa los contadores del primero.
    assert!(!database.scan_start().await.unwrap());
    assert_eq!(database.scan_status().await.unwrap().files, 7);
    database.scan_finish(None).await.unwrap();
    assert!(database.scan_start().await.unwrap());
}

#[tokio::test]
async fn clear_interrupted_only_touches_a_running_scan() {
    let database = db().await;
    database.scan_clear_interrupted().await.unwrap();
    assert_eq!(
        database.scan_status().await.unwrap(),
        ScanStatus::default(),
        "sin escaneo en curso no cambia nada"
    );

    database.scan_start().await.unwrap();
    database.scan_clear_interrupted().await.unwrap();
    let status = database.scan_status().await.unwrap();
    assert!(!status.running);
    assert!(status.finished_at.is_some());
    assert!(status.message.unwrap().contains("escaneo interrumpido"));
    assert!(database.scan_start().await.unwrap());
}
