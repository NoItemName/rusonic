//! Handlers de playlists: listado, detalle y creación.

use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Response};
use rusonic_core::User;

use crate::handlers::{internal, not_found, page, track_rows};
use crate::pages::*;
use crate::views::*;
use crate::WebState;

/// `GET /playlists`: playlists del usuario.
pub(crate) async fn playlists(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
) -> Response {
    let pls = match state.db.playlists_of(&user.username).await {
        Ok(p) => p,
        Err(_) => return internal(),
    };
    let rows: Vec<PlaylistRow> = pls
        .iter()
        .map(|p| PlaylistRow::from_playlist(p, &user))
        .collect();
    render(PlaylistsPage {
        page: page(&user, "Playlists"),
        playlists: rows,
    })
}

/// `GET /playlist/<id>`: detalle de una playlist.
pub(crate) async fn playlist(
    State(state): State<WebState>,
    Path(id): Path<i64>,
    Extension(user): Extension<User>,
) -> Response {
    let p = match state.db.playlist_by_id(id).await {
        Ok(Some(p)) => p,
        Ok(None) => return not_found(),
        Err(_) => return internal(),
    };
    // Solo dueño o playlist pública (misma regla que el reference).
    if p.owner != user.username && !p.public {
        return not_found();
    }
    let scope = match crate::access::scope_for(&state, &user).await {
        Ok(s) => s,
        Err(_) => return internal(),
    };
    let (positions, songs): (Vec<_>, Vec<_>) = match state.db.playlist_entries(id).await {
        Ok(entries) => entries
            .into_iter()
            .filter(|(_, song)| crate::access::allowed(&song.root, scope.as_deref()))
            .unzip(),
        Err(_) => return internal(),
    };
    let mut tracks = track_rows(&state, &user, songs).await;
    let editable = p.owner == user.username;
    if editable {
        for (track, position) in tracks.iter_mut().zip(positions) {
            track.entry = Some(PlaylistEntry {
                playlist: id,
                position,
            });
        }
    }
    render(PlaylistPage {
        page: page(&user, &p.name),
        id,
        name: p.name,
        owner: p.owner,
        public: p.public,
        editable,
        missing: p.song_count.saturating_sub(tracks.len() as u64),
        tracks,
    })
}

/// Form de creación de playlist.
#[derive(serde::Deserialize)]
pub(crate) struct CreatePlaylistForm {
    pub name: String,
}

/// `POST /playlists`: crea una playlist con el nombre del form.
pub(crate) async fn playlist_create(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
    axum::extract::Form(form): axum::extract::Form<CreatePlaylistForm>,
) -> Response {
    let name = form.name.trim();
    if name.is_empty() {
        return axum::response::Redirect::to("/playlists").into_response();
    }
    match state.db.create_playlist(name, &user.username, &[]).await {
        Ok(id) => axum::response::Redirect::to(&format!("/playlist/{id}")).into_response(),
        Err(_) => internal(),
    }
}
