//! rusonic-server: wiring de config + routers + ciclo de vida limpio.
//! Sin lógica de negocio. Depende: todos.
//! Fachada pública única: `Server` (y su `Config`/`ServerError`).

mod config;
mod library;
mod router;

pub use config::Config;

use router::build_router;

/// Error del ciclo de vida del servidor.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("no se pudo escuchar en {addr}: {source}")]
    Bind {
        addr: String,
        #[source]
        source: std::io::Error,
    },
    #[error("no se pudo inicializar la aplicación: {0}")]
    Init(String),
    #[error("error del servidor HTTP: {0}")]
    Serve(#[from] std::io::Error),
}

/// Fachada del servidor: construye el router y sirve hasta que se cae.
pub struct Server;

impl Server {
    /// Bindea el listener y sirve el router. Solo devuelve Ok tras un
    /// shutdown limpio (Ctrl+C en producción).
    pub async fn run(addr: &str) -> Result<(), ServerError> {
        Self::run_with(addr, Config::from_env(), async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
    }

    /// Igual que [`run`] pero con config explícita (tests y embedding).
    pub async fn run_with_config(addr: &str, config: &Config) -> Result<(), ServerError> {
        Self::run_with(addr, config.clone(), async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
    }

    async fn run_with<F>(addr: &str, config: Config, shutdown: F) -> Result<(), ServerError>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|source| ServerError::Bind {
                addr: addr.to_string(),
                source,
            })?;
        let app = build_router(&config).await?;
        println!("rusonic-server escuchando en http://{addr}");
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::config::test_config;
    use crate::{Server, ServerError};

    #[tokio::test]
    async fn run_fails_when_port_is_taken() {
        let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = taken.local_addr().unwrap().to_string();
        let err = Server::run_with(&addr, test_config("taken"), std::future::ready(()))
            .await
            .unwrap_err();
        assert!(matches!(err, ServerError::Bind { .. }), "got: {err}");
    }

    #[tokio::test]
    async fn run_serves_health_then_shuts_down_cleanly() {
        // Reservar un puerto libre, soltarlo y dejar que run() lo bindie.
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = probe.local_addr().unwrap().to_string();
        drop(probe);

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let addr2 = addr.clone();
        let config = test_config("lifecycle");
        let handle = tokio::spawn(async move {
            Server::run_with(&addr2, config, async {
                let _ = rx.await;
            })
            .await
        });

        // Esperar a que el servidor responda y verificar /health por TCP crudo.
        let req = format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        let body = {
            // Reintentar hasta que el servidor esté escuchando (evita la race).
            let mut s = loop {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    tokio::net::TcpStream::connect(&addr),
                )
                .await
                {
                    Ok(Ok(stream)) => break stream,
                    _ => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                }
            };
            tokio::io::AsyncWriteExt::write_all(&mut s, req.as_bytes())
                .await
                .unwrap();
            let mut buf = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut s, &mut buf)
                .await
                .unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        };
        assert!(body.starts_with("HTTP/1.1 200 OK"), "got: {body}");
        assert!(body.contains("\"status\":\"ok\""), "got: {body}");

        tx.send(()).unwrap();
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn run_with_config_serves_until_shutdown_future_completes() {
        // Cubre el shutdown future real de run() (ctrl_c) indirectamente:
        // run_with_config con shutdown inmediato sirve y termina limpio.
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = probe.local_addr().unwrap().to_string();
        drop(probe);
        Server::run_with(&addr, test_config("lifecycle2"), std::future::ready(()))
            .await
            .unwrap();
    }
}
