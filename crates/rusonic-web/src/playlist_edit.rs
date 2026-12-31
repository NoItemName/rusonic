//! Handlers que modifican playlists. Solo el dueño puede: una playlist
//! ajena responde 404, igual que una que no existe.
//!
//! Los rechazos que el usuario puede resolver (409 y 422) llevan en el
//! cuerpo el mensaje que la UI le muestra.

use axum::extract::{Extension, Form, Path, RawForm, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use rusonic_core::{CoreError, Playlist, User};

use crate::handlers::{internal, not_found};
use crate::pages::PlaylistOptions;
use crate::views::{render, PlaylistRow};
use crate::WebState;

/// La playlist `id` si es del usuario; si no, la respuesta de error.
async fn own_playlist(state: &WebState, user: &User, id: i64) -> Result<Playlist, Response> {
    match state.db.playlist_by_id(id).await {
        Ok(Some(p)) if p.owner == user.username => Ok(p),
        Ok(_) => Err(not_found()),
        Err(_) => Err(internal()),
    }
}

/// Las pistas a agregar: los campos `path` del form (uno por pista). Todas
/// tienen que estar en la biblioteca y ser visibles para el usuario; si no,
/// la respuesta de error.
async fn library_paths(
    state: &WebState,
    user: &User,
    form: &[u8],
) -> Result<Vec<String>, Response> {
    let paths: Vec<String> = form_urlencoded::parse(form)
        .filter(|(key, _)| key == "path")
        .map(|(_, value)| value.into_owned())
        .collect();
    if paths.is_empty() {
        return Err(invalid("No hay pistas para agregar."));
    }
    for path in &paths {
        match crate::access::song_for(state, user, path).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(conflict(
                    "Alguna de las pistas ya no está en la biblioteca. Recargá la página.",
                ))
            }
            Err(_) => return Err(internal()),
        }
    }
    Ok(paths)
}

/// `GET /playlists/options`: las playlists propias, para el diálogo de
/// agregar (fragmento htmx).
pub(crate) async fn options(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
) -> Response {
    let Ok(playlists) = state.db.playlists_of(&user.username).await else {
        return internal();
    };
    let playlists = playlists
        .iter()
        .map(|p| PlaylistRow::from_playlist(p, &user))
        .filter(|p| p.editable)
        .collect();
    render(PlaylistOptions { playlists })
}

/// `POST /playlist/<id>/tracks`: agrega pistas al final.
pub(crate) async fn add_tracks(
    State(state): State<WebState>,
    Path(id): Path<i64>,
    Extension(user): Extension<User>,
    RawForm(form): RawForm,
) -> Response {
    let playlist = match own_playlist(&state, &user, id).await {
        Ok(p) => p,
        Err(res) => return res,
    };
    let paths = match library_paths(&state, &user, &form).await {
        Ok(p) => p,
        Err(res) => return res,
    };
    match state.db.playlist_append(id, &paths).await {
        Ok(()) => added(paths.len(), &playlist.name),
        // La borraron en el medio.
        Err(CoreError::NotFound(_)) => not_found(),
        Err(_) => internal(),
    }
}

/// `POST /playlists/tracks`: crea la playlist `name` con las pistas dadas.
pub(crate) async fn create_with_tracks(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
    RawForm(form): RawForm,
) -> Response {
    let name = form_urlencoded::parse(&form)
        .find(|(key, _)| key == "name")
        .map(|(_, value)| value.trim().to_owned())
        .unwrap_or_default();
    if name.is_empty() {
        return missing_name();
    }
    let paths = match library_paths(&state, &user, &form).await {
        Ok(p) => p,
        Err(res) => return res,
    };
    match state
        .db
        .create_playlist(&name, &user.username, &paths)
        .await
    {
        Ok(_) => added(paths.len(), &name),
        Err(_) => internal(),
    }
}

/// Form para quitar una pista: la posición y qué pista mostraba la página.
#[derive(serde::Deserialize)]
pub(crate) struct RemoveForm {
    pub position: i64,
    pub path: String,
}

/// `POST /playlist/<id>/tracks/remove`: quita la pista de una posición.
pub(crate) async fn remove_track(
    State(state): State<WebState>,
    Path(id): Path<i64>,
    Extension(user): Extension<User>,
    Form(form): Form<RemoveForm>,
) -> Response {
    if let Err(res) = own_playlist(&state, &user, id).await {
        return res;
    }
    match state
        .db
        .playlist_remove(id, form.position, &form.path)
        .await
    {
        Ok(true) => Redirect::to(&format!("/playlist/{id}")).into_response(),
        Ok(false) => {
            conflict("La playlist cambió desde que abriste la página. Recargala y probá de nuevo.")
        }
        Err(_) => internal(),
    }
}

/// Form de edición. Un checkbox sin marcar no se envía.
#[derive(serde::Deserialize)]
pub(crate) struct EditForm {
    pub name: String,
    pub public: Option<String>,
}

/// `POST /playlist/<id>/edit`: cambia el nombre y si es pública.
pub(crate) async fn edit(
    State(state): State<WebState>,
    Path(id): Path<i64>,
    Extension(user): Extension<User>,
    Form(form): Form<EditForm>,
) -> Response {
    if let Err(res) = own_playlist(&state, &user, id).await {
        return res;
    }
    let name = form.name.trim();
    if name.is_empty() {
        return missing_name();
    }
    match state
        .db
        .update_playlist(id, Some(name), form.public.is_some(), None)
        .await
    {
        Ok(()) => Redirect::to(&format!("/playlist/{id}")).into_response(),
        Err(_) => internal(),
    }
}

/// `POST /playlist/<id>/delete`: borra una playlist.
pub(crate) async fn delete(
    State(state): State<WebState>,
    Path(id): Path<i64>,
    Extension(user): Extension<User>,
) -> Response {
    if let Err(res) = own_playlist(&state, &user, id).await {
        return res;
    }
    match state.db.delete_playlist(id).await {
        Ok(()) => Redirect::to("/playlists").into_response(),
        Err(_) => internal(),
    }
}

/// Confirmación que muestra el diálogo (texto plano, no HTML).
fn added(count: usize, playlist: &str) -> Response {
    if count == 1 {
        format!("Pista agregada a «{playlist}».").into_response()
    } else {
        format!("{count} pistas agregadas a «{playlist}».").into_response()
    }
}

fn missing_name() -> Response {
    invalid("Escribí un nombre para la playlist.")
}

fn invalid(message: &'static str) -> Response {
    (StatusCode::UNPROCESSABLE_ENTITY, message).into_response()
}

fn conflict(message: &'static str) -> Response {
    (StatusCode::CONFLICT, message).into_response()
}
