//! Handlers de favoritos: star, unstar, getStarred y getStarred2.
//!
//! - `id`: una pista. Una carpeta es un error: no se guardan carpetas
//!   favoritas, y elegir por el usuario el álbum o el artista que contiene
//!   sería adivinar.
//! - `albumId`: un id de álbum.
//! - `artistId`: el nombre del artista o, como en getArtist, el id de
//!   directorio que da getIndexes, si todas sus pistas son del mismo.
//!
//! Los demás handlers anotan lo que listan con [`UserStars`].

use axum::extract::{FromRequestParts, RawQuery, State};
use axum::http::request::Parts;
use axum::response::Response;
use axum::Extension;

use rusonic_core::{CoreError, User};
use rusonic_db::{Star, Stars};

use crate::auth::api_error;
use crate::browse::{
    album_node, folder_filter, folder_scope, internal, params, single_artist, song_node,
    song_plays, songs_in_dir,
};
use crate::document::{ok, ok_empty, Node};
use crate::{album_id, SubsonicState};

/// Favoritos del usuario autenticado, en una sola lectura por pedido.
pub(crate) struct UserStars(pub(crate) Stars);

impl FromRequestParts<SubsonicState> for UserStars {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &SubsonicState,
    ) -> Result<Self, Self::Rejection> {
        let Some(user) = parts.extensions.get::<User>() else {
            return Err(api_error(40, "Wrong username or password.", None));
        };
        let stars = state.db.stars(&user.username).await;
        stars.map(UserStars).map_err(internal)
    }
}

/// Un error de la API: código y mensaje.
type Failure = (u32, &'static str);

const NOT_FOUND: Failure = (70, "The requested data was not found.");
const DB: Failure = (0, "A generic error.");

/// Pista a la que apunta un `id`.
async fn song_star(state: &SubsonicState, user: &User, id: &str) -> Result<Star, Failure> {
    let songs = songs_in_dir(state, user, id).await.map_err(|_| DB)?;
    match songs {
        None => Ok(Star::Song(id.to_owned())),
        Some(Ok(songs)) if songs.is_empty() => Err(NOT_FOUND),
        Some(Ok(_)) => Err((0, "Folders cannot be starred: use albumId or artistId.")),
        Some(Err(_)) => Err(DB),
    }
}

/// Artista al que apunta un `artistId`.
async fn artist_star(state: &SubsonicState, user: &User, id: &str) -> Result<Star, Failure> {
    let songs = songs_in_dir(state, user, id).await.map_err(|_| DB)?;
    match songs {
        None => Ok(Star::Artist(id.to_owned())),
        Some(Ok(songs)) if songs.is_empty() => Err(NOT_FOUND),
        Some(Ok(songs)) => match single_artist(&songs) {
            Some(artist) => Ok(Star::Artist(artist.to_owned())),
            None => Err((0, "The folder does not belong to a single artist.")),
        },
        Some(Err(_)) => Err(DB),
    }
}

/// Todo lo que nombra un pedido de star/unstar.
async fn requested(
    state: &SubsonicState,
    user: &User,
    query: Option<&str>,
) -> Result<Vec<Star>, Failure> {
    let scope = crate::access::scope_for(state, user)
        .await
        .map_err(|_| DB)?;
    let mut stars = Vec::new();
    for (key, id) in params(query) {
        let star = match key.as_str() {
            "id" => song_star(state, user, &id).await?,
            "albumId" => {
                let (artist, name) = album_id::decode(&id).ok_or(NOT_FOUND)?;
                Star::Album { artist, name }
            }
            "artistId" => artist_star(state, user, &id).await?,
            _ => continue,
        };
        if scope.is_some() {
            let visible = match &star {
                Star::Song(path) => match state.db.song_by_path(path).await {
                    Ok(Some(song)) => crate::access::allowed(&song.root, scope.as_deref()),
                    _ => false,
                },
                Star::Album { artist, name } => state
                    .db
                    .album_tracks(artist, name, scope.as_deref())
                    .await
                    .is_ok_and(|songs| !songs.is_empty()),
                Star::Artist(artist) => state
                    .db
                    .albums_with_artist(artist, scope.as_deref())
                    .await
                    .is_ok_and(|albums| !albums.is_empty()),
            };
            if !visible {
                return Err(NOT_FOUND);
            }
        }
        stars.push(star);
    }
    if stars.is_empty() {
        return Err((10, "Required parameter is missing."));
    }
    Ok(stars)
}

async fn change(
    state: &SubsonicState,
    query: Option<&str>,
    user: &User,
    starred: bool,
) -> Response {
    let stars = match requested(state, user, query).await {
        Ok(stars) => stars,
        Err((code, message)) => return api_error(code, message, None),
    };
    match state.db.set_stars(&user.username, &stars, starred).await {
        Ok(()) => ok_empty(),
        Err(CoreError::NotFound(_)) => api_error(NOT_FOUND.0, NOT_FOUND.1, None),
        Err(e) => internal(e),
    }
}

/// `GET /rest/star?id=&albumId=&artistId=`, todos repetibles: marca todos o,
/// si alguno no existe, ninguno.
pub async fn star(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    change(&state, query.as_deref(), &user, true).await
}

/// `GET /rest/unstar`: lo contrario de [`star`], con los mismos parámetros.
pub async fn unstar(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    change(&state, query.as_deref(), &user, false).await
}

/// `GET /rest/getStarred?musicFolderId=`: favoritos del usuario. Lleva lo
/// mismo que getStarred2, porque los ids son los mismos en toda la API.
pub async fn get_starred(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    stars: UserStars,
) -> Response {
    starred_response(&state, query.as_deref(), &user, &stars.0, "starred").await
}

/// `GET /rest/getStarred2?musicFolderId=`: favoritos del usuario.
pub async fn get_starred2(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    stars: UserStars,
) -> Response {
    starred_response(&state, query.as_deref(), &user, &stars.0, "starred2").await
}

/// Artistas, álbumes y pistas, los más recientes primero. Lo que ya no está en
/// la biblioteca se omite.
async fn starred_response(
    state: &SubsonicState,
    query: Option<&str>,
    user: &User,
    stars: &Stars,
    tag: &'static str,
) -> Response {
    let starred = match folder_filter(state, user, &params(query)).await {
        Ok(folder) => match folder_scope(state, user, &folder).await {
            Ok(scope) => state.db.starred(&user.username, scope.as_deref()).await,
            Err(e) => Err(e),
        },
        Err(e) => Err(e),
    };
    let starred = match starred {
        Ok(starred) => starred,
        Err(e) => return internal(e),
    };
    let artists = starred.artists.iter().map(|(name, albums)| {
        Node::new()
            .attr("id", name)
            .attr("name", name)
            .attr("albumCount", *albums)
            .attr_opt("starred", stars.artist(name))
    });
    let plays = match song_plays(&state.db, &starred.songs).await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    let content = Node::new()
        .list("artist", artists)
        .list("album", starred.albums.iter().map(|a| album_node(a, stars)))
        .list(
            "song",
            starred.songs.iter().map(|s| song_node(s, stars, &plays)),
        );
    ok(tag, content)
}
