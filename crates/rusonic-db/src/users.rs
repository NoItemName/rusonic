//! Usuarios: alta, baja, contraseña, rol y clave para apps.
//!
//! Las reglas que tienen que valer aunque lleguen dos pedidos a la vez se
//! resuelven acá, en una sola sentencia o transacción. Los `InvalidInput`
//! llevan un mensaje para mostrar.

use rusonic_core::{CoreError, User};
use sqlx::Row;

use crate::Db;

/// Condición para sacar a un admin: que quede otro.
const NOT_LAST_ADMIN: &str = "(admin = 0 OR (SELECT COUNT(*) FROM users WHERE admin = 1) > 1)";

impl Db {
    /// Crea un usuario. `password` se almacena como hash bcrypt (nunca en
    /// claro ni hex reversible). Es `InvalidInput` si el nombre o la
    /// contraseña no son válidos o si el nombre ya existe, aunque difiera en
    /// mayúsculas.
    pub async fn create_user(
        &self,
        username: &str,
        password: &str,
        api_key: Option<&str>,
        admin: bool,
    ) -> Result<(), CoreError> {
        rusonic_core::validate_username(username)?;
        let password_hash = hash(password).await?;
        let mut tx = self.pool.begin().await.map_err(db_error("begin"))?;
        sqlx::query(
            "INSERT INTO users (username, password_hash, api_key, admin) VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(username)
        .bind(password_hash)
        .bind(api_key)
        .bind(i64::from(admin))
        .execute(&mut *tx)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref db) if db.is_unique_violation() => {
                CoreError::InvalidInput(format!("El usuario «{username}» ya existe."))
            }
            other => db_error("create_user")(other),
        })?;
        // Un pedido que ya estaba en curso cuando borraron a un usuario con
        // este nombre pudo dejar datos: el nuevo no los hereda.
        delete_data(&mut tx, username).await?;
        tx.commit().await.map_err(db_error("commit"))
    }

    /// Busca un usuario por nombre exacto. None si no existe.
    pub async fn get_user(&self, username: &str) -> Result<Option<User>, CoreError> {
        let row = sqlx::query(
            "SELECT username, password_hash, api_key, admin FROM users WHERE username = ?1",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error("get_user"))?;
        row.map(|r| user_row(&r)).transpose()
    }

    /// Cantidad de usuarios registrados.
    pub async fn user_count(&self) -> Result<u64, CoreError> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&self.pool)
            .await
            .map_err(db_error("user_count"))?;
        Ok(n.max(0) as u64)
    }

    /// Todos los usuarios, ordenados por username.
    pub async fn all_users(&self) -> Result<Vec<User>, CoreError> {
        let rows = sqlx::query(
            "SELECT username, password_hash, api_key, admin
             FROM users
             ORDER BY username",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_error("all_users"))?;
        rows.iter().map(user_row).collect()
    }

    /// Cambia la contraseña y devuelve el usuario con su hash nuevo, que
    /// siempre es distinto del anterior. No toca la clave para apps.
    pub async fn set_password(&self, username: &str, password: &str) -> Result<User, CoreError> {
        let password_hash = hash(password).await?;
        let row = sqlx::query(
            "UPDATE users SET password_hash = ?2 WHERE username = ?1
             RETURNING username, password_hash, api_key, admin",
        )
        .bind(username)
        .bind(password_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_error("set_password"))?;
        user_row(&row.ok_or_else(|| no_user(username))?)
    }

    /// Asigna la clave para apps, o la revoca con None. La anterior deja de
    /// servir en el acto.
    pub async fn set_api_key(&self, username: &str, key: Option<&str>) -> Result<(), CoreError> {
        let updated = sqlx::query("UPDATE users SET api_key = ?2 WHERE username = ?1")
            .bind(username)
            .bind(key)
            .execute(&self.pool)
            .await
            .map_err(db_error("set_api_key"))?
            .rows_affected();
        if updated == 0 {
            return Err(no_user(username));
        }
        Ok(())
    }

    /// Da o quita el rol de admin. Quitárselo al último es `InvalidInput`.
    pub async fn set_admin(&self, username: &str, admin: bool) -> Result<(), CoreError> {
        let updated = sqlx::query(&format!(
            "UPDATE users SET admin = ?2 WHERE username = ?1 AND (?2 = 1 OR {NOT_LAST_ADMIN})"
        ))
        .bind(username)
        .bind(i64::from(admin))
        .execute(&self.pool)
        .await
        .map_err(db_error("set_admin"))?
        .rows_affected();
        if updated == 0 {
            return Err(self.missing_or_last_admin(username).await?);
        }
        Ok(())
    }

    /// Borra un usuario con sus playlists, estrellas y ratings. Borrar al
    /// último admin es `InvalidInput`.
    pub async fn delete_user(&self, username: &str) -> Result<(), CoreError> {
        let mut tx = self.pool.begin().await.map_err(db_error("begin"))?;
        // Va primero: toma el lock de escritura antes de contar los admins.
        let deleted = sqlx::query(&format!(
            "DELETE FROM users WHERE username = ?1 AND {NOT_LAST_ADMIN}"
        ))
        .bind(username)
        .execute(&mut *tx)
        .await
        .map_err(db_error("delete_user"))?
        .rows_affected();
        if deleted == 0 {
            tx.rollback().await.map_err(db_error("rollback"))?;
            return Err(self.missing_or_last_admin(username).await?);
        }
        delete_data(&mut tx, username).await?;
        tx.commit().await.map_err(db_error("commit"))
    }

    /// Cuántas playlists son de `username` (se borran con él).
    pub async fn playlist_count(&self, username: &str) -> Result<u64, CoreError> {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playlist WHERE owner = ?1")
            .bind(username)
            .fetch_one(&self.pool)
            .await
            .map_err(db_error("playlist_count"))?;
        Ok(n.max(0) as u64)
    }

    /// Por qué no se pudo sacar a un admin.
    async fn missing_or_last_admin(&self, username: &str) -> Result<CoreError, CoreError> {
        Ok(match self.get_user(username).await? {
            None => no_user(username),
            Some(_) => CoreError::InvalidInput(format!(
                "«{username}» es el único administrador: antes nombrá a otro."
            )),
        })
    }
}

/// Borra lo que un usuario guardó: playlists, estrellas y ratings.
async fn delete_data(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    username: &str,
) -> Result<(), CoreError> {
    for sql in [
        "DELETE FROM playlist_song
         WHERE playlist_id IN (SELECT id FROM playlist WHERE owner = ?1)",
        "DELETE FROM playlist WHERE owner = ?1",
        "DELETE FROM user_star WHERE username = ?1",
        "DELETE FROM user_star_album WHERE username = ?1",
        "DELETE FROM user_star_artist WHERE username = ?1",
        "DELETE FROM user_rating WHERE username = ?1",
        "DELETE FROM user_folder_assignments WHERE username = ?1",
    ] {
        sqlx::query(sql)
            .bind(username)
            .execute(&mut **tx)
            .await
            .map_err(db_error("delete_data"))?;
    }
    Ok(())
}

/// Hashea fuera del runtime async: bcrypt tarda decenas de milisegundos.
async fn hash(password: &str) -> Result<String, CoreError> {
    let password = password.to_owned();
    tokio::task::spawn_blocking(move || rusonic_core::hash_password(&password))
        .await
        .map_err(|e| CoreError::Db(format!("hash: {e}")))?
}

fn no_user(username: &str) -> CoreError {
    CoreError::NotFound(format!("usuario {username}"))
}

fn db_error(what: &'static str) -> impl Fn(sqlx::Error) -> CoreError {
    move |e| CoreError::Db(format!("{what}: {e}"))
}

/// Convierte una fila sqlx de users en un User de dominio.
fn user_row(r: &sqlx::sqlite::SqliteRow) -> Result<User, CoreError> {
    let read = || {
        Ok(User {
            username: r.try_get("username")?,
            password_hash: r.try_get("password_hash")?,
            api_key: r.try_get("api_key")?,
            admin: r.try_get("admin")?,
        })
    };
    read().map_err(db_error("user_row"))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> Db {
        Db::open_in_memory().await.unwrap()
    }

    /// DB en disco, con varias conexiones: en memoria hay una sola y dos
    /// pedidos nunca coinciden.
    async fn db_on_disk(name: &str) -> (Db, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("rusonic-db-users-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (Db::open(&dir.join("t.db")).await.unwrap(), dir)
    }

    fn message(result: Result<(), CoreError>) -> String {
        match result.unwrap_err() {
            CoreError::InvalidInput(message) => message,
            other => panic!("se esperaba InvalidInput: {other}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_admins_leaving_at_once_never_leave_none() {
        let (db, dir) = db_on_disk("race").await;
        db.create_user("ana", "p", None, true).await.unwrap();
        db.create_user("bob", "p", None, true).await.unwrap();
        for round in 0..40 {
            let leave = |name: &'static str, delete: bool| {
                let db = db.clone();
                tokio::spawn(async move {
                    if delete {
                        db.delete_user(name).await
                    } else {
                        db.set_admin(name, false).await
                    }
                })
            };
            let (a, b) = tokio::join!(leave("ana", round % 2 == 0), leave("bob", round % 4 < 2));
            let (a, b) = (a.unwrap(), b.unwrap());
            assert!(a.is_ok() != b.is_ok(), "ronda {round}: {a:?} {b:?}");
            message(a.and(b));
            let users = db.all_users().await.unwrap();
            assert_eq!(users.iter().filter(|u| u.admin).count(), 1);
            // Restaurar a los dos sin pagar bcrypt en cada ronda.
            sqlx::query(
                "INSERT INTO users (username, password_hash, admin)
                 VALUES ('ana', '', 1), ('bob', '', 1)
                 ON CONFLICT (username) DO UPDATE SET admin = 1",
            )
            .execute(&db.pool)
            .await
            .unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_user_deletes_only_their_data() {
        let db = db().await;
        let song = ["/m/a.mp3".to_owned()];
        db.create_user("root", "p", None, true).await.unwrap();
        for name in ["ana", "bob"] {
            db.create_user(name, "p", None, false).await.unwrap();
            db.create_playlist("Una", name, &song).await.unwrap();
            db.create_playlist("Dos", name, &song).await.unwrap();
            db.set_starred(name, &song[0]).await.unwrap();
            db.set_rating(name, &song[0], Some(4)).await.unwrap();
            for sql in [
                "INSERT INTO user_star_album VALUES (?1, 'Queen', 'Jazz', 1)",
                "INSERT INTO user_star_artist VALUES (?1, 'Queen', 1)",
            ] {
                sqlx::query(sql).bind(name).execute(&db.pool).await.unwrap();
            }
        }
        assert_eq!(db.playlist_count("ana").await.unwrap(), 2);
        db.delete_user("ana").await.unwrap();
        assert!(db.get_user("ana").await.unwrap().is_none());

        db.create_user("ana", "otra", None, false).await.unwrap();
        for (name, kept) in [("ana", 0), ("bob", 2)] {
            assert_eq!(db.playlist_count(name).await.unwrap(), kept, "{name}");
            let any = kept as usize / 2;
            assert_eq!(db.starred_paths(name).await.unwrap().len(), any, "{name}");
            assert_eq!(db.ratings(name).await.unwrap().len(), any, "{name}");
            let stars = db.stars(name).await.unwrap();
            let album = stars.album(("Queen", "Jazz"));
            assert_eq!(album.is_some(), any == 1, "{name}");
            assert_eq!(stars.artist("Queen").is_some(), any == 1, "{name}");
        }
        // Las pistas tampoco quedan sueltas: SQLite reusa los ids.
        let songs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playlist_song")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(songs, 2);
    }

    #[tokio::test]
    async fn failed_delete_keeps_everything() {
        let db = db().await;
        db.create_user("root", "p", None, true).await.unwrap();
        db.create_user("ana", "p", None, false).await.unwrap();
        db.create_playlist("Una", "ana", &[]).await.unwrap();
        sqlx::query("DROP TABLE user_rating")
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(db.delete_user("ana").await.is_err());
        assert!(db.get_user("ana").await.unwrap().is_some());
        assert_eq!(db.playlist_count("ana").await.unwrap(), 1);
    }

    #[tokio::test]
    async fn queries_fail_when_tables_are_missing() {
        let db = db().await;
        for table in ["users", "playlist"] {
            sqlx::query(&format!("DROP TABLE {table}"))
                .execute(&db.pool)
                .await
                .unwrap();
        }
        assert!(db.create_user("u", "p", None, false).await.is_err());
        assert!(db.get_user("u").await.is_err());
        assert!(db.all_users().await.is_err());
        assert!(db.user_count().await.is_err());
        assert!(db.set_password("u", "p").await.is_err());
        assert!(db.set_api_key("u", None).await.is_err());
        assert!(db.set_admin("u", false).await.is_err());
        assert!(db.delete_user("u").await.is_err());
        assert!(db.playlist_count("u").await.is_err());
    }
}
