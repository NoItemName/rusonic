//! Helpers de ids y params del browse: parsing de query, ids de carpeta y
//! directorio, y nombres de rutas.

use std::path::Path;

use rusonic_core::{CoreError, User};

use crate::access::{scope_for, visible_roots};
use crate::SubsonicState;

/// Carpeta de música pedida con `musicFolderId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Folder {
    /// Sin parámetro: todas las raíces.
    All,
    /// Raíz canónica de la carpeta pedida.
    One(String),
    /// Id que no corresponde a ninguna carpeta: resultados vacíos (como el
    /// reference).
    Unknown,
}

/// Query params crudos como pares (k, v).
pub(crate) fn params(query: Option<&str>) -> Vec<(String, String)> {
    query
        .map(|q| {
            form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// Id estable de una carpeta de música: FNV-1a 64 de su ruta canónica, en hex.
pub(crate) fn folder_id(root: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let h = root
        .bytes()
        .fold(OFFSET, |h, b| (h ^ u64::from(b)).wrapping_mul(PRIME));
    format!("{h:016x}")
}

/// Id de directorio: la carpeta sola para su raíz, `carpeta:rel` si no.
pub(crate) fn dir_id(folder: &str, rel: &str) -> String {
    if rel.is_empty() {
        folder.to_string()
    } else {
        format!("{folder}:{rel}")
    }
}

/// Ruta relativa de `path` bajo `root` (sin '/' inicial). None si la fila no
/// tiene raíz (filas anteriores a la migración 0007) o no está bajo ella.
pub(crate) fn rel_path<'a>(root: &str, path: &'a str) -> Option<&'a str> {
    if root.is_empty() {
        return None;
    }
    path.strip_prefix(root)?.strip_prefix('/')
}

/// Directorio padre de una ruta relativa ("" si está en la raíz).
pub(crate) fn parent_rel(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Último componente de una ruta relativa.
pub(crate) fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Nombre visible de una raíz: su último componente.
pub(crate) fn folder_name(root: &str) -> String {
    Path::new(root)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_string())
}

/// Prefijo de ruta de todo lo que hay bajo un directorio.
pub(crate) fn dir_prefix(root: &str, rel: &str) -> String {
    if rel.is_empty() {
        format!("{root}/")
    } else {
        format!("{root}/{rel}/")
    }
}

/// Nombre visible de un directorio.
pub(crate) fn dir_name(root: &str, rel: &str) -> String {
    if rel.is_empty() {
        folder_name(root)
    } else {
        name_of(rel).to_string()
    }
}

/// Resuelve `musicFolderId` (si viene) a una raíz visible para el usuario.
pub(crate) async fn folder_filter(
    state: &SubsonicState,
    user: &User,
    params: &[(String, String)],
) -> Result<Folder, CoreError> {
    match param(params, "musicFolderId") {
        None | Some("") => Ok(Folder::All),
        Some(id) => Ok(visible_roots(state, user)
            .await?
            .into_iter()
            .find(|r| folder_id(r) == id)
            .map_or(Folder::Unknown, Folder::One)),
    }
}

/// Scope SQL para una carpeta pedida (ver `crate::access`).
pub(crate) async fn folder_scope(
    state: &SubsonicState,
    user: &User,
    folder: &Folder,
) -> Result<Option<String>, CoreError> {
    match folder {
        Folder::All => scope_for(state, user).await,
        Folder::One(root) => Ok(Some(root.clone())),
        Folder::Unknown => Ok(Some(String::new())),
    }
}

/// Raíz y ruta relativa de un id de directorio visible para el usuario. None
/// si la carpeta del id no es una raíz visible (así también se distingue de
/// un nombre de artista).
pub(crate) async fn resolve_dir(
    state: &SubsonicState,
    user: &User,
    id: &str,
) -> Result<Option<(String, String)>, CoreError> {
    let (folder, rel) = id.split_once(':').unwrap_or((id, ""));
    let root = visible_roots(state, user)
        .await?
        .into_iter()
        .find(|r| folder_id(r) == folder);
    Ok(root.map(|root| (root, rel.to_string())))
}

/// Valor de un tag: vacío es lo mismo que ausente.
pub(crate) fn tag_value(tag: &Option<String>) -> Option<&str> {
    tag.as_deref().filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_parse_key_value_pairs() {
        let p = params(Some("query=hello world&count=5"));
        assert_eq!(param(&p, "query"), Some("hello world"));
        assert_eq!(param(&p, "count"), Some("5"));
        assert_eq!(param(&p, "missing"), None);
        assert!(params(None).is_empty());
    }

    #[test]
    fn params_decode_percent_encoded_hash_in_ids() {
        // Pista virtual de un cue: el id termina en `#NN`. Un `#` crudo en
        // la query lo corta el parser del cliente; el id debe viajar como
        // `%23` y decodearse aquí (form_urlencoded lo hace).
        let p = params(Some("id=/m/A/album.flac%2302&format=flac"));
        assert_eq!(param(&p, "id"), Some("/m/A/album.flac#02"));
        assert_eq!(param(&p, "format"), Some("flac"));
        // Sin encodear: axum entrega la query cruda y form_urlencoded
        // también la preserva (el `#` solo lo corta el parser de la URI
        // del CLIENTE, no el nuestro).
        let p = params(Some("id=/m/A/album.flac#02"));
        assert_eq!(param(&p, "id"), Some("/m/A/album.flac#02"));
    }

    #[test]
    fn folder_id_is_stable_hex_and_distinct_per_root() {
        let a = folder_id("/var/music");
        assert_eq!(a, folder_id("/var/music"));
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, folder_id("/var/users/gaby"));
        // Valor fijo: si cambia, los clientes pierden sus carpetas guardadas.
        assert_eq!(folder_id(""), "cbf29ce484222325");
    }

    #[test]
    fn dir_id_is_folder_for_root_and_folder_colon_rel_otherwise() {
        assert_eq!(dir_id("abc", ""), "abc");
        assert_eq!(dir_id("abc", "Queen/Jazz"), "abc:Queen/Jazz");
    }

    #[test]
    fn rel_path_and_parent_and_name() {
        assert_eq!(
            rel_path("/m", "/m/Queen/Jazz/01.mp3"),
            Some("Queen/Jazz/01.mp3")
        );
        assert_eq!(rel_path("/m", "/otra/01.mp3"), None);
        assert_eq!(rel_path("", "/m/x.mp3"), None);
        assert_eq!(parent_rel("Queen/Jazz/01.mp3"), "Queen/Jazz");
        assert_eq!(parent_rel("01.mp3"), "");
        assert_eq!(name_of("Queen/Jazz"), "Jazz");
        assert_eq!(name_of("Jazz"), "Jazz");
        assert_eq!(folder_name("/var/music/"), "music");
        assert_eq!(folder_name("/"), "/");
    }
}
