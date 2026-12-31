use rusonic_core::{CoreError, ScanStatus};
use sqlx::Row;

use crate::Db;

impl Db {
    /// Devuelve el estado del último escaneo (fila única id=1).
    pub async fn scan_status(&self) -> Result<ScanStatus, CoreError> {
        let row = sqlx::query(
            "SELECT running, files, errors, message, started_at, finished_at
             FROM scan_status WHERE id = 1",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("scan_status: {e}")))?;
        Ok(ScanStatus {
            running: row.try_get::<i64, _>("running").unwrap_or_default() != 0,
            files: row.try_get::<i64, _>("files").unwrap_or_default().max(0) as u64,
            errors: row.try_get::<i64, _>("errors").unwrap_or_default().max(0) as u64,
            message: row.try_get("message").unwrap_or(None),
            started_at: row.try_get("started_at").unwrap_or(None),
            finished_at: row.try_get("finished_at").unwrap_or(None),
        })
    }

    /// Toma el turno de escaneo (running=1, contadores a 0). Es atómico:
    /// devuelve false, sin tocar nada, si ya hay un escaneo en curso.
    pub async fn scan_start(&self) -> Result<bool, CoreError> {
        let result = sqlx::query(
            "UPDATE scan_status
             SET running = 1, files = 0, errors = 0, message = NULL,
                 started_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
                 finished_at = NULL
             WHERE id = 1 AND running = 0",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("scan_start: {e}")))?;
        Ok(result.rows_affected() == 1)
    }

    /// Libera el turno que dejó tomado un proceso muerto en pleno escaneo.
    /// Solo es válido al arrancar, antes de aceptar escaneos nuevos.
    pub async fn scan_clear_interrupted(&self) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE scan_status
             SET running = 0,
                 message = 'escaneo interrumpido: el servidor se cerró antes de terminar',
                 finished_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
             WHERE id = 1 AND running = 1",
        )
        .execute(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("scan_clear_interrupted: {e}")))?;
        Ok(())
    }

    /// Incrementa contadores del escaneo en curso (lotes de N archivos).
    pub async fn scan_progress(&self, files: u64, errors: u64) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE scan_status
             SET files = files + ?1, errors = errors + ?2
             WHERE id = 1",
        )
        .bind(files as i64)
        .bind(errors as i64)
        .execute(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("scan_progress: {e}")))?;
        Ok(())
    }

    /// Marca el fin del escaneo. `message`: aviso o error para el usuario.
    pub async fn scan_finish(&self, message: Option<String>) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE scan_status
             SET running = 0, message = ?1,
                 finished_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
             WHERE id = 1",
        )
        .bind(message)
        .execute(&self.pool)
        .await
        .map_err(|e| CoreError::Db(format!("scan_finish: {e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::Db;

    async fn db() -> Db {
        Db::open_in_memory().await.unwrap()
    }

    #[tokio::test]
    async fn scan_queries_fail_when_table_missing() {
        let database = db().await;
        sqlx::query("DROP TABLE scan_status")
            .execute(&database.pool)
            .await
            .unwrap();
        assert!(database.scan_status().await.is_err());
        assert!(database.scan_start().await.is_err());
        assert!(database.scan_clear_interrupted().await.is_err());
        assert!(database.scan_progress(1, 0).await.is_err());
        assert!(database.scan_finish(None).await.is_err());
    }
}
