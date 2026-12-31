//! Handlers de playlists: getPlaylists / getPlaylist / createPlaylist /
//! updatePlaylist / deletePlaylist.
//!
//! Modelo: playlists por usuario (las propias + las públicas). Las
//! canciones se referencian por path (id opaco de pista). Los songId del
//! reference son enteros; acá son esos paths, y el parámetro se repite.

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::{CoreError, Playlist, User};
use rusonic_db::Stars;

use crate::access::{allowed, scope_for};
use crate::auth::api_error;
use crate::browse::{internal, param, params, song_node, song_plays};
use crate::document::{ok, ok_empty, Node};
use crate::stars::UserStars;
use crate::SubsonicState;

/// Fecha en formato ISO-8601 que entiende Subsonic (yyyy-MM-ddTHH:mm:ssZ).
fn iso(ts: i64) -> String {
    let secs = ts.max(0) as u64;
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Conversión epoch -> (año, mes, día, hora, minuto, segundo) sin deps.
/// Algoritmo de Howard Hinnant (civil_from_days).
fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

/// Días desde epoch -> (año, mes, día). Algoritmo de Howard Hinnant.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Una playlist sin sus entradas.
fn playlist_node(p: &Playlist) -> Node {
    Node::new()
        .attr("id", p.id.to_string())
        .attr("name", &p.name)
        .attr("owner", &p.owner)
        .attr("public", p.public)
        .attr("songCount", p.song_count)
        .attr("duration", p.duration_ms / 1000)
        .attr("created", iso(p.created))
        .attr("changed", iso(p.changed))
}

/// Acceso: lectura dueño o público; escritura solo dueño.
/// (Igual que el reference: los admins NO tienen permiso especial
/// sobre playlists — `PlaylistService.isReadAllowed/isWriteAllowed`.)
fn read_allowed(p: &Playlist, user: &User) -> bool {
    p.owner == user.username || p.public
}
fn write_allowed(p: &Playlist, user: &User) -> bool {
    p.owner == user.username
}

/// `GET /rest/getPlaylists`: playlists visibles del usuario.
pub async fn get_playlists(State(state): State<SubsonicState>, user: Extension<User>) -> Response {
    match state.db.playlists_of(&user.username).await {
        Err(_) => api_error(0, "A generic error.", None),
        Ok(list) => {
            let list = list.iter().map(playlist_node);
            ok("playlists", Node::new().list("playlist", list))
        }
    }
}

/// `GET /rest/getPlaylist?id=<n>`: detalle con entradas.
pub async fn get_playlist(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let Some(raw) = param(&params, "id") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let id: i64 = match raw.parse() {
        Ok(v) => v,
        Err(_) => return api_error(10, "Invalid argument: id debe ser entero.", None),
    };
    let p = match state.db.playlist_by_id(id).await {
        Err(_) => return api_error(0, "A generic error.", None),
        Ok(None) => {
            return api_error(70, format!("Playlist not found: {id}").as_str(), None);
        }
        Ok(Some(p)) => p,
    };
    if !read_allowed(&p, &user) {
        return api_error(50, "Permission denied for playlist.", None);
    }
    detail(&state, &p, &user, &stars).await
}

/// Respuesta con una playlist y sus entradas, filtradas al scope del usuario.
async fn detail(state: &SubsonicState, p: &Playlist, user: &User, stars: &Stars) -> Response {
    let scope = match scope_for(state, user).await {
        Ok(s) => s,
        Err(_) => return api_error(0, "A generic error.", None),
    };
    let songs = match state.db.playlist_songs(p.id).await {
        Err(_) => return api_error(0, "A generic error.", None),
        Ok(s) => s,
    };
    let plays = match song_plays(&state.db, &songs).await {
        Ok(p) => p,
        Err(e) => return internal(e),
    };
    let entries = songs
        .iter()
        .filter(|s| allowed(&s.root, scope.as_deref()))
        .map(|s| song_node(s, stars, &plays));
    ok("playlist", playlist_node(p).list("entry", entries))
}

/// Valida que todos los songId existan y estén en el scope del usuario.
async fn check_songs(
    state: &SubsonicState,
    user: &User,
    songs: &[String],
) -> Result<Result<(), Response>, CoreError> {
    if songs.is_empty() {
        return Ok(Ok(()));
    }
    let scope = scope_for(state, user).await?;
    for song in songs {
        match state.db.song_by_path(song).await? {
            Some(s) if allowed(&s.root, scope.as_deref()) => {}
            _ => return Ok(Err(api_error(70, "No such song", None))),
        }
    }
    Ok(Ok(()))
}

/// Valores de un parámetro repetible.
fn values(params: &[(String, String)], key: &str) -> Vec<String> {
    let found = params.iter().filter(|(k, _)| k == key);
    found.map(|(_, v)| v.clone()).collect()
}

/// `GET /rest/createPlaylist?name=<n>[&playlistId=<n>][&songId=<path>...]`.
///
/// Reference: con `playlistId` reemplaza las canciones de una playlist
/// existente (requiere permiso de escritura); si no, con `name` crea una
/// nueva. Si faltan ambos, code 10. Responde la playlist con sus entradas,
/// que es como el cliente se entera del id (API 1.14.0).
pub async fn create_playlist(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    UserStars(stars): UserStars,
) -> Response {
    let params = params(query.as_deref());
    let songs = values(&params, "songId");
    match check_songs(&state, &user, &songs).await {
        Err(e) => return internal(e),
        Ok(Err(response)) => return response,
        Ok(Ok(())) => {}
    }

    let saved = if let Some(raw) = param(&params, "playlistId") {
        // Rama reference: reemplazar canciones de una playlist propia.
        let Ok(id) = raw.parse::<i64>() else {
            return api_error(0, "Invalid argument: playlistId.", None);
        };
        let Some(p) = lookup(&state, id).await else {
            return api_error(70, format!("Playlist not found: {id}").as_str(), None);
        };
        if !write_allowed(&p, &user) {
            return api_error(
                50,
                format!("Permission denied for playlist {id}").as_str(),
                None,
            );
        }
        // Reemplaza canciones; sin songId deja la playlist vacía.
        let update = state.db.update_playlist(id, None, p.public, Some(&songs));
        update.await.map(|()| id)
    } else if let Some(name) = param(&params, "name") {
        state.db.create_playlist(name, &user.username, &songs).await
    } else {
        return api_error(10, "Playlist ID or name must be specified.", None);
    };
    let Ok(id) = saved else {
        return api_error(0, "A generic error.", None);
    };
    match lookup(&state, id).await {
        Some(p) => detail(&state, &p, &user, &stars).await,
        None => api_error(0, "A generic error.", None),
    }
}

/// Entradas (posición real y path) a las que apuntan los `songIndexToRemove`.
///
/// El índice cuenta lo que muestra getPlaylist, que omite las pistas que ya no
/// están en la biblioteca; la posición guardada las cuenta y además puede
/// tener huecos. None si un índice no es de ninguna entrada.
async fn entries_at(
    state: &SubsonicState,
    user: &User,
    id: i64,
    indexes: &[String],
) -> Result<Option<Vec<(i64, String)>>, CoreError> {
    if indexes.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let scope = scope_for(state, user).await?;
    let entries: Vec<_> = state
        .db
        .playlist_entries(id)
        .await?
        .into_iter()
        .filter(|(_, song)| allowed(&song.root, scope.as_deref()))
        .collect();
    let at = |index: &String| {
        let (position, song) = entries.get(index.parse::<usize>().ok()?)?;
        Some((*position, song.path.clone()))
    };
    Ok(indexes.iter().map(at).collect())
}

/// `GET /rest/updatePlaylist?playlistId=<n>[&name=..][&public=..][&songId=..]
/// [&songIdToAdd=..][&songIndexToRemove=..]`.
///
/// Reference: `playlistId` es requerido (code 10 si falta); no encontrada
/// -> 70, sin permiso -> 50. `public` solo cambia si viene el parámetro.
///
/// Los `songIndexToRemove` son los de la lista antes del pedido y los
/// `songIdToAdd` van al final. `songId`, que reemplaza la lista entera, es
/// propio de este servidor. Todo se valida antes de cambiar nada.
pub async fn update_playlist(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = params(query.as_deref());
    let Some(raw) = param(&params, "playlistId") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let Ok(id) = raw.parse::<i64>() else {
        return api_error(0, "Invalid argument: playlistId.", None);
    };
    let Some(p) = lookup(&state, id).await else {
        return api_error(70, format!("Playlist not found: {id}").as_str(), None);
    };
    if !write_allowed(&p, &user) {
        return api_error(
            50,
            format!("Permission denied for playlist {id}").as_str(),
            None,
        );
    }
    let name = param(&params, "name");
    let public = param(&params, "public")
        .map(|v| v == "true")
        .unwrap_or(p.public);
    let songs = values(&params, "songId");
    match check_songs(&state, &user, &songs).await {
        Err(e) => return internal(e),
        Ok(Err(response)) => return response,
        Ok(Ok(())) => {}
    }
    let songs = (!songs.is_empty()).then_some(songs.as_slice());
    let added = values(&params, "songIdToAdd");
    match check_songs(&state, &user, &added).await {
        Err(e) => return internal(e),
        Ok(Err(response)) => return response,
        Ok(Ok(())) => {}
    }
    let indexes = values(&params, "songIndexToRemove");
    let removed = match entries_at(&state, &user, id, &indexes).await {
        Err(e) => return internal(e),
        Ok(None) => return api_error(0, "Invalid argument: songIndexToRemove.", None),
        Ok(Some(entries)) => entries,
    };

    let change = async {
        for (position, path) in &removed {
            // Un índice repetido o una entrada que otro acaba de quitar no
            // coinciden con nada, y está bien.
            state.db.playlist_remove(id, *position, path).await?;
        }
        state.db.update_playlist(id, name, public, songs).await?;
        if added.is_empty() {
            return Ok(());
        }
        state.db.playlist_append(id, &added).await
    };
    match change.await {
        Err(e) => internal(e),
        Ok(()) => ok_empty(),
    }
}

/// `GET /rest/deletePlaylist?id=<n>` (parámetro `id` como el reference).
pub async fn delete_playlist(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = params(query.as_deref());
    let Some(raw) = param(&params, "id") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let Ok(id) = raw.parse::<i64>() else {
        return api_error(0, "Invalid argument: id.", None);
    };
    let Some(p) = lookup(&state, id).await else {
        return api_error(70, format!("Playlist not found: {id}").as_str(), None);
    };
    if !write_allowed(&p, &user) {
        return api_error(
            50,
            format!("Permission denied for playlist {id}").as_str(),
            None,
        );
    }
    match state.db.delete_playlist(id).await {
        Err(_) => api_error(0, "A generic error.", None),
        Ok(()) => ok_empty(),
    }
}

/// Busca una playlist por id; None si no existe (sin checar permisos).
async fn lookup(state: &SubsonicState, id: i64) -> Option<Playlist> {
    state.db.playlist_by_id(id).await.ok()?
}
