//! Alcance de carpetas por usuario: el admin ve todas las raíces; cualquier
//! otro usuario solo las que tiene asignadas (default-closed).
//!
//! El scope viaja como texto con las rutas unidas por 0x1F (ver `db::scope`)
//! y `None` significa "todas" (admin sin filtro). Un scope vacío (`Some("")`)
//! no matchea ninguna pista.

use rusonic_core::{CoreError, User};

use crate::SubsonicState;

/// Scope de biblioteca del usuario: None para admin; si no, las raíces
/// asignadas (posiblemente vacío = no ve música).
pub(crate) async fn scope_for(
    state: &SubsonicState,
    user: &User,
) -> Result<Option<String>, CoreError> {
    if user.admin {
        return Ok(None);
    }
    let roots = state.db.user_folders(&user.username).await?;
    Ok(Some(rusonic_db::scope(&roots)))
}

/// Raíces visibles para el usuario (para getMusicFolders y resolver ids).
pub(crate) async fn visible_roots(
    state: &SubsonicState,
    user: &User,
) -> Result<Vec<String>, CoreError> {
    if user.admin {
        Ok(state
            .scanner
            .music_dirs()
            .iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect())
    } else {
        state.db.user_folders(&user.username).await
    }
}

/// ¿La raíz de una pista es accesible con este scope?
pub(crate) fn allowed(root: &str, scope: Option<&str>) -> bool {
    match scope {
        None => true,
        Some(scope) => !root.is_empty() && scope.split('\x1f').any(|r| r == root),
    }
}
