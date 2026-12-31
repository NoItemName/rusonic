//! Handlers de acciones sobre pistas (htmx): estrella y rating.

use axum::extract::{Extension, State};
use axum::response::Response;
use rusonic_core::User;

use crate::handlers::{internal, not_found, track_rows};
use crate::pages::*;
use crate::views::*;
use crate::WebState;

/// Form de toggle de estrella.
#[derive(serde::Deserialize)]
pub(crate) struct TrackForm {
    pub path: String,
    pub playlist: Option<i64>,
    pub position: Option<i64>,
}

/// Form de rating.
#[derive(serde::Deserialize)]
pub(crate) struct RateForm {
    pub path: String,
    pub rating: u8,
    pub playlist: Option<i64>,
    pub position: Option<i64>,
}

/// La entrada que mandó una fila de playlist propia, para devolver la fila
/// con su botón de quitar. No da permisos: los controla la acción de quitar.
fn entry(playlist: Option<i64>, position: Option<i64>) -> Option<PlaylistEntry> {
    Some(PlaylistEntry {
        playlist: playlist?,
        position: position?,
    })
}

/// `POST /track/star`: alterna la estrella de una pista (htmx).
/// Devuelve la fila actualizada como fragmento htmx.
pub(crate) async fn track_toggle_star(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
    axum::extract::Form(form): axum::extract::Form<TrackForm>,
) -> Response {
    let path = form.path.trim();
    if path.is_empty() {
        return internal();
    }
    match crate::access::song_for(&state, &user, path).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    }
    // star/unstar según el estado actual: si ya está, se quita.
    let is_starred = state
        .db
        .starred_paths(&user.username)
        .await
        .ok()
        .is_some_and(|paths| paths.iter().any(|p| p == path));
    let result = if is_starred {
        state.db.unset_starred(&user.username, path).await
    } else {
        state.db.set_starred(&user.username, path).await
    };
    if result.is_err() {
        return internal();
    }
    let entry = entry(form.playlist, form.position);
    row_fragment(&state, &user, path, entry).await
}

/// `POST /track/rate`: fija el rating de una pista (htmx).
pub(crate) async fn track_rate(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
    axum::extract::Form(form): axum::extract::Form<RateForm>,
) -> Response {
    let path = form.path.trim();
    if path.is_empty() || !(1..=5).contains(&form.rating) {
        return internal();
    }
    match crate::access::song_for(&state, &user, path).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    }
    if state
        .db
        .set_rating(&user.username, path, Some(form.rating))
        .await
        .is_err()
    {
        return internal();
    }
    let entry = entry(form.playlist, form.position);
    row_fragment(&state, &user, path, entry).await
}

/// Arma el fragmento htmx de una pista (fila de tabla actualizada).
async fn row_fragment(
    state: &WebState,
    user: &User,
    path: &str,
    entry: Option<PlaylistEntry>,
) -> Response {
    let file = match crate::access::song_for(state, user, path).await {
        Ok(Some(f)) => f,
        _ => return not_found(),
    };
    let tracks = track_rows(state, user, vec![file]).await;
    let Some(mut track) = tracks.into_iter().next() else {
        return not_found();
    };
    track.entry = entry;
    render(TrackRowFragment { track })
}
