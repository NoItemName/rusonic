//! Cuenta propia: contraseña y clave para apps.
//!
//! Igual que en [`crate::playlist_edit`], los 409 y 422 llevan en el cuerpo el
//! mensaje que la UI le muestra al usuario.

use axum::extract::{Extension, Form, Query, State};
use axum::http::header::{CACHE_CONTROL, COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use rusonic_core::{CoreError, User};

use crate::auth::check_password;
use crate::handlers::{internal, page};
use crate::session::{random_token, session_token_from_cookie};
use crate::views::{render, Page};
use crate::WebState;

const URL: &str = "/settings/account";

/// Página de la cuenta.
#[derive(askama::Template)]
#[template(path = "account.html")]
struct AccountPage {
    page: Page,
    done: Option<&'static str>,
    has_key: bool,
    /// La clave recién generada: es la única vez que se muestra.
    new_key: Option<String>,
}

/// `?done=<acción>`: lo que se acaba de hacer, para confirmarlo.
#[derive(serde::Deserialize)]
pub(crate) struct DoneQuery {
    pub done: Option<String>,
}

/// `GET /settings/account`.
pub(crate) async fn show(
    Query(query): Query<DoneQuery>,
    Extension(user): Extension<User>,
) -> Response {
    let done = match query.done.as_deref() {
        Some("password") => Some("Contraseña cambiada. Se cerraron tus otras sesiones."),
        Some("revoked") => Some("Clave revocada: las apps que la usaban ya no pueden entrar."),
        _ => None,
    };
    let res = render(AccountPage {
        page: page(&user, "Tu cuenta"),
        done,
        has_key: user.api_key.is_some(),
        new_key: None,
    });
    after_change(done, URL, res)
}

#[derive(serde::Deserialize)]
pub(crate) struct PasswordForm {
    pub current: String,
    pub password: String,
    pub repeat: String,
}

/// `POST /settings/account/password`: cambia la contraseña propia y cierra
/// las demás sesiones.
pub(crate) async fn change_password(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
    headers: HeaderMap,
    Form(form): Form<PasswordForm>,
) -> Response {
    if form.password != form.repeat {
        return mismatch();
    }
    let Some(user) = check_password(form.current, Some(user)).await else {
        return invalid("La contraseña actual no es correcta.");
    };
    match state.db.set_password(&user.username, &form.password).await {
        Ok(user) => {
            if let Some(token) = session_token_from_cookie(headers.get(COOKIE)) {
                state.sessions.renew(&token, &user);
            }
            Redirect::to(&format!("{URL}?done=password")).into_response()
        }
        Err(e) => rejected(e),
    }
}

/// `POST /settings/account/key`: genera una clave para apps, que reemplaza a
/// la anterior, y la muestra. No redirige: la clave tendría que ir en la URL
/// o quedar guardada para la página siguiente.
pub(crate) async fn create_key(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
) -> Response {
    let key = random_token();
    if let Err(e) = state.db.set_api_key(&user.username, Some(&key)).await {
        return rejected(e);
    }
    let done = Some("Clave generada.");
    let mut res = render(AccountPage {
        page: page(&user, "Tu cuenta"),
        done,
        has_key: true,
        new_key: Some(key),
    });
    res.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    after_change(done, URL, res)
}

/// `POST /settings/account/key/revoke`: borra la clave para apps.
pub(crate) async fn revoke_key(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
) -> Response {
    match state.db.set_api_key(&user.username, None).await {
        Ok(()) => Redirect::to(&format!("{URL}?done=revoked")).into_response(),
        Err(e) => rejected(e),
    }
}

/// Después de un cambio deja `url` en la barra de direcciones, sin `?done=` ni
/// la ruta de un POST: recargar no repite el aviso, y atrás o adelante no
/// piden una ruta sin GET. Una visita común no lo lleva, porque pisaría la
/// página anterior en el historial.
pub(crate) fn after_change(done: Option<&str>, url: &'static str, mut res: Response) -> Response {
    if done.is_some() {
        res.headers_mut()
            .insert("hx-replace-url", HeaderValue::from_static(url));
    }
    res
}

/// Respuesta para un cambio que la DB rechazó.
pub(crate) fn rejected(error: CoreError) -> Response {
    match error {
        CoreError::InvalidInput(message) => {
            (StatusCode::UNPROCESSABLE_ENTITY, message).into_response()
        }
        CoreError::NotFound(_) => (
            StatusCode::CONFLICT,
            "Ese usuario ya no existe. Recargá la página.",
        )
            .into_response(),
        _ => internal(),
    }
}

pub(crate) fn mismatch() -> Response {
    invalid("Las dos contraseñas nuevas no coinciden.")
}

pub(crate) fn invalid(message: &'static str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, message).into_response()
}
