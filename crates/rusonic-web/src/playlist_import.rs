//! Import de playlists .m3u/.m3u8 desde la web UI.
//!
//! La API Subsonic no trae import por archivo, así que esto vive sólo en la
//! UI: un formulario con un file input, y el handler lo parsea con
//! [`crate::m3u`], resuelve cada path contra la biblioteca (respetando el
//! scope de carpetas del usuario) y crea la playlist con las pistas
//! encontradas, en orden. Las que no existen se listan como omitidas.
//!
//! Decisiones:
//! - Límite de upload de [`MAX_UPLOAD`] bytes (1 MB): cualquier m3u real se
//!   queda muy por debajo; se cortan los reads para no comer memoria.
//! - UTF-8 inválido: se recupera por línea (`from_utf8_lossy`, ver `m3u.rs`);
//!   un path mal recuperado simplemente no resuelve y se lista como omitido.
//! - Nombre duplicado: se agrega el sufijo " (2)", " (3)"… hasta el primero
//!   libre (lo más simple; se muestra en la respuesta).
//! - Paths relativos: se unen con cada raíz visible del usuario y se toma la
//!   primera que exista en la biblioteca.
//! - Con 0 pistas válidas no se crea playlist vacía: se responde 422.

use axum::extract::multipart::{Field, Multipart};
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusonic_core::{CoreError, User};

use crate::handlers::{internal, page};
use crate::pages::{ImportDone, PlaylistImportPage};
use crate::views::render;
use crate::WebState;

/// Tamaño máximo aceptado del archivo subido (1 MB).
const MAX_UPLOAD: usize = 1024 * 1024;

/// `GET /playlists/import`: formulario de subida.
pub(crate) async fn import_form(Extension(user): Extension<User>) -> Response {
    render(PlaylistImportPage {
        page: page(&user, "Importar playlist"),
        error: None,
        done: None,
    })
}

/// `POST /playlists/import`: procesa el multipart con el archivo .m3u.
pub(crate) async fn import(
    State(state): State<WebState>,
    Extension(user): Extension<User>,
    mut multipart: Multipart,
) -> Response {
    let error_page = |error: &str| PlaylistImportPage {
        page: page(&user, "Importar playlist"),
        error: Some(error.to_owned()),
        done: None,
    };

    let mut file: Option<(String, Vec<u8>)> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(_) => {
                let html = error_page("No se pudo leer el archivo subido.");
                return (StatusCode::UNPROCESSABLE_ENTITY, render(html)).into_response();
            }
        };
        let is_file = field.name() == Some("file") && field.file_name().is_some();
        if !is_file {
            continue;
        }
        let name = field.file_name().unwrap_or_default().to_owned();
        match read_limited(field).await {
            Ok(data) => {
                file = Some((name, data));
                break;
            }
            Err(res) => return res,
        }
    }
    let Some((filename, data)) = file else {
        let html = error_page("Elegí un archivo .m3u o .m3u8.");
        return (StatusCode::UNPROCESSABLE_ENTITY, render(html)).into_response();
    };

    let paths = crate::m3u::parse_m3u(&data);
    if paths.is_empty() {
        let html = error_page("El archivo no contiene ninguna pista.");
        return (StatusCode::UNPROCESSABLE_ENTITY, render(html)).into_response();
    }

    // Resolver cada path contra la biblioteca, en orden, con scope del usuario.
    let mut found: Vec<String> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for path in &paths {
        match resolve(&state, &user, path).await {
            Ok(Some(resolved)) => found.push(resolved),
            Ok(None) => missing.push((*path).to_owned()),
            Err(_) => return internal(),
        }
    }
    if found.is_empty() {
        let html = error_page(&format!(
            "Ninguna de las {} pistas del archivo está en tu biblioteca.",
            paths.len()
        ));
        return (StatusCode::UNPROCESSABLE_ENTITY, render(html)).into_response();
    }

    let base = crate::m3u::suggest_name(&filename);
    let name = match unique_name(&state, &user, &base).await {
        Ok(name) => name,
        Err(_) => return internal(),
    };
    if state
        .db
        .create_playlist(&name, &user.username, &found)
        .await
        .is_err()
    {
        return internal();
    }

    render(PlaylistImportPage {
        page: page(&user, "Importar playlist"),
        error: None,
        done: Some(ImportDone {
            name,
            found: found.len(),
            total: paths.len(),
            missing,
        }),
    })
}

/// Lee el campo hasta [`MAX_UPLOAD`] bytes; si pasa, 413.
async fn read_limited(mut field: Field<'_>) -> Result<Vec<u8>, Response> {
    let mut data = Vec::new();
    loop {
        let chunk = match field.chunk().await {
            Ok(chunk) => chunk,
            Err(_) => {
                let body = "No se pudo leer el archivo subido.";
                return Err((StatusCode::UNPROCESSABLE_ENTITY, body).into_response());
            }
        };
        let Some(chunk) = chunk else { break };
        data.extend_from_slice(&chunk);
        if data.len() > MAX_UPLOAD {
            let body = format!("El archivo supera el límite de {} KB.", MAX_UPLOAD / 1024);
            return Err((StatusCode::PAYLOAD_TOO_LARGE, body).into_response());
        }
    }
    Ok(data)
}

/// El path resuelto y visible para el usuario, o None si no existe/está fuera
/// de sus carpetas. Los paths absolutos se prueban tal cual; los relativos,
/// unidos con cada raíz visible hasta encontrar uno.
async fn resolve(state: &WebState, user: &User, path: &str) -> Result<Option<String>, CoreError> {
    let candidate = |p: String| async move {
        match crate::access::song_for(state, user, &p).await {
            Ok(Some(_)) => Ok(Some(p)),
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        }
    };
    if path.starts_with('/') {
        return candidate(path.to_owned()).await;
    }
    for root in crate::access::visible_roots(state, user).await? {
        let joined = format!("{root}/{}", path.trim_start_matches('/'));
        if let Some(resolved) = candidate(joined).await? {
            return Ok(Some(resolved));
        }
    }
    Ok(None)
}

/// Nombre de playlist libre para este usuario: `base`, o `base (2)`,
/// `base (3)`… hasta el primero que no use.
async fn unique_name(state: &WebState, user: &User, base: &str) -> Result<String, CoreError> {
    let taken: Vec<String> = state
        .db
        .playlists_of(&user.username)
        .await?
        .into_iter()
        .map(|p| p.name)
        .collect();
    if !taken.contains(&base.to_owned()) {
        return Ok(base.to_owned());
    }
    let mut n = 2;
    loop {
        let name = format!("{base} ({n})");
        if !taken.contains(&name) {
            return Ok(name);
        }
        n += 1;
    }
}
