//! Administración de usuarios. Estas rutas pasan por
//! [`crate::auth::require_admin`]; acá no se vuelve a controlar el rol.

use axum::extract::{Extension, Form, Query, RawForm, State};
use axum::response::{IntoResponse, Redirect, Response};
use rusonic_core::User;

use crate::account::{after_change, invalid, mismatch, rejected, DoneQuery};
use crate::handlers::{internal, page};
use crate::views::{render, Page};
use crate::WebState;

const URL: &str = "/settings/users";

/// Página de usuarios.
#[derive(askama::Template)]
#[template(path = "users.html")]
struct UsersPage {
    page: Page,
    done: Option<&'static str>,
    users: Vec<UserRow>,
}

struct UserRow {
    username: String,
    admin: bool,
    /// Es quien está mirando la página.
    me: bool,
    /// Se borran con el usuario: la confirmación dice cuántas.
    playlists: u64,
    /// Carpetas configuradas con su asignación actual.
    folders: Vec<FolderChoice>,
    /// Resumen legible de las carpetas asignadas.
    folder_summary: String,
}

struct FolderChoice {
    id: String,
    name: String,
    checked: bool,
}

/// `GET /settings/users`.
pub(crate) async fn list(
    State(state): State<WebState>,
    Query(query): Query<DoneQuery>,
    Extension(me): Extension<User>,
) -> Response {
    let done = match query.done.as_deref() {
        Some("created") => Some("Usuario creado."),
        Some("password") => Some("Contraseña restablecida. Se cerraron las sesiones del usuario."),
        Some("role") => Some("Permisos actualizados."),
        Some("deleted") => Some("Usuario borrado."),
        Some("folders") => Some("Carpetas actualizadas."),
        _ => None,
    };
    let Ok(all) = state.db.all_users().await else {
        return internal();
    };
    let Ok(configured) = state.db.folders().await else {
        return internal();
    };
    let mut users = Vec::with_capacity(all.len());
    for user in all {
        let Ok(playlists) = state.db.playlist_count(&user.username).await else {
            return internal();
        };
        let Ok(assigned) = state.db.user_folder_ids(&user.username).await else {
            return internal();
        };
        let folders: Vec<FolderChoice> = configured
            .iter()
            .map(|folder| FolderChoice {
                id: folder.id.clone(),
                name: folder.name.clone(),
                checked: assigned.contains(&folder.id),
            })
            .collect();
        let names: Vec<&str> = folders
            .iter()
            .filter(|folder| folder.checked)
            .map(|folder| folder.name.as_str())
            .collect();
        let folder_summary = if user.admin {
            "todas (admin)".into()
        } else if names.is_empty() {
            "ninguna".into()
        } else {
            names.join(", ")
        };
        users.push(UserRow {
            me: user.username == me.username,
            username: user.username,
            admin: user.admin,
            playlists,
            folders,
            folder_summary,
        });
    }
    let res = render(UsersPage {
        page: page(&me, "Usuarios"),
        done,
        users,
    });
    after_change(done, URL, res)
}

/// Un checkbox sin marcar no se envía.
#[derive(serde::Deserialize)]
pub(crate) struct CreateForm {
    pub username: String,
    pub password: String,
    pub repeat: String,
    pub admin: Option<String>,
}

/// `POST /settings/users`: crea un usuario.
pub(crate) async fn create(
    State(state): State<WebState>,
    Form(form): Form<CreateForm>,
) -> Response {
    if form.password != form.repeat {
        return mismatch();
    }
    let created = state
        .db
        .create_user(
            form.username.trim(),
            &form.password,
            None,
            form.admin.is_some(),
        )
        .await;
    match created {
        Ok(()) => done("created"),
        Err(e) => rejected(e),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct ResetForm {
    pub username: String,
    pub password: String,
    pub repeat: String,
}

/// `POST /settings/users/password`: restablece la contraseña de otro usuario
/// y cierra sus sesiones.
pub(crate) async fn reset_password(
    State(state): State<WebState>,
    Extension(me): Extension<User>,
    Form(form): Form<ResetForm>,
) -> Response {
    // La propia se cambia sabiendo la actual.
    if form.username == me.username {
        return invalid("Tu contraseña se cambia desde «Tu cuenta».");
    }
    if form.password != form.repeat {
        return mismatch();
    }
    match state.db.set_password(&form.username, &form.password).await {
        Ok(_) => done("password"),
        Err(e) => rejected(e),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct RoleForm {
    pub username: String,
    pub admin: bool,
}

/// `POST /settings/users/role`: da o quita el rol de admin.
pub(crate) async fn set_role(
    State(state): State<WebState>,
    Extension(me): Extension<User>,
    Form(form): Form<RoleForm>,
) -> Response {
    match state.db.set_admin(&form.username, form.admin).await {
        // Quien se saca el rol ya no puede ver esta página.
        Ok(()) if form.username == me.username && !form.admin => {
            Redirect::to("/settings").into_response()
        }
        Ok(()) => done("role"),
        Err(e) => rejected(e),
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct DeleteForm {
    pub username: String,
}

/// `POST /settings/users/delete`: borra un usuario y lo que guardó. Si es el
/// propio, la vuelta a la página termina en el login.
pub(crate) async fn delete(
    State(state): State<WebState>,
    Form(form): Form<DeleteForm>,
) -> Response {
    match state.db.delete_user(&form.username).await {
        Ok(()) => done("deleted"),
        Err(e) => rejected(e),
    }
}

/// `POST /settings/users/folders`: reemplaza las carpetas asignadas a un
/// usuario. Los campos `folder` repetidos son los ids tildados.
pub(crate) async fn set_folders(State(state): State<WebState>, RawForm(form): RawForm) -> Response {
    let mut username = None;
    let mut folder_ids = Vec::new();
    for (key, value) in form_urlencoded::parse(&form) {
        match key.as_ref() {
            "username" => username = Some(value.into_owned()),
            "folder" => folder_ids.push(value.into_owned()),
            _ => {}
        }
    }
    let Some(username) = username else {
        return invalid("Falta el usuario.");
    };
    match state.db.set_user_folders(&username, &folder_ids).await {
        Ok(()) => done("folders"),
        Err(e) => rejected(e),
    }
}

fn done(what: &str) -> Response {
    Redirect::to(&format!("{URL}?done={what}")).into_response()
}
