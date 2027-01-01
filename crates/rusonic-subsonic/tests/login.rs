//! Integration tests del login: contraseña, token con salt y clave para apps.

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use md5::{Digest, Md5};
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use tower::ServiceExt;

const KEY: &str = "0123456789abcdef0123456789abcdef";

struct Api {
    app: Router,
    db: Db,
}

impl Api {
    /// `ana` (contraseña "señal") con clave para apps, y `bob` ("pass") sin.
    async fn new() -> Api {
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("ana", "señal", Some(KEY), true)
            .await
            .unwrap();
        db.create_user("bob", "pass", None, false).await.unwrap();
        let music = std::env::temp_dir();
        let app = router(SubsonicState {
            db: db.clone(),
            transcoder: Transcoder::new(),
            scanner: Scanner::new(&db, &[music]).unwrap(),
            lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
        });
        Api { app, db }
    }

    async fn ping(&self, credentials: &[(&str, &str)]) -> String {
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([("v", "1.13.0"), ("c", "test")])
            .extend_pairs(credentials)
            .finish();
        let request = Request::get(format!("/rest/ping?{query}"))
            .body(Body::empty())
            .unwrap();
        let res = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(res.status(), 200);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn assert_ok(&self, credentials: &[(&str, &str)]) {
        let body = self.ping(credentials).await;
        assert!(
            body.contains(r#"status="ok""#),
            "{credentials:?}: got: {body}"
        );
    }

    async fn assert_code(&self, code: u32, credentials: &[(&str, &str)]) {
        let body = self.ping(credentials).await;
        assert!(
            body.contains(&format!(r#"code="{code}""#)),
            "{credentials:?}: got: {body}"
        );
    }
}

fn token(secret: &str, salt: &str) -> String {
    hex::encode(Md5::digest(format!("{secret}{salt}")))
}

fn enc(secret: &str) -> String {
    format!("enc:{}", hex::encode(secret))
}

#[tokio::test]
async fn password_plain_and_encoded() {
    let api = Api::new().await;
    api.assert_ok(&[("u", "ana"), ("p", "señal")]).await;
    api.assert_ok(&[("u", "ana"), ("p", &enc("señal"))]).await;
    for wrong in [
        "mal",
        "",
        &enc("mal"),
        "enc:zz",
        "enc:abc",
        "enc:ff",
        "enc:",
    ] {
        api.assert_code(40, &[("u", "ana"), ("p", wrong)]).await;
    }
    api.assert_code(40, &[("u", "nadie"), ("p", "señal")]).await;
    api.assert_code(10, &[("u", "ana")]).await;
    api.assert_code(10, &[("p", "señal")]).await;
}

#[tokio::test]
async fn password_that_starts_with_enc_must_be_encoded() {
    let api = Api::new().await;
    // Si se interpretara tal cual habría dos lecturas de "enc:6162".
    api.db.set_password("bob", "enc:6162").await.unwrap();
    api.assert_ok(&[("u", "bob"), ("p", &enc("enc:6162"))])
        .await;
    api.assert_code(40, &[("u", "bob"), ("p", "enc:6162")])
        .await;
    api.assert_code(40, &[("u", "bob"), ("p", "ab")]).await;
}

#[tokio::test]
async fn app_key_works_in_every_form() {
    let api = Api::new().await;
    api.assert_ok(&[("u", "ana"), ("p", KEY)]).await;
    api.assert_ok(&[("u", "ana"), ("p", &enc(KEY))]).await;
    api.assert_ok(&[("apiKey", KEY)]).await;
    let token = token(KEY, "s4lt");
    api.assert_ok(&[("u", "ana"), ("t", &token), ("s", "s4lt")])
        .await;
    let upper = token.to_uppercase();
    api.assert_ok(&[("u", "ana"), ("t", &upper), ("s", "s4lt")])
        .await;

    // Es de ana: no sirve con otro usuario.
    api.assert_code(40, &[("u", "bob"), ("p", KEY)]).await;
    api.assert_code(41, &[("u", "bob"), ("t", &token), ("s", "s4lt")])
        .await;
    // Con otro salt el token no vale.
    api.assert_code(41, &[("u", "ana"), ("t", &token), ("s", "otro")])
        .await;
}

#[tokio::test]
async fn revoked_key_stops_working_at_once() {
    let api = Api::new().await;
    api.assert_ok(&[("u", "ana"), ("p", KEY)]).await;
    api.db.set_api_key("ana", None).await.unwrap();
    api.assert_code(40, &[("u", "ana"), ("p", KEY)]).await;
    api.assert_code(44, &[("apiKey", KEY)]).await;
    api.assert_code(41, &[("u", "ana"), ("t", &token(KEY, "s")), ("s", "s")])
        .await;
    // La contraseña es otra cosa y sigue sirviendo.
    api.assert_ok(&[("u", "ana"), ("p", "señal")]).await;
}

#[tokio::test]
async fn failed_token_does_not_reveal_anything() {
    let api = Api::new().await;
    // Token de la contraseña real, que el server no puede comprobar.
    let with_password = token("señal", "s4lt");
    // Sin clave se calcula sobre una vacía: tampoco tiene que servir.
    let with_nothing = token("", "s4lt");
    let expected = api
        .ping(&[("u", "ana"), ("t", &with_password), ("s", "s4lt")])
        .await;
    assert!(expected.contains(r#"code="41""#), "got: {expected}");
    for user in ["ana", "bob", "nadie"] {
        for token in [&with_password, &with_nothing, "", "ñ"] {
            let body = api.ping(&[("u", user), ("t", token), ("s", "s4lt")]).await;
            assert_eq!(body, expected, "{user} {token}");
        }
    }
    api.assert_code(10, &[("u", "ana"), ("t", &with_password)])
        .await;
}

#[tokio::test]
async fn api_key_alone_identifies_the_user() {
    let api = Api::new().await;
    for wrong in ["", "x", &KEY[1..]] {
        api.assert_code(44, &[("apiKey", wrong)]).await;
    }
    // Una clave vacía en la DB no es una clave.
    api.db.set_api_key("bob", Some("")).await.unwrap();
    api.assert_code(44, &[("apiKey", "")]).await;
    api.assert_code(41, &[("u", "bob"), ("t", &token("", "s")), ("s", "s")])
        .await;
    // El protocolo pide rechazarla si viene con otras credenciales.
    for other in ["u", "p", "t", "s"] {
        api.assert_code(43, &[("apiKey", KEY), (other, "ana")])
            .await;
    }
    // El nombre viejo del parámetro ya no existe.
    api.assert_code(10, &[("sk", KEY)]).await;
}

#[tokio::test]
async fn errors_respect_the_json_format() {
    let api = Api::new().await;
    for (code, credentials) in [
        (41, [("u", "ana"), ("t", "x"), ("s", "x")]),
        (30, [("v", "9.0.0"), ("u", "ana"), ("p", "x")]),
    ] {
        let mut params = vec![("f", "json")];
        params.extend(credentials);
        let body = api.ping(&params).await;
        assert!(body.contains(&format!(r#""code":{code}"#)), "got: {body}");
    }
}

#[tokio::test]
async fn password_change_and_delete_apply_at_once() {
    let api = Api::new().await;
    let old = [("u", "bob"), ("p", "pass")];
    // Dos veces: la segunda ya no pasa por bcrypt.
    api.assert_ok(&old).await;
    api.assert_ok(&old).await;
    api.db.set_password("bob", "nueva").await.unwrap();
    api.assert_code(40, &old).await;
    let new = [("u", "bob"), ("p", "nueva")];
    api.assert_ok(&new).await;
    api.db.delete_user("bob").await.unwrap();
    api.assert_code(40, &new).await;
    // Otro usuario con el mismo nombre no hereda el acceso.
    api.db
        .create_user("bob", "distinta", None, false)
        .await
        .unwrap();
    api.assert_code(40, &new).await;
}
