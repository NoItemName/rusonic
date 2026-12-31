//! Integration test del binario: lo spawn-ea, verifica GET /health y que la
//! salida no lleve credenciales.

use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// GET a mano: la respuesta completa, con los headers.
async fn get(addr: &str, uri: &str) -> std::io::Result<String> {
    let mut s = tokio::net::TcpStream::connect(addr).await?;
    let request = format!("GET {uri} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    s.write_all(request.as_bytes()).await?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[tokio::test]
async fn binary_serves_health_endpoint_and_logs_no_credentials() {
    // DB y música en un directorio propio: sin estas variables el binario
    // abriría la DB y la música reales del usuario.
    let dir = std::env::temp_dir().join(format!("rusonic-binary-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("music")).unwrap();

    // Puerto libre: reservarlo y soltarlo para que lo tome el binario.
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = probe.local_addr().unwrap().to_string();
    drop(probe);

    let log = std::fs::File::create(dir.join("log")).unwrap();
    let bin = env!("CARGO_BIN_EXE_rusonic-server");
    let mut child = tokio::process::Command::new(bin)
        .env("RUSONIC_LISTEN", &addr)
        .env("RUSONIC_DB", dir.join("rusonic.db"))
        .env("RUSONIC_MUSIC_DIR", dir.join("music"))
        .env("RUSONIC_ADMIN_PASSWORD", "Sup3rSecreta")
        .env("RUST_LOG", "trace")
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .expect("no se pudo spawn-eer el binario");

    // Esperar hasta que el servidor responda (o fallar a los 5s).
    let deadline = Instant::now() + Duration::from_secs(5);
    let body = loop {
        if Instant::now() > deadline {
            panic!("el servidor no respondió en 5s");
        }
        match get(&addr, "/health").await {
            Ok(b) => break b,
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    };

    assert!(body.starts_with("HTTP/1.1 200 OK"), "got: {body}");
    assert!(body.contains("\"status\":\"ok\""), "got: {body}");
    // Prueba de que usó la DB del test y no la del usuario.
    assert!(dir.join("rusonic.db").exists());

    let ping = "/rest/ping?u=admin&p=Sup3rSecreta&v=1.16.1&c=test";
    let body = get(&addr, ping).await.unwrap();
    assert!(body.contains(r#"status="ok""#), "got: {body}");

    // Cerrar limpiamente con SIGINT: run() hace graceful shutdown y el
    // proceso escribe su cobertura al salir (SIGKILL perdería el profraw).
    let pid = child.id().expect("pid disponible");
    let status = tokio::process::Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .await
        .expect("kill disponible");
    assert!(status.success());
    let _ = child.wait().await;

    let log = std::fs::read_to_string(dir.join("log")).unwrap();
    assert!(log.contains("usuario 'admin' creado"), "got: {log}");
    assert!(!log.contains("Sup3rSecreta"), "got: {log}");
    let _ = std::fs::remove_dir_all(&dir);
}
