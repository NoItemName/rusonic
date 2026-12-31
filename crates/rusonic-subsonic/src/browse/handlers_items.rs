//! Handlers de ítems del browse: getArtist, getAlbum, getSong, search2/3,
//! getRandomSongs, getGenres, getAlbumList2, getMusicFolders.

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::{CoreError, User};
use rusonic_db::{AlbumInfo, Db, Stars};

use crate::access::{allowed, scope_for};
use crate::auth::api_error;
use crate::document::{ok, Node};
use crate::stars::UserStars;
use crate::{album_id, SubsonicState};

use super::ids::{
    dir_name, dir_prefix, folder_filter, folder_id, folder_name, folder_scope, param, params,
    resolve_dir, tag_value,
};
use super::nodes::{album_header, album_node, known_year, single_artist, song_node, song_plays};

/// Error de DB -> 0 genérico (el reference mapea excepciones a GENERIC).
pub(crate) fn internal(e: CoreError) -> Response {
    let _ = e;
    api_error(0, "A generic error.", None)
}

/// Respuesta de getArtist: el artista con sus álbumes, o error 70 si no hay.
fn artist_response(id: &str, name: &str, albums: &[AlbumInfo], stars: &Stars) -> Response {
    if albums.is_empty() {
        return api_error(70, "No such artist", None);
    }
    let artist = Node::new()
        .attr("id", id)
        .attr("name", name)
        .attr_opt("starred", stars.artist(name))
        .list("album", albums.iter().map(|a| album_node(a, stars)));
    ok("artist", artist)
}

/// `GET /rest/getArtist?id=<nombre o id de directorio>`: álbumes del artista.
/// Con id de directorio, los de las pistas que hay bajo él.
pub async fn get_artist(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let Some(id) = param(&params, "id").or_else(|| param(&params, "name")) else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let resolved = match resolve_dir(&state, &user, id).await {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    if let Some((root, rel)) = resolved {
        let prefix = dir_prefix(&root, &rel);
        let songs = match state.db.songs_under(&root, &prefix).await {
            Err(e) => return internal(e),
            Ok(songs) => songs,
        };
        return match state.db.albums_under(&root, &prefix).await {
            Err(e) => internal(e),
            Ok(albums) => {
                // La carpeta puede ser la de un álbum: mejor el tag.
                let name = single_artist(&songs)
                    .map_or_else(|| dir_name(&root, &rel), ToString::to_string);
                artist_response(id, &name, &albums, &stars)
            }
        };
    }
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    match state.db.albums_with_artist(id, scope.as_deref()).await {
        Err(e) => internal(e),
        Ok(albums) => artist_response(id, id, &albums, &stars),
    }
}

/// `GET /rest/getAlbum?id=<id de álbum>`: pistas del álbum.
pub async fn get_album(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let Some(id) = param(&params, "id") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let Some((artist, name)) = album_id::decode(id) else {
        return api_error(70, "No such album", None);
    };
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    match state
        .db
        .album_tracks(&artist, &name, scope.as_deref())
        .await
    {
        Err(e) => internal(e),
        Ok(songs) if songs.is_empty() => api_error(70, "No such album", None),
        Ok(songs) => {
            let plays = match song_plays(&state.db, &songs).await {
                Ok(p) => p,
                Err(e) => return internal(e),
            };
            // La misma pista y el mismo año que en las listas (`AlbumInfo`).
            let cover = songs.iter().map(|s| s.path.as_str()).min();
            let year = songs.iter().filter_map(|s| s.year).max();
            let album = album_header((&artist, &name), cover.unwrap_or_default())
                .attr("songCount", songs.len() as u64)
                .attr_opt("year", known_year(year))
                .attr_opt("starred", stars.album((&artist, &name)))
                .list("song", songs.iter().map(|s| song_node(s, &stars, &plays)));
            ok("album", album)
        }
    }
}

/// `GET /rest/getSong?id=<path>`: metadatos de una pista.
pub async fn get_song(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let Some(id) = param(&params, "id") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    match state.db.song_by_path(id).await {
        Err(e) => internal(e),
        Ok(Some(mf)) if allowed(&mf.root, scope.as_deref()) => {
            let plays = match song_plays(&state.db, std::slice::from_ref(&mf)).await {
                Ok(p) => p,
                Err(e) => return internal(e),
            };
            ok("song", song_node(&mf, &stars, &plays))
        }
        Ok(_) => api_error(70, "No such song", None),
    }
}

/// `GET /rest/search?query=<texto>` (search2 en el reference).
pub async fn search(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    search_response(&state, &user, query.as_deref(), "searchResult2", &stars).await
}

/// `GET /rest/search3?query=<texto>&songCount=<n>&musicFolderId=<id>`.
pub async fn search3(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    search_response(&state, &user, query.as_deref(), "searchResult3", &stars).await
}

/// Cuerpo común de search2/search3: pistas que matchean (filtradas por
/// musicFolderId) y artistas/álbumes únicos derivados de ellas.
async fn search_response(
    state: &SubsonicState,
    user: &User,
    query: Option<&str>,
    tag: &'static str,
    stars: &Stars,
) -> Response {
    let params = params(query);
    let Some(q) = param(&params, "query").filter(|s| !s.is_empty()) else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let count = param(&params, "songCount")
        .or_else(|| param(&params, "count"))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(20);
    let folder = match folder_filter(state, user, &params).await {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let scope = match folder_scope(state, user, &folder).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let songs = state.db.search_media_in(q, count, scope.as_deref()).await;
    let songs = match songs {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let plays = match song_plays(&state.db, &songs).await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    // Artistas y álbumes únicos derivados de las pistas.
    let mut artists: Vec<&str> = Vec::new();
    // Identidad del álbum y la pista que le da la portada.
    let mut albums: Vec<((&str, &str), &str)> = Vec::new();
    for s in &songs {
        if let Some(a) = tag_value(&s.artist) {
            if !artists.contains(&a) {
                artists.push(a);
            }
        }
        let key = Db::album_key(s);
        if tag_value(&s.album).is_some() && !albums.iter().any(|(k, _)| *k == key) {
            albums.push((key, &s.path));
        }
    }
    let artists = artists.into_iter().map(|name| {
        Node::new()
            .attr("id", name)
            .attr("name", name)
            .attr_opt("starred", stars.artist(name))
    });
    let albums = albums
        .into_iter()
        .map(|(key, cover)| album_header(key, cover).attr_opt("starred", stars.album(key)));
    let result = Node::new()
        .attr("offset", 0)
        .attr("totalHits", songs.len() as u64)
        .list("artist", artists)
        .list("album", albums)
        .list("song", songs.iter().map(|s| song_node(s, stars, &plays)));
    ok(tag, result)
}

/// `GET /rest/getRandomSongs?size=&genre=&musicFolderId=`: pistas al azar.
/// size por defecto 10, máximo 500.
pub async fn get_random_songs(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let size = param(&params, "size")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(10)
        .min(500);
    let genre = param(&params, "genre").filter(|g| !g.is_empty());
    let folder = match folder_filter(&state, &user, &params).await {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let scope = match folder_scope(&state, &user, &folder).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let songs = state.db.random_songs(scope.as_deref(), genre, size).await;
    match songs {
        Err(e) => internal(e),
        Ok(songs) => {
            let plays = match song_plays(&state.db, &songs).await {
                Ok(p) => p,
                Err(e) => return internal(e),
            };
            let songs = songs.iter().map(|s| song_node(s, &stars, &plays));
            ok("randomSongs", Node::new().list("song", songs))
        }
    }
}

/// `GET /rest/getGenres`: géneros con conteo de pistas y álbumes.
pub async fn get_genres(State(state): State<SubsonicState>, user: Extension<User>) -> Response {
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let genres = match state.db.genres(scope.as_deref()).await {
        Ok(g) => g,
        Err(e) => return internal(e),
    };
    let genres = genres.into_iter().map(|(name, songs, albums)| {
        Node::new()
            .attr("songCount", songs)
            .attr("albumCount", albums)
            .text(name)
    });
    ok("genres", Node::new().list("genre", genres))
}

/// `GET /rest/getAlbumList2?type=<sort>&size=<n>&offset=<n>&musicFolderId=`:
/// lista de álbumes. size se limita a 0..=500 como el reference; offset salta.
pub async fn get_album_list2(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let Some(sort) = param(&params, "type") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let size = param(&params, "size")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(10)
        .min(500);
    let offset = param(&params, "offset")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let limit = size.saturating_add(offset);
    let folder = match folder_filter(&state, &user, &params).await {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let scope = match folder_scope(&state, &user, &folder).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let albums = state.db.album_list(sort, limit, scope.as_deref()).await;
    let albums = match albums {
        Ok(a) => a,
        Err(e) => return internal(e),
    };
    let page = albums.iter().skip(offset as usize);
    let page = page.map(|a| album_node(a, &stars));
    let list = Node::new().attr("offset", offset).list("album", page);
    ok("albumList2", list)
}

/// `GET /rest/getMusicFolders`: las carpetas de música configuradas (una o
/// más, como el reference: Music + carpetas de usuario). El nombre es el del
/// directorio; el id es `folder_id` de su ruta canónica (estable entre
/// reinicios, opaco para el cliente).
pub async fn get_music_folders(
    State(state): State<SubsonicState>,
    user: Extension<User>,
) -> Response {
    let roots = match crate::access::visible_roots(&state, &user).await {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    let folders = roots.into_iter().map(|root| {
        Node::new()
            .attr("id", folder_id(&root))
            .attr("name", folder_name(&root))
    });
    ok("musicFolders", Node::new().list("musicFolder", folders))
}
