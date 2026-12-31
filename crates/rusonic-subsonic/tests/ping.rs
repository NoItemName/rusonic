//! Errores de autenticación/versionado y el envelope vacío de ping.

mod common;

use axum::http::StatusCode;
use common::{body_of, get};

#[tokio::test]
async fn ping_without_version_or_client_is_missing_parameter() {
    let res = get("/rest/ping?u=admin&p=pass").await;
    let body = body_of(res).await;
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn ping_without_any_params_is_missing_parameter() {
    // Ni v ni c ni credenciales: el primer check (v/c) gana -> 10.
    let res = get("/rest/ping").await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = body_of(res).await;
    assert!(body.contains(r#"status="failed""#), "got: {body}");
    assert!(body.contains(r#"code="10""#), "got: {body}");
}

#[tokio::test]
async fn wrong_password_is_code_40() {
    let res = get("/rest/ping?u=admin&p=mal&v=1.16.1&c=test").await;
    let body = body_of(res).await;
    assert!(body.contains(r#"code="40""#), "got: {body}");
}

#[tokio::test]
async fn old_client_version_is_code_20() {
    // major del cliente (0) < major del servidor (1): cliente muy viejo.
    let res = get("/rest/ping?u=admin&p=pass&v=0.9.0&c=test").await;
    let body = body_of(res).await;
    assert!(body.contains(r#"code="20""#), "got: {body}");
}

#[tokio::test]
async fn newer_client_minor_is_code_30() {
    // mismo major, client.minor(17) > server.minor(16): server debe actualizar -> 30.
    let res = get("/rest/ping?u=admin&p=pass&v=1.17.0&c=test").await;
    let body = body_of(res).await;
    assert!(body.contains(r#"code="30""#), "got: {body}");
}

#[tokio::test]
async fn new_server_version_is_code_30() {
    let res = get("/rest/ping?u=admin&p=pass&v=9.9.9&c=test").await;
    let body = body_of(res).await;
    assert!(body.contains(r#"code="30""#), "got: {body}");
}

#[tokio::test]
async fn json_error_format_respects_f_param() {
    let res = get("/rest/ping?u=admin&p=mal&v=1.16.1&c=test&f=json").await;
    assert_eq!(
        res.headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap(),
        "application/json"
    );
    let body = body_of(res).await;
    assert!(body.contains(r#""status":"failed""#), "got: {body}");
    assert!(body.contains(r#""code":40"#), "got: {body}");
}
