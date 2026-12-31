//! Auth de la UI web: login por formulario, logout y middleware que
//! exige sesión. A diferencia del REST (query string u/p/s/t), la UI usa
//! una cookie HttpOnly con token opaco (ver [`crate::session`]).

use axum::extract::{Extension, Request, State};
use axum::http::header::{CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rusonic_core::{CoreError, User};

use crate::handlers::internal;
use crate::session::{session_token_from_cookie, COOKIE_NAME};
use crate::WebState;

/// Formulario de login (POST /login, `application/x-www-form-urlencoded`).
#[derive(serde::Deserialize)]
pub(crate) struct LoginForm {
    pub username: String,
    pub password: String,
}

/// GET /login: el formulario de login (ruta pública, sin sesión).
pub(crate) async fn login_form() -> Response {
    crate::views::login_form()
}

/// POST /login: valida credenciales contra la DB y crea una sesión.
/// Credenciales malas -> 401 con el form de login de nuevo (sin reflejar
/// la contraseña).
pub(crate) async fn login(
    State(state): State<WebState>,
    axum::extract::Form(form): axum::extract::Form<LoginForm>,
) -> Response {
    let Ok(user) = state.db.get_user(form.username.trim()).await else {
        return internal();
    };
    let Some(user) = check_password(form.password, user).await else {
        return (
            StatusCode::UNAUTHORIZED,
            [(
                CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            )],
            crate::views::login_page("Usuario o contraseña incorrectos"),
        )
            .into_response();
    };
    let token = state.sessions.login(&user);
    let cookie = format!("{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax");
    // El token es hex puro: la cookie siempre es válida; el fallback
    // (cookie vacía) cubre el imposible sin need de unwrap/expect.
    let set_cookie = HeaderValue::from_str(&cookie)
        .unwrap_or_else(|_| HeaderValue::from_static("rusonic_sess=; Path=/; Max-Age=0"));
    (
        StatusCode::SEE_OTHER,
        [(SET_COOKIE, set_cookie)],
        axum::response::Redirect::to("/"),
    )
        .into_response()
}

/// Devuelve `user` si la contraseña es la suya. Corre fuera del runtime
/// async porque bcrypt tarda decenas de milisegundos.
pub(crate) async fn check_password(password: String, user: Option<User>) -> Option<User> {
    tokio::task::spawn_blocking(move || {
        let matches = rusonic_core::password_matches(&password, user.as_ref());
        user.filter(|_| matches)
    })
    .await
    .ok()
    .flatten()
}

/// POST /logout: cierra la sesión y limpia la cookie.
pub(crate) async fn logout(State(state): State<WebState>, request: Request) -> Response {
    if let Some(token) =
        session_token_from_cookie(request.headers().get(axum::http::header::COOKIE))
    {
        state.sessions.logout(&token);
    }
    let cookie = format!("{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    let set_cookie = HeaderValue::from_str(&cookie)
        .unwrap_or_else(|_| HeaderValue::from_static("rusonic_sess=; Path=/; Max-Age=0"));
    (
        StatusCode::SEE_OTHER,
        [(SET_COOKIE, set_cookie)],
        axum::response::Redirect::to("/login"),
    )
        .into_response()
}

/// Middleware: exige sesión válida. Sin cookie o token inválido ->
/// 303 a /login, o 401 con `HX-Redirect` si el request es de htmx: un 303
/// lo seguiría el XHR y el login terminaría metido dentro de la página.
/// Si hay sesión, inserta el `User` tal como está ahora en la DB en las
/// extensiones del request y sigue.
pub(crate) async fn require_auth(
    State(state): State<WebState>,
    mut request: Request,
    next: Next,
) -> Response {
    let token = session_token_from_cookie(request.headers().get(axum::http::header::COOKIE));
    let Ok(user) = session_user(&state, token.as_deref()).await else {
        return internal();
    };
    let Some(user) = user else {
        if request.headers().contains_key("hx-request") {
            return (StatusCode::UNAUTHORIZED, [("hx-redirect", "/login")]).into_response();
        }
        return (
            StatusCode::SEE_OTHER,
            [(
                axum::http::header::LOCATION,
                HeaderValue::from_static("/login"),
            )],
        )
            .into_response();
    };
    request.extensions_mut().insert(user);
    next.run(request).await
}

/// El usuario de una sesión, si sigue existiendo con la misma contraseña.
/// Si no, la sesión se cierra.
async fn session_user(state: &WebState, token: Option<&str>) -> Result<Option<User>, CoreError> {
    let Some((token, session)) = token.and_then(|t| Some((t, state.sessions.get(t)?))) else {
        return Ok(None);
    };
    let user = state.db.get_user(&session.username).await?;
    let user = user.filter(|u| session.is_of(u));
    if user.is_none() {
        state.sessions.expire(token, &session);
    }
    Ok(user)
}

/// Middleware para las rutas de administración, dentro de [`require_auth`]:
/// 403 si el usuario no es admin en este momento.
pub(crate) async fn require_admin(
    Extension(user): Extension<User>,
    request: Request,
    next: Next,
) -> Response {
    if !user.admin {
        return (StatusCode::FORBIDDEN, "solo para administradores").into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::{get, post};
    use axum::Router;
    use tower::ServiceExt;

    async fn state() -> WebState {
        let db = rusonic_db::Db::open_in_memory().await.unwrap();
        db.create_user("ana", "secreto", None, false).await.unwrap();
        WebState::new(db)
    }

    /// Router mínimo con el middleware para probar el flujo completo:
    /// login/logout fuera del middleware, el resto protegido.
    fn app(state: WebState) -> Router {
        let protected = Router::new()
            .route("/secret", get(|| async { "secreto" }))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                require_auth,
            ));
        Router::new()
            .route("/login", post(login))
            .route("/logout", post(logout))
            .merge(protected)
            .with_state(state)
    }

    async fn body_of(res: Response) -> String {
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn form_body(username: &str, password: &str) -> Body {
        Body::from(format!("username={username}&password={password}"))
    }

    #[tokio::test]
    async fn login_bad_password_is_401() {
        let st = state().await;
        let res = app(st)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(form_body("ana", "mal"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let body = body_of(res).await;
        assert!(body.contains("incorrectos"), "got: {body}");
    }

    #[tokio::test]
    async fn login_unknown_user_is_401() {
        let st = state().await;
        let res = app(st)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(form_body("fantasma", "secreto"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn login_ok_sets_cookie_and_redirects() {
        let st = state().await;
        let res = app(st)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(form_body("ana", "secreto"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/");
        let cookie = res.headers()["set-cookie"].to_str().unwrap();
        assert!(cookie.starts_with("rusonic_sess="), "got: {cookie}");
        assert!(cookie.contains("HttpOnly"));
    }

    #[tokio::test]
    async fn unauthenticated_request_redirects_to_login() {
        let st = state().await;
        let res = app(st)
            .oneshot(
                Request::builder()
                    .uri("/secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/login");
    }

    #[tokio::test]
    async fn unauthenticated_htmx_request_gets_hx_redirect() {
        let st = state().await;
        let res = app(st)
            .oneshot(
                Request::builder()
                    .uri("/secret")
                    .header("HX-Request", "true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // Ni 2xx (htmx vaciaría el contenido) ni 3xx (lo seguiría el XHR).
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(res.headers()["hx-redirect"], "/login");
        assert!(!res.headers().contains_key("location"));
    }

    #[tokio::test]
    async fn authenticated_request_passes_and_logout_clears() {
        let st = state().await;
        // Login para obtener cookie.
        let res = app(st.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(form_body("ana", "secreto"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = res.headers()["set-cookie"].to_str().unwrap();
        let token = cookie.split(';').next().unwrap().trim();
        assert!(st
            .sessions
            .get(token.trim_start_matches("rusonic_sess="))
            .is_some());

        // Request con cookie pasa el middleware.
        let res = app(st.clone())
            .oneshot(
                Request::builder()
                    .uri("/secret")
                    .header("cookie", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_of(res).await, "secreto");

        // Logout cierra la sesión y la cookie deja de funcionar.
        let res = app(st.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/logout")
                    .header("cookie", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/login");
        assert!(st
            .sessions
            .get(token.trim_start_matches("rusonic_sess="))
            .is_none());

        // Cookie inválida -> redirect.
        let res = app(st)
            .oneshot(
                Request::builder()
                    .uri("/secret")
                    .header("cookie", "rusonic_sess=xyz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn logout_without_cookie_is_safe() {
        let st = state().await;
        let res = app(st)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/logout")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }
}
