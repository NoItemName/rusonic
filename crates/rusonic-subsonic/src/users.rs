//! Handlers de usuarios: getUser / getUsers (roles admin, como el reference).

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::User;

use crate::auth::api_error;
use crate::browse::{param, params};
use crate::document::{ok, Node};
use crate::SubsonicState;

/// Un usuario: nombre + rol admin (roles restantes en false, salvo
/// playlist que el reference siempre activa).
fn user_node(u: &User) -> Node {
    Node::new()
        .attr("username", &u.username)
        .attr("scrobblerEnabled", false)
        .attr("adminRole", u.admin)
        .attr("settingsRole", u.admin)
        .attr("downloadRole", true)
        .attr("uploadRole", u.admin)
        .attr("playlistRole", true)
        .attr("coverArtRole", true)
        .attr("commentRole", u.admin)
        .attr("podcastRole", u.admin)
        .attr("streamRole", true)
        .attr("jukeboxRole", u.admin)
        .attr("shareRole", u.admin)
}

/// `GET /rest/getUser?username=<u>`: detalle de un usuario.
/// Solo el propio usuario o un admin pueden pedirlo (si no, 50).
pub async fn get_user(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = params(query.as_deref());
    let Some(username) = param(&params, "username") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    if username != user.username && !user.admin {
        return api_error(50, "Cannot get details for other users.", None);
    }
    match state.db.get_user(username).await {
        Err(_) => api_error(0, "A generic error.", None),
        Ok(None) => api_error(70, "No such user", None),
        Ok(Some(u)) => ok("user", user_node(&u)),
    }
}

/// `GET /rest/getUsers`: todos los usuarios (solo admin, si no 50).
pub async fn get_users(State(state): State<SubsonicState>, user: Extension<User>) -> Response {
    if !user.admin {
        return api_error(50, "Cannot get details for other users.", None);
    }
    match state.db.all_users().await {
        Err(_) => api_error(0, "A generic error.", None),
        Ok(users) => {
            let users = users.iter().map(user_node);
            ok("users", Node::new().list("user", users))
        }
    }
}
