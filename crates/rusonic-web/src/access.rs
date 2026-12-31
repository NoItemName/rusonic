//! Alcance de carpetas por usuario en la UI web: el admin ve todas las
//! raíces; un usuario común solo las asignadas (default-closed).
//!
//! Mismo convenio que la API Subsonic: `None` = todas, `Some(scope)` con las
//! rutas unidas por 0x1F, y un scope vacío no matchea ninguna pista.

use rusonic_core::{CoreError, MediaFile, User};

use crate::WebState;

/// Scope de biblioteca del usuario.
pub(crate) async fn scope_for(state: &WebState, user: &User) -> Result<Option<String>, CoreError> {
    if user.admin {
        return Ok(None);
    }
    let roots = state.db.user_folders(&user.username).await?;
    Ok(Some(rusonic_db::scope(&roots)))
}

/// Raíces visibles para el usuario (para el filtro de carpetas).
pub(crate) async fn visible_roots(state: &WebState, user: &User) -> Result<Vec<String>, CoreError> {
    if user.admin {
        Ok(state.library.folders())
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

/// Pista visible para el usuario por path; None si no existe o está fuera de
/// sus carpetas.
pub(crate) async fn song_for(
    state: &WebState,
    user: &User,
    path: &str,
) -> Result<Option<MediaFile>, CoreError> {
    let scope = scope_for(state, user).await?;
    let Some(song) = state.db.song_by_path(path).await? else {
        return Ok(None);
    };
    Ok(allowed(&song.root, scope.as_deref()).then_some(song))
}
