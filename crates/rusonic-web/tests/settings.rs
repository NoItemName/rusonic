//! Integration tests de /settings: botón de escaneo y su estado.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use rusonic_db::Db;
use rusonic_web::{router, Library, WebState};
use tower::ServiceExt;

/// Biblioteca de prueba: cuenta los pedidos de escaneo.
#[derive(Default)]
struct Spy(AtomicUsize);

impl Library for Spy {
    fn start_scan(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct Ui {
    app: Router,
    db: Db,
    library: Arc<Spy>,
    cookie: String,
}

impl Ui {
    /// UI con la sesión iniciada por un usuario, admin o no.
    async fn login(admin: bool) -> Ui {
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("ana", "secreto", None, admin).await.unwrap();
        let library = Arc::new(Spy::default());
        let mut ui = Ui {
            app: router(WebState::new(db.clone()).with_library(library.clone())),
            db,
            library,
            cookie: String::new(),
        };
        let res = ui
            .send("POST", "/login", "username=ana&password=secreto")
            .await;
        ui.cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
        ui
    }

    async fn send(&self, method: &str, uri: &str, body: &'static str) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("cookie", &self.cookie)
            .body(Body::from(body))
            .unwrap();
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn page(&self, uri: &str) -> String {
        let res = self.send("GET", uri, "").await;
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn scans(&self) -> usize {
        self.library.0.load(Ordering::SeqCst)
    }
}

const BUTTON: &str = "Escanear ahora</button>";
const DISABLED: &str = r#"<button type="submit" disabled"#;
const POLLING: &str = r#"hx-trigger="every"#;

#[tokio::test]
async fn admin_starts_a_scan_and_returns_to_settings() {
    let ui = Ui::login(true).await;
    let page = ui.page("/settings").await;
    assert!(page.contains(BUTTON) && !page.contains(DISABLED), "{page}");
    assert!(!page.contains(POLLING), "{page}");
    assert!(!page.contains("/rest/startScan"), "{page}");

    let res = ui.send("POST", "/settings/scan", "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(ui.scans(), 1);

    // La vuelta muestra el escaneo en curso aunque la DB todavía no lo
    // refleje; el refresco pide /settings a secas, con el estado real.
    let location = res.headers()["location"].to_str().unwrap();
    assert!(location.starts_with("/settings"), "{location}");
    let page = ui.page(location).await;
    assert!(page.contains(DISABLED) && page.contains(POLLING), "{page}");
    assert!(page.contains(r#"hx-get="/settings""#), "{page}");
}

#[tokio::test]
async fn non_admin_cannot_scan() {
    let ui = Ui::login(false).await;
    assert!(!ui.page("/settings").await.contains(BUTTON));
    let res = ui.send("POST", "/settings/scan", "").await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(ui.scans(), 0);
}

#[tokio::test]
async fn scan_without_session_goes_to_login() {
    let mut ui = Ui::login(true).await;
    ui.cookie.clear();
    let res = ui.send("POST", "/settings/scan", "").await;
    assert_eq!(res.headers()["location"], "/login");
    assert_eq!(ui.scans(), 0);
}

#[tokio::test]
async fn page_polls_only_while_a_scan_is_running() {
    let ui = Ui::login(true).await;
    ui.db.scan_start().await.unwrap();
    let page = ui.page("/settings").await;
    assert!(page.contains("Escaneo en curso"), "{page}");
    assert!(page.contains(DISABLED) && page.contains(POLLING), "{page}");

    let warning = "la carpeta /m no tiene archivos de audio";
    ui.db.scan_finish(Some(warning.into())).await.unwrap();
    let page = ui.page("/settings").await;
    assert!(!page.contains(DISABLED) && !page.contains(POLLING));
    assert!(page.contains(&format!("Aviso: {warning}")), "{page}");
    assert!(!page.contains("Error fatal"), "{page}");
}

#[tokio::test]
async fn state_without_library_accepts_the_request() {
    let db = Db::open_in_memory().await.unwrap();
    db.create_user("ana", "secreto", None, true).await.unwrap();
    let mut ui = Ui::login(true).await;
    ui.app = router(WebState::new(db));
    let res = ui
        .send("POST", "/login", "username=ana&password=secreto")
        .await;
    ui.cookie = res.headers()["set-cookie"].to_str().unwrap().to_owned();
    let res = ui.send("POST", "/settings/scan", "").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}
