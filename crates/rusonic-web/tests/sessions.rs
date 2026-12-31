//! Integration tests de las sesiones: siguen a los cambios del usuario en la
//! DB, los haga quien los haga.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use rusonic_db::Db;
use rusonic_web::{router, WebState};
use tower::ServiceExt;

struct Ui {
    app: Router,
    db: Db,
}

impl Ui {
    /// `root` es admin, `ana` no; la contraseña de los dos es "secreto".
    async fn new() -> Ui {
        let db = Db::open_in_memory().await.unwrap();
        for (name, admin) in [("root", true), ("ana", false)] {
            db.create_user(name, "secreto", None, admin).await.unwrap();
        }
        let app = router(WebState::new(db.clone()));
        Ui { app, db }
    }

    async fn login(&self, body: &'static str) -> Response {
        let request = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    /// Inicia sesión como ana y devuelve la cookie.
    async fn ana(&self) -> String {
        let res = self.login("username=ana&password=secreto").await;
        res.headers()["set-cookie"].to_str().unwrap().to_owned()
    }

    async fn request(&self, method: &str, uri: &str, cookie: &str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", cookie)
            .body(Body::empty())
            .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn is_open(&self, cookie: &str) -> bool {
        let res = self.request("GET", "/settings", cookie).await;
        if res.status() == StatusCode::OK {
            return true;
        }
        assert_eq!(res.headers()["location"], "/login");
        false
    }
}

#[tokio::test]
async fn password_change_closes_every_session() {
    let ui = Ui::new().await;
    let (one, other) = (ui.ana().await, ui.ana().await);
    assert!(ui.is_open(&one).await);
    // Hasta con la misma contraseña: restablecerla corta el acceso.
    ui.db.set_password("ana", "secreto").await.unwrap();
    assert!(!ui.is_open(&one).await);
    assert!(!ui.is_open(&other).await);
    assert!(ui.is_open(&ui.ana().await).await);
}

#[tokio::test]
async fn deleted_user_loses_the_session_even_if_the_name_is_reused() {
    let ui = Ui::new().await;
    let cookie = ui.ana().await;
    ui.db.delete_user("ana").await.unwrap();
    ui.db
        .create_user("ana", "secreto", None, true)
        .await
        .unwrap();
    assert!(!ui.is_open(&cookie).await);

    let cookie = ui.ana().await;
    ui.db.delete_user("ana").await.unwrap();
    assert!(!ui.is_open(&cookie).await);
    assert_eq!(
        ui.login("username=ana&password=secreto").await.status(),
        401
    );
}

#[tokio::test]
async fn role_is_the_current_one() {
    let ui = Ui::new().await;
    let cookie = ui.ana().await;
    let scan = || ui.request("POST", "/settings/scan", &cookie);
    assert_eq!(scan().await.status(), StatusCode::FORBIDDEN);
    ui.db.set_admin("ana", true).await.unwrap();
    assert_eq!(scan().await.status(), StatusCode::SEE_OTHER);
    ui.db.set_admin("ana", false).await.unwrap();
    assert_eq!(scan().await.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn app_key_does_not_open_the_web() {
    let ui = Ui::new().await;
    ui.db.set_api_key("ana", Some("clave")).await.unwrap();
    assert_eq!(ui.login("username=ana&password=clave").await.status(), 401);
}
