//! Integration tests de la cuenta propia y la administración de usuarios.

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
    /// `root` es admin y `ana` no; la contraseña de los dos es "secreto".
    async fn new() -> Ui {
        let db = Db::open_in_memory().await.unwrap();
        for (name, admin) in [("root", true), ("ana", false)] {
            db.create_user(name, "secreto", None, admin).await.unwrap();
        }
        let app = router(WebState::new(db.clone()));
        Ui { app, db }
    }

    /// Cookie de una sesión nueva; vacía si las credenciales no sirven.
    async fn login(&self, username: &str, password: &str) -> String {
        let form = [("username", username), ("password", password)];
        let res = self.post("", "/login", &form).await;
        match res.headers().get("set-cookie") {
            Some(cookie) => cookie.to_str().unwrap().to_owned(),
            None => String::new(),
        }
    }

    async fn send(&self, request: Request<Body>) -> Response {
        self.app.clone().oneshot(request).await.unwrap()
    }

    async fn post(&self, cookie: &str, uri: &str, form: &[(&str, &str)]) -> Response {
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let request = Request::post(uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("cookie", cookie)
            .body(Body::from(body))
            .unwrap();
        self.send(request).await
    }

    async fn get(&self, cookie: &str, uri: &str) -> Response {
        let request = Request::get(uri).header("cookie", cookie);
        self.send(request.body(Body::empty()).unwrap()).await
    }

    async fn page(&self, cookie: &str, uri: &str) -> String {
        let res = self.get(cookie, uri).await;
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        body_of(res).await
    }

    /// Un POST que sale bien: vuelve a `location`.
    async fn change(&self, cookie: &str, uri: &str, form: &[(&str, &str)], location: &str) {
        let res = self.post(cookie, uri, form).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "{uri} {form:?}");
        assert_eq!(res.headers()["location"], location);
    }

    /// Un POST rechazado con un mensaje para el usuario.
    async fn refuse(&self, cookie: &str, uri: &str, form: &[(&str, &str)], message: &str) {
        let res = self.post(cookie, uri, form).await;
        let status = res.status();
        let body = body_of(res).await;
        assert!(
            matches!(status.as_u16(), 409 | 422) && body.contains(message),
            "{uri} {form:?}: got: {status} {body}"
        );
    }

    async fn is_admin(&self, username: &str) -> bool {
        self.db.get_user(username).await.unwrap().unwrap().admin
    }

    async fn key_of(&self, username: &str) -> Option<String> {
        self.db.get_user(username).await.unwrap().unwrap().api_key
    }
}

async fn body_of(res: Response) -> String {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

const PASSWORD: &str = "/settings/account/password";
const KEY: &str = "/settings/account/key";
const USERS: &str = "/settings/users";

fn new_password<'a>(password: &'a str, repeat: &'a str) -> [(&'a str, &'a str); 2] {
    [("password", password), ("repeat", repeat)]
}

#[tokio::test]
async fn changing_your_password_keeps_only_this_session() {
    let ui = Ui::new().await;
    let (here, other) = (
        ui.login("ana", "secreto").await,
        ui.login("ana", "secreto").await,
    );
    let form = [
        ("current", "secreto"),
        ("password", "nueva"),
        ("repeat", "nueva"),
    ];
    let done = "/settings/account?done=password";
    ui.change(&here, PASSWORD, &form, done).await;

    let page = ui.page(&here, done).await;
    assert!(page.contains("Contraseña cambiada"), "{page}");
    let res = ui.get(&other, "/settings").await;
    assert_eq!(res.headers()["location"], "/login");
    assert_eq!(ui.login("ana", "secreto").await, "");
    assert_ne!(ui.login("ana", "nueva").await, "");
}

#[tokio::test]
async fn password_change_is_refused_with_a_reason() {
    let ui = Ui::new().await;
    let ana = ui.login("ana", "secreto").await;
    let long = "ñ".repeat(37);
    for (current, password, repeat, reason) in [
        ("mal", "nueva", "nueva", "actual no es correcta"),
        ("secreto", "nueva", "otra", "no coinciden"),
        ("secreto", "", "", "vacía"),
        ("secreto", &long, &long, "72 bytes"),
    ] {
        let form = [
            ("current", current),
            ("password", password),
            ("repeat", repeat),
        ];
        ui.refuse(&ana, PASSWORD, &form, reason).await;
    }
    // Nada cambió: ni la contraseña ni la sesión.
    assert_ne!(ui.login("ana", "secreto").await, "");
    ui.page(&ana, "/settings/account").await;
}

#[tokio::test]
async fn app_key_is_shown_once_and_never_cached() {
    let ui = Ui::new().await;
    let ana = ui.login("ana", "secreto").await;
    let page = ui.page(&ana, "/settings/account").await;
    assert!(page.contains("Generar clave</button>"), "{page}");
    assert!(!page.contains("Revocar clave"), "{page}");

    let res = ui.post(&ana, KEY, &[]).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["cache-control"], "no-store");
    // La URL queda en la página, no en la ruta del POST.
    assert_eq!(res.headers()["hx-replace-url"], "/settings/account");
    let first = ui.key_of("ana").await.unwrap();
    assert_eq!(first.len(), 32);
    let shown = body_of(res).await;
    assert!(shown.contains(&first));
    // La clave no queda en el DOM si el navegador conserva la página: el
    // borrado vive en /assets/account.js, no inline.
    assert!(
        shown.contains("<script src=\"/assets/account.js\" defer>"),
        "{shown}"
    );
    assert!(!shown.contains("<script>"), "{shown}");

    let page = ui.page(&ana, "/settings/account").await;
    assert!(!page.contains(&first), "{page}");
    assert!(page.contains("Generar otra clave"), "{page}");

    // Generar otra reemplaza a la anterior.
    ui.post(&ana, KEY, &[]).await;
    assert_ne!(ui.key_of("ana").await.unwrap(), first);

    let done = "/settings/account?done=revoked";
    ui.change(&ana, "/settings/account/key/revoke", &[], done)
        .await;
    assert_eq!(ui.key_of("ana").await, None);
    assert!(ui.page(&ana, done).await.contains("Clave revocada"));
}

#[tokio::test]
async fn only_a_change_replaces_the_url() {
    let ui = Ui::new().await;
    let root = ui.login("root", "secreto").await;
    for (page, change) in [("/settings/account", "revoked"), (USERS, "created")] {
        // Una visita común se agrega al historial: no lleva el header.
        for uri in [page.to_owned(), format!("{page}?done=otra")] {
            let res = ui.get(&root, &uri).await;
            assert!(!res.headers().contains_key("hx-replace-url"), "{uri}");
            assert!(!body_of(res).await.contains("<p class=\"done\""), "{uri}");
        }
        let res = ui.get(&root, &format!("{page}?done={change}")).await;
        assert_eq!(res.headers()["hx-replace-url"], page);
    }
}

#[tokio::test]
async fn only_admins_manage_users() {
    let ui = Ui::new().await;
    let ana = ui.login("ana", "secreto").await;
    let target = ("username", "root");
    let password = ("password", "x");
    for (uri, form) in [
        (USERS, vec![("username", "eva"), password, ("repeat", "x")]),
        (
            "/settings/users/password",
            vec![target, password, ("repeat", "x")],
        ),
        (
            "/settings/users/role",
            vec![("username", "ana"), ("admin", "true")],
        ),
        (
            "/settings/users/folders",
            vec![("username", "ana"), ("folder", "x")],
        ),
        ("/settings/users/delete", vec![target]),
    ] {
        let res = ui.post(&ana, uri, &form).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{uri}");
        // Sin sesión, al login.
        let res = ui.post("", uri, &form).await;
        assert_eq!(res.headers()["location"], "/login", "{uri}");
    }
    assert_eq!(ui.get(&ana, USERS).await.status(), StatusCode::FORBIDDEN);
    assert!(!ui.page(&ana, "/settings").await.contains(USERS));
    assert!(!ui.is_admin("ana").await);
    assert_eq!(ui.db.user_count().await.unwrap(), 2);
    assert_ne!(ui.login("root", "secreto").await, "");

    let root = ui.login("root", "secreto").await;
    assert!(ui.page(&root, "/settings").await.contains(USERS));
}

#[tokio::test]
async fn admin_creates_users() {
    let ui = Ui::new().await;
    let root = ui.login("root", "secreto").await;
    let form = |name, admin: bool| {
        let mut form = vec![("username", name), ("password", "x"), ("repeat", "x")];
        if admin {
            form.push(("admin", "true"));
        }
        form
    };
    let done = "/settings/users?done=created";
    ui.change(&root, USERS, &form(" eva ", false), done).await;
    ui.change(&root, USERS, &form("jefa", true), done).await;
    assert!(!ui.is_admin("eva").await);
    assert!(ui.is_admin("jefa").await);
    assert_ne!(ui.login("eva", "x").await, "");
    let page = ui.page(&root, done).await;
    assert!(page.contains("Usuario creado."), "{page}");

    ui.refuse(&root, USERS, &form("EVA", false), "ya existe")
        .await;
    ui.refuse(&root, USERS, &form("<b>", false), "nombre de usuario")
        .await;
    let mut form = vec![("username", "leo")];
    form.extend(new_password("a", "b"));
    ui.refuse(&root, USERS, &form, "no coinciden").await;
    form.truncate(1);
    form.extend(new_password("", ""));
    ui.refuse(&root, USERS, &form, "vacía").await;
    assert_eq!(ui.db.user_count().await.unwrap(), 4);
}

#[tokio::test]
async fn admin_resets_the_password_of_others() {
    let ui = Ui::new().await;
    let root = ui.login("root", "secreto").await;
    let ana = ui.login("ana", "secreto").await;
    let uri = "/settings/users/password";
    let form = |name, password, repeat| {
        [
            ("username", name),
            ("password", password),
            ("repeat", repeat),
        ]
    };
    let done = "/settings/users?done=password";
    ui.change(&root, uri, &form("ana", "nueva", "nueva"), done)
        .await;
    let res = ui.get(&ana, "/settings").await;
    assert_eq!(res.headers()["location"], "/login");
    assert_ne!(ui.login("ana", "nueva").await, "");

    ui.refuse(&root, uri, &form("ana", "a", "b"), "no coinciden")
        .await;
    ui.refuse(&root, uri, &form("nadie", "a", "a"), "ya no existe")
        .await;
    // La propia pide la actual: se cambia en otra página.
    ui.refuse(&root, uri, &form("root", "a", "a"), "Tu cuenta")
        .await;
    assert_ne!(ui.login("root", "secreto").await, "");
}

#[tokio::test]
async fn admin_role_is_given_and_taken() {
    let ui = Ui::new().await;
    let root = ui.login("root", "secreto").await;
    let uri = "/settings/users/role";
    let role = |name, admin| [("username", name), ("admin", admin)];
    ui.refuse(&root, uri, &role("root", "false"), "único administrador")
        .await;

    let done = "/settings/users?done=role";
    ui.change(&root, uri, &role("ana", "true"), done).await;
    assert!(ui.is_admin("ana").await);
    // Quien se saca el rol vuelve a una página que todavía puede ver.
    ui.change(&root, uri, &role("root", "false"), "/settings")
        .await;
    assert_eq!(ui.get(&root, USERS).await.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn deleting_a_user_warns_and_deletes_their_data() {
    let ui = Ui::new().await;
    let root = ui.login("root", "secreto").await;
    let ana = ui.login("ana", "secreto").await;
    let page = ui.page(&root, USERS).await;
    assert!(
        page.contains("¿Borrar a ana? Se borran también sus favoritas"),
        "{page}"
    );
    ui.db.create_playlist("Una", "ana", &[]).await.unwrap();
    assert!(ui
        .page(&root, USERS)
        .await
        .contains("también su playlist, sus favoritas"));
    ui.db.create_playlist("Dos", "ana", &[]).await.unwrap();
    assert!(ui
        .page(&root, USERS)
        .await
        .contains("también sus 2 playlists, sus favoritas"));

    let uri = "/settings/users/delete";
    let done = "/settings/users?done=deleted";
    ui.change(&root, uri, &[("username", "ana")], done).await;
    assert!(ui.db.playlists_of("ana").await.unwrap().is_empty());
    let res = ui.get(&ana, "/settings").await;
    assert_eq!(res.headers()["location"], "/login");
    ui.refuse(&root, uri, &[("username", "ana")], "ya no existe")
        .await;
    ui.refuse(&root, uri, &[("username", "root")], "único administrador")
        .await;
}

#[tokio::test]
async fn admin_assigns_folders_to_users() {
    let ui = Ui::new().await;
    ui.db
        .sync_folders(&["/m/a".into(), "/m/b".into()])
        .await
        .unwrap();
    let root = ui.login("root", "secreto").await;
    let page = ui.page(&root, USERS).await;
    assert!(page.contains("Carpetas: ninguna"), "{page}");
    assert!(page.contains("Carpetas: todas (admin)"), "{page}");
    assert!(page.contains("/settings/users/folders"), "{page}");

    let a = rusonic_db::folder_id("/m/a");
    let b = rusonic_db::folder_id("/m/b");
    let uri = "/settings/users/folders";
    let done = "/settings/users?done=folders";
    ui.change(
        &root,
        uri,
        &[("username", "ana"), ("folder", &a), ("x", "1")],
        done,
    )
    .await;
    assert_eq!(ui.db.user_folder_ids("ana").await.unwrap(), [a]);
    let page = ui.page(&root, done).await;
    assert!(page.contains("Carpetas actualizadas."), "{page}");
    assert!(page.contains("Carpetas: a"), "{page}");
    assert!(
        page.contains(&format!("value=\"{b}\"> b")),
        "the unchecked folder is still offered: {page}"
    );

    // Se reemplazan las asignaciones, no se acumulan.
    ui.change(&root, uri, &[("username", "ana"), ("folder", &b)], done)
        .await;
    assert_eq!(ui.db.user_folder_ids("ana").await.unwrap(), vec![b.clone()]);

    // Sin tildar ninguna queda sin carpetas.
    ui.change(&root, uri, &[("username", "ana")], done).await;
    assert!(ui.db.user_folder_ids("ana").await.unwrap().is_empty());

    ui.refuse(
        &root,
        uri,
        &[("username", "ana"), ("folder", "nope")],
        "Carpeta desconocida",
    )
    .await;
    ui.refuse(&root, uri, &[("x", "1")], "Falta el usuario.")
        .await;
}
