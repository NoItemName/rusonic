//! Handlers de ratings: setRating y getRatings.
//!
//! Modelo: rating 1..5 por usuario+pista (path como id), en la tabla
//! user_rating de la migración 0003.

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::User;

use crate::access::{allowed, scope_for};
use crate::auth::api_error;
use crate::browse::{internal, param, params};
use crate::document::{ok, ok_empty, Node};
use crate::SubsonicState;

/// `GET /rest/setRating?id=<path>&rating=<n>`: rating 1..5, 0 = quitar.
pub async fn set_rating(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = params(query.as_deref());
    let Some(id) = param(&params, "id") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let Some(raw) = param(&params, "rating") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let rating: i64 = match raw.parse() {
        Ok(v) => v,
        Err(_) => {
            return api_error(
                10,
                "Invalid argument: rating debe ser un entero 0..5.",
                None,
            );
        }
    };
    if !(0..=5).contains(&rating) {
        return api_error(10, "Invalid argument: rating fuera de 0..5.", None);
    }
    let rating = if rating == 0 {
        None
    } else {
        Some(rating as u8)
    };
    if !user.admin {
        let scope = match scope_for(&state, &user).await {
            Ok(s) => s,
            Err(e) => return internal(e),
        };
        match state.db.song_by_path(id).await {
            Err(e) => return internal(e),
            Ok(Some(song)) if allowed(&song.root, scope.as_deref()) => {}
            Ok(_) => return api_error(70, "The requested data was not found.", None),
        }
    }
    match state.db.set_rating(&user.username, id, rating).await {
        Ok(()) => ok_empty(),
        Err(e) => internal(e),
    }
}

/// `GET /rest/getRatings`: ratings del usuario como `<ratings><rating id=..>n</rating></ratings>`.
pub async fn get_ratings(State(state): State<SubsonicState>, user: Extension<User>) -> Response {
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    match state.db.ratings(&user.username).await {
        Ok(ratings) => {
            let mut visible = Vec::new();
            for (path, rating) in ratings {
                if !user.admin {
                    match state.db.song_by_path(&path).await {
                        Ok(Some(song)) if allowed(&song.root, scope.as_deref()) => {}
                        Ok(_) => continue,
                        Err(e) => return internal(e),
                    }
                }
                visible.push((path, rating));
            }
            let ratings = visible
                .into_iter()
                .map(|(path, rating)| Node::new().attr("id", path).text(u32::from(rating)));
            ok("ratings", Node::new().list("rating", ratings))
        }
        Err(e) => internal(e),
    }
}
