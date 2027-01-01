//! Handler de lyrics: `GET /rest/getLyrics`.
//!
//! El reference consulta un servicio web (lyricswiki/lyricsfreak) con
//! `artist`+`title`; acá es TODO local: se busca un archivo de letra junto
//! al track (`<stem>.lrc` o `<stem>.txt`, en ese orden). Si no hay, se
//! responde `<lyrics>` vacío (igual que el reference cuando el servicio no
//! encuentra nada).
//!
//! Identificación de la pista: `id` (path, nuestro modelo de IDs) o
//! `artist`+`title` (búsqueda por título, primer match con el artista).

use std::path::Path;

use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;

use rusonic_core::{MediaFile, User};

use crate::access::{allowed, scope_for};
use crate::auth::api_error;
use crate::browse::{internal, param, params};
use crate::document::{ok, Node};
use crate::SubsonicState;

/// `GET /rest/getLyrics?id=<path>` ó `?artist=..&title=..`
pub async fn get_lyrics(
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
        match state.db.song_by_path(id).await {
            Ok(Some(f)) if allowed(&f.root, scope.as_deref()) => Some(f),
            Ok(_) => {
                return api_error(70, "The requested data was not found.", None);
            }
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
    let artist = if param(&params, "id").is_some() {
        file.artist.clone().unwrap_or(artist)
    } else {
        artist
    };
    let title = if param(&params, "id").is_some() {
        file.title.clone()
    } else {
        title
    };

    match read_lyrics_file(&file) {
        Ok(content) => lyrics_response(&content, &artist, &title),
        Err(e) => internal(rusonic_core::CoreError::Db(format!("lyrics: {e}"))),
    }
}

/// Busca una pista por título (búsqueda LIKE de la DB) y descarta los que
/// no matcheen el artista pedido (case-insensitive, contiene).
async fn find_by_artist_title(
    state: &SubsonicState,
    artist: &str,
    title: &str,
    scope: Option<&str>,
) -> Result<Option<MediaFile>, rusonic_core::CoreError> {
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

/// Letra junto al track: `<stem>.lrc` primero, `<stem>.txt` después.
/// Devuelve el contenido con las marcas de tiempo `[..]` de los .lrc
/// removidas (el cliente las ignora igual; texto plano es más limpio).
///
/// En pistas virtuales de un cue el stem sale del archivo FÍSICO (la letra
/// vive en la carpeta del álbum, junto al físico, no junto al id `#NN`).
fn read_lyrics_file(file: &MediaFile) -> Result<String, std::io::Error> {
    let path = Path::new(file.physical_path.as_deref().unwrap_or(&file.path));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let dir = path.parent().unwrap_or(Path::new("/"));
    for ext in ["lrc", "txt"] {
        let candidate = dir.join(format!("{stem}.{ext}"));
        if candidate.is_file() {
            let raw = std::fs::read_to_string(&candidate)?;
            let content = if ext == "lrc" {
                strip_lrc_tags(&raw)
            } else {
                raw
            };
            return Ok(content.trim().to_string());
        }
    }
    Ok(String::new())
}

/// Quita las marcas `[mm:ss.xx]` / `[mm:ss]` de una letra sincronizada.
fn strip_lrc_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let mut rest = line;
        // Las tags siempre van al inicio de la línea, pegadas o no.
        while let Some(after) = rest.strip_prefix('[') {
            match after.find(']') {
                Some(pos) => rest = &after[pos + 1..],
                // Corchete sin cerrar: se toma el texto sin el `[` inicial.
                None => {
                    rest = after;
                    break;
                }
            }
        }
        let trimmed = rest.trim();
        if !trimmed.is_empty() {
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_lrc_tags_removes_timestamps_and_metadata() {
        // `[...]` en todo el inicio de línea se considera tag (timestamps y
        // metadata como [ti:]); las líneas vacías se descartan.
        let raw = "[00:12.34]Hello\n[00:15.00]world\n[ti:algo]\n\n[00:20]bye";
        assert_eq!(strip_lrc_tags(raw), "Hello\nworld\nbye\n");
    }

    #[test]
    fn strip_lrc_tags_keeps_unclosed_bracket_text() {
        // Corchete sin cerrar: se quita solo el `[` inicial y el resto se
        // conserva (no es un tag válido).
        assert_eq!(strip_lrc_tags("[sin cerrar,\n"), "sin cerrar,\n");
    }

    #[test]
    fn strip_lrc_tags_empty_when_only_tags() {
        assert_eq!(strip_lrc_tags("[00:01.00]\n[00:02.00]\n"), "");
    }
}
