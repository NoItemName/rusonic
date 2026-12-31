//! Carpetas de música (raíces) y su asignación por usuario.
//!
//! `folders` se sincroniza al arrancar con las raíces configuradas; el id es
//! el hash FNV-1a 64-bit (hex16) de la ruta canónica, el mismo que usan la
//! API Subsonic y la UI web como `musicFolderId`.
//!
//! La asignación es default-closed para usuarios no admin: sin filas no ve
//! música. El rol admin no se filtra (se resuelve en las capas de API/UI).
//! Las asignaciones no tienen FK: si una carpeta desaparece del arranque,
//! la fila queda y vuelve a valer cuando la carpeta reaparece.

use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusonic_core::CoreError;
use sqlx::Row;

use crate::Db;

/// Una carpeta de música configurada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// Hash FNV-1a 64-bit de `path`, en hex de 16 dígitos.
    pub id: String,
    /// Nombre legible y único entre las carpetas configuradas.
    pub name: String,
    /// Ruta canónica de la raíz (la misma que `media_file.root`).
    pub path: String,
}

impl Db {
    /// Sincroniza `folders` con las raíces dadas: inserta/actualiza las
    /// presentes y borra las que ya no están configuradas. Las asignaciones
    /// de usuarios no se tocan.
    pub async fn sync_folders(&self, roots: &[String]) -> Result<(), CoreError> {
        let names = unique_names(roots);
        let mut tx = self.pool.begin().await.map_err(db_error("begin"))?;
        for (path, name) in roots.iter().zip(names) {
            let id = folder_id(path);
            sqlx::query(
                "INSERT INTO folders (id, name, path) VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name, path = excluded.path",
            )
            .bind(&id)
            .bind(&name)
            .bind(path)
            .execute(&mut *tx)
            .await
            .map_err(db_error("sync_folders"))?;
        }
        // Borrar las que ya no están configuradas (por path, que es único).
        let configured: Vec<String> = roots.to_vec();
        let existing: Vec<String> = sqlx::query_scalar("SELECT path FROM folders")
            .fetch_all(&mut *tx)
            .await
            .map_err(db_error("sync_folders"))?;
        for path in existing {
            if !configured.contains(&path) {
                sqlx::query("DELETE FROM folders WHERE path = ?1")
                    .bind(&path)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error("sync_folders"))?;
            }
        }
        tx.commit().await.map_err(db_error("commit"))
    }

    /// Todas las carpetas configuradas, ordenadas por nombre.
    pub async fn folders(&self) -> Result<Vec<Folder>, CoreError> {
        let rows = sqlx::query("SELECT id, name, path FROM folders ORDER BY name, path")
            .fetch_all(&self.pool)
            .await
            .map_err(db_error("folders"))?;
        rows.iter().map(folder_row).collect()
    }

    /// Reemplaza las carpetas asignadas a `username`. Los ids desconocidos
    /// son `InvalidInput`; un usuario inexistente es `NotFound`.
    pub async fn set_user_folders(
        &self,
        username: &str,
        folder_ids: &[String],
    ) -> Result<(), CoreError> {
        let mut tx = self.pool.begin().await.map_err(db_error("begin"))?;
        let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM users WHERE username = ?1")
            .bind(username)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error("set_user_folders"))?;
        if exists.is_none() {
            return Err(CoreError::NotFound(format!("usuario {username}")));
        }
        for id in folder_ids {
            let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM folders WHERE id = ?1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error("set_user_folders"))?;
            if known.is_none() {
                return Err(CoreError::InvalidInput(format!(
                    "Carpeta desconocida: {id}"
                )));
            }
        }
        sqlx::query("DELETE FROM user_folder_assignments WHERE username = ?1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .map_err(db_error("set_user_folders"))?;
        let now = now_ms();
        for id in folder_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO user_folder_assignments (username, folder_id, assigned_at)
                 VALUES (?1, ?2, ?3)",
            )
            .bind(username)
            .bind(id)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db_error("set_user_folders"))?;
        }
        tx.commit().await.map_err(db_error("commit"))
    }

    /// Ids de las carpetas asignadas a `username`, ordenados.
    pub async fn user_folder_ids(&self, username: &str) -> Result<Vec<String>, CoreError> {
        sqlx::query_scalar(
            "SELECT folder_id FROM user_folder_assignments
             WHERE username = ?1 ORDER BY folder_id",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error("user_folder_ids"))
    }

    /// Rutas canónicas de las carpetas asignadas a `username`. Es lo que se
    /// usa para filtrar la biblioteca; sin asignaciones devuelve vacío.
    pub async fn user_folders(&self, username: &str) -> Result<Vec<String>, CoreError> {
        sqlx::query_scalar(
            "SELECT f.path FROM user_folder_assignments a
             JOIN folders f ON f.id = a.folder_id
             WHERE a.username = ?1 ORDER BY f.path",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .map_err(db_error("user_folders"))
    }
}

/// Id estable de una carpeta: FNV-1a 64-bit de su ruta, en hex de 16 dígitos.
pub fn folder_id(path: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let h = path
        .bytes()
        .fold(OFFSET, |h, b| (h ^ u64::from(b)).wrapping_mul(PRIME));
    format!("{h:016x}")
}

/// Nombres legibles y únicos: el último componente y, si choca, los
/// anteriores que hagan falta (mismo criterio que la UI web).
fn unique_names(roots: &[String]) -> Vec<String> {
    roots
        .iter()
        .enumerate()
        .map(|(i, root)| {
            let parts: Vec<Component> = Path::new(root).components().collect();
            (0..parts.len())
                .rev()
                .map(|from| parts[from..].iter().collect::<PathBuf>())
                .find(|suffix| {
                    !roots
                        .iter()
                        .enumerate()
                        .any(|(j, other)| j != i && Path::new(other).ends_with(suffix))
                })
                .map_or_else(|| root.clone(), |suffix| suffix.display().to_string())
        })
        .collect()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn db_error(what: &'static str) -> impl Fn(sqlx::Error) -> CoreError {
    move |e| CoreError::Db(format!("{what}: {e}"))
}

fn folder_row(r: &sqlx::sqlite::SqliteRow) -> Result<Folder, CoreError> {
    let read = || {
        Ok(Folder {
            id: r.try_get("id")?,
            name: r.try_get("name")?,
            path: r.try_get("path")?,
        })
    };
    read().map_err(db_error("folder_row"))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> Db {
        Db::open_in_memory().await.unwrap()
    }

    #[tokio::test]
    async fn unique_names_disambiguate() {
        assert_eq!(
            unique_names(&["/srv/Music".into(), "/home/ana/Pop".into()]),
            ["Music", "Pop"]
        );
        assert_eq!(
            unique_names(&[
                "/home/ana/Music".into(),
                "/home/beto/Music".into(),
                "/srv/Vivo".into()
            ]),
            ["ana/Music", "beto/Music", "Vivo"]
        );
        assert_eq!(
            unique_names(&["/Music".into(), "/disco/Music".into()]),
            ["/Music", "disco/Music"]
        );
    }

    #[tokio::test]
    async fn queries_fail_when_tables_are_missing() {
        let db = db().await;
        db.create_user("ana", "p", None, false).await.unwrap();
        for table in ["folders", "user_folder_assignments"] {
            sqlx::query(&format!("DROP TABLE {table}"))
                .execute(&db.pool)
                .await
                .unwrap();
        }
        assert!(db.sync_folders(&[]).await.is_err());
        assert!(db.folders().await.is_err());
        assert!(db.user_folder_ids("ana").await.is_err());
        assert!(db.user_folders("ana").await.is_err());
        assert!(db.set_user_folders("ana", &[]).await.is_err());
    }
}
