//! Handlers de letras: `GET /rest/getLyrics` (legacy, texto plano) y
//! `GET /rest/getLyricsBySongId` (moderno, líneas estructuradas).
//!
//! Fuentes de la letra, en orden (ver `resolve`): archivo local junto
//! al track, caché en DB, y LRCLIB solo cuando un cliente la pide. La
//! consulta a LRCLIB guarda el resultado en la DB, así que se hace una
//! sola vez por pista.
//!
//! Identificación de la pista: `id` (path, nuestro modelo de IDs) o
//! `artist`+`title` (búsqueda por título, primer match con el artista;
//! solo en el endpoint legacy).

mod format;
mod local;
mod resolve;

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;
use rusonic_core::{CoreError, MediaFile, User};

use crate::access::{allowed, scope_for};
use crate::auth::api_error;
use crate::browse::{internal, param, params};
use crate::document::{ok, Node};
use crate::lyrics::resolve::ResolveError;
use crate::SubsonicState;

/// Letra resuelta de una pista, sin importar la fuente.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LyricsContent {
    pub plain: Option<String>,
    pub synced: Option<String>,
}

impl LyricsContent {
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    pub(crate) fn has_text(&self) -> bool {
        [&self.plain, &self.synced]
            .into_iter()
            .flatten()
            .any(|text| !text.trim().is_empty())
    }
}

/// `GET /rest/getLyrics?id=<path>` ó `?artist=..&title=..`
pub(crate) async fn get_lyrics(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = params(query.as_deref());
    let artist = param(&params, "artist").unwrap_or("").to_string();
    let title = param(&params, "title").unwrap_or("").to_string();
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };

    // Pista por id (path) o por artist+title.
    let file = if let Some(id) = param(&params, "id") {
        match file_by_id(&state, scope.as_deref(), id).await {
            Ok(Some(f)) => Some(f),
            Ok(None) => return api_error(70, "The requested data was not found.", None),
            Err(e) => return internal(e),
        }
    } else if !title.is_empty() {
        match find_by_artist_title(&state, &artist, &title, scope.as_deref()).await {
            Ok(f) => f,
            Err(e) => return internal(e),
        }
    } else {
        return api_error(10, "Required parameter is missing.", None);
    };

    // Sin pista (búsqueda sin match): lyrics vacío, como el reference.
    let Some(file) = file else {
        return lyrics_response("", &artist, &title);
    };

    // Con id, el artist/title de la respuesta salen de la pista (el cliente
    // los usa para validar; el reference hace lo mismo).
    let has_id_param = param(&params, "id").is_some();
    let artist = if has_id_param {
        file.artist.clone().unwrap_or(artist)
    } else {
        artist
    };
    let title = if has_id_param {
        file.title.clone()
    } else {
        title
    };

    match resolve::resolve_lyrics(&state, &file).await {
        Ok(content) => lyrics_response(&format::legacy_text(&content), &artist, &title),
        Err(error) => resolve_error_response(error),
    }
}

/// `GET /rest/getLyricsBySongId?id=<path>`
pub(crate) async fn get_lyrics_by_song_id(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
) -> Response {
    let params = params(query.as_deref());
    let Some(id) = param(&params, "id") else {
        return api_error(10, "Required parameter is missing.", None);
    };
    let scope = match scope_for(&state, &user).await {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let file = match file_by_id(&state, scope.as_deref(), id).await {
        Ok(Some(f)) => f,
        Ok(None) => return api_error(70, "The requested data was not found.", None),
        Err(e) => return internal(e),
    };

    let content = match resolve::resolve_lyrics(&state, &file).await {
        Ok(content) => content,
        Err(error) => return resolve_error_response(error),
    };
    let artist = file.artist.clone().unwrap_or_default();
    let structured =
        format::structured_lyrics_node(&content, &artist, &file.title, file.duration_ms);
    ok("lyrics", Node::new().one("structuredLyrics", structured))
}

/// Pista por id (path), solo si está dentro del scope del usuario.
async fn file_by_id(
    state: &SubsonicState,
    scope: Option<&str>,
    id: &str,
) -> Result<Option<MediaFile>, CoreError> {
    let file = state.db.song_by_path(id).await?;
    Ok(file.filter(|f| allowed(&f.root, scope)))
}

/// Busca una pista por título (búsqueda LIKE de la DB) y descarta los que
/// no matcheen el artista pedido (case-insensitive, contiene).
async fn find_by_artist_title(
    state: &SubsonicState,
    artist: &str,
    title: &str,
    scope: Option<&str>,
) -> Result<Option<MediaFile>, CoreError> {
    let hits = state.db.search_media_in(title, 50, scope).await?;
    let needle = artist.trim().to_lowercase();
    let found = hits
        .iter()
        .find(|f| {
            needle.is_empty()
                || f.artist
                    .as_deref()
                    .is_some_and(|a| a.to_lowercase().contains(&needle))
        })
        .cloned();
    Ok(found.or_else(|| hits.into_iter().next()))
}

/// `lyrics` con `artist` y `title`; sin texto si no hay letra.
fn lyrics_response(content: &str, artist: &str, title: &str) -> Response {
    let lyrics = Node::new().attr("artist", artist).attr("title", title);
    if content.is_empty() {
        ok("lyrics", lyrics)
    } else {
        ok("lyrics", lyrics.text(content))
    }
}

/// Errores de resolución: DB es interno; el servicio de letras caído
/// (red, rate-limit agotado) se reporta como no disponible, sin cachear.
fn resolve_error_response(error: ResolveError) -> Response {
    match error {
        ResolveError::Db(e) => internal(e),
        ResolveError::Unavailable => api_error(0, "Lyrics service unavailable.", None),
    }
}
