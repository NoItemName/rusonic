//! Armado del router HTTP: health + subsonic + web.

use std::sync::Arc;

use axum::routing::get;
use axum::Router;

use crate::config::Config;
use crate::library::ServerLibrary;
use crate::ServerError;

/// Respuesta de salud expuesta en GET /health.
#[derive(serde::Serialize, Debug)]
struct Health {
    status: &'static str,
    version: &'static str,
}

async fn health() -> axum::Json<Health> {
    axum::Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

/// Construye el router completo a partir de la config.
pub(crate) async fn build_router(config: &Config) -> Result<Router, ServerError> {
    if let Some(parent) = config.db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            ServerError::Init(format!("no se pudo crear {}: {e}", parent.display()))
        })?;
    }
    let db = rusonic_db::Db::open(&config.db_path)
        .await
        .map_err(|e| ServerError::Init(e.to_string()))?;

    // Un escaneo "en curso" al arrancar es de un proceso que murió: si
    // no se libera, no se vuelve a escanear nunca.
    db.scan_clear_interrupted()
        .await
        .map_err(|e| ServerError::Init(e.to_string()))?;

    // Usuario admin por defecto si no hay usuarios (igual que el
    // reference: admin/admin, el cliente debe cambiarlo). La contraseña
    // se toma de RUSONIC_ADMIN_PASSWORD (default `admin`).
    if db
        .user_count()
        .await
        .map_err(|e| ServerError::Init(e.to_string()))?
        == 0
    {
        db.create_user("admin", &config.admin_password, None, true)
            .await
            .map_err(|e| ServerError::Init(e.to_string()))?;
        // Sin la contraseña: los logs se guardan y se comparten.
        eprintln!(
            "rusonic-server: usuario 'admin' creado con la contraseña de \
             RUSONIC_ADMIN_PASSWORD, o la de fábrica si no está definida; \
             cambiala desde Ajustes."
        );
    }

    let scanner = rusonic_scanner::Scanner::new(&db, &config.music_dirs)
        .map_err(|e| ServerError::Init(e.to_string()))?;
    let roots: Vec<String> = scanner
        .music_dirs()
        .iter()
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect();
    db.sync_folders(&roots)
        .await
        .map_err(|e| ServerError::Init(e.to_string()))?;

    // ffmpeg no disponible: se degrada a solo entrega original.
    let transcoder = rusonic_transcode::Transcoder::new()
        .with_cache(config.db_path.with_file_name("transcodes"));

    let lrclib = if config.lrclib_enabled {
        rusonic_subsonic::LrclibClient::new()
    } else {
        rusonic_subsonic::LrclibClient::disabled()
    };
    let subsonic = rusonic_subsonic::router(rusonic_subsonic::SubsonicState {
        db: db.clone(),
        transcoder: transcoder.clone(),
        scanner: scanner.clone(),
        lrclib: Arc::new(lrclib),
    });
    let library = ServerLibrary {
        scanner,
        transcoder,
    };
    let web = rusonic_web::router(rusonic_web::WebState::new(db).with_library(Arc::new(library)));

    // Si se agrega un log de pedidos, que registre solo el path: la API
    // Subsonic lleva las credenciales en la query. El TraceLayer de
    // tower-http registra la URI completa.
    Ok(Router::new()
        .route("/health", get(health))
        .merge(subsonic)
        .merge(web))
}

#[cfg(test)]
mod tests {
    use super::build_router;
    use crate::config::test_config;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_returns_ok_json() {
        let app = build_router(&test_config("health")).await.unwrap();
        let req = Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["status"], "ok");
        assert_eq!(parsed["version"], env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn subsonic_ping_is_mounted() {
        let app = build_router(&test_config("ping")).await.unwrap();
        // Sin v/c: falta parámetro (10), se chequea antes que credenciales.
        let req = Request::builder()
            .uri("/rest/ping")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains(r#"code="10""#), "got: {text}");

        // Con credenciales inválidas: 40.
        let req = Request::builder()
            .uri("/rest/ping?u=admin&p=mal&v=1.16.1&c=test")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains(r#"code="40""#), "got: {text}");

        // Con credenciales del admin default (admin/admin): XML ok.
        let req = Request::builder()
            .uri("/rest/ping?u=admin&p=admin&v=1.16.1&c=test")
            .body(Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(
            text.contains(r#"status="ok""#) && text.contains(r#"<subsonic-response"#),
            "got: {text}"
        );
    }

    #[tokio::test]
    async fn scan_endpoints_are_mounted() {
        let app = build_router(&test_config("scan")).await.unwrap();
        for uri in ["/rest/getScanStatus", "/rest/startScan"] {
            let req = Request::builder()
                .uri(format!("{uri}?u=admin&p=admin&v=1.16.1&c=test"))
                .body(Body::empty())
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK, "{uri}");
        }
    }

    #[tokio::test]
    async fn web_scan_button_runs_the_scanner() {
        let mut config = test_config("webscan");
        let empty = config.db_path.with_file_name("vacia");
        std::fs::create_dir(&empty).unwrap();
        config.music_dirs.push(empty);
        std::fs::write(config.music_dirs[0].join("t.mp3"), b"x").unwrap();
        let app = build_router(&config).await.unwrap();
        let post = |uri: &str, cookie: &str, body: &'static str| {
            let req = Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", cookie)
                .body(Body::from(body))
                .unwrap();
            app.clone().oneshot(req)
        };
        let login = post("/login", "", "username=admin&password=admin")
            .await
            .unwrap();
        let cookie = login.headers()["set-cookie"].to_str().unwrap();
        let res = post("/settings/scan", cookie, "").await.unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);

        // Corre en background: esperar a que termine.
        let db = rusonic_db::Db::open(&config.db_path).await.unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while db.scan_status().await.unwrap().finished_at.is_none() {
            assert!(std::time::Instant::now() < deadline, "no terminó en 10s");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(db.media_file_count().await.unwrap(), 1);

        // La portada de la web también llega hasta el scanner.
        std::fs::write(config.music_dirs[0].join("cover.jpg"), b"\xff\xd8\xff").unwrap();
        let track = db.all_media_paths().await.unwrap().remove(0);
        let get = |uri: String| {
            let req = Request::get(uri)
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap();
            app.clone().oneshot(req)
        };
        let res = get(format!("/cover?path={track}")).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "image/jpeg");

        // El filtro por carpeta usa la misma raíz que guardó el escaneo.
        let page = |uri: String| async {
            let res = get(uri).await.unwrap();
            let body = axum::body::to_bytes(res.into_body(), usize::MAX);
            String::from_utf8(body.await.unwrap().to_vec()).unwrap()
        };
        let artists = page("/artists".into()).await;
        for (folder, found) in [("music", true), ("vacia", false)] {
            let (before, _) = artists.split_once(&format!(">{folder}</a>")).unwrap();
            let (_, href) = before.rsplit_once("href=\"").unwrap();
            let filtered = page(href.trim_end_matches('"').into()).await;
            assert_eq!(filtered.contains(">Desconocido</a>"), found, "{folder}");
        }
    }

    #[tokio::test]
    async fn web_saver_quality_converts_or_falls_back_to_the_original() {
        let config = test_config("saver");
        let app = build_router(&config).await.unwrap();
        let db = rusonic_db::Db::open(&config.db_path).await.unwrap();
        // WAV mono de 8 bits y 8 kHz: un segundo de silencio.
        let mut wav = b"RIFF\x64\x1f\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend_from_slice(b"\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x40\x1f\0\0");
        wav.extend_from_slice(&[0x80; 8000]);
        // Sin duración cuenta como pesada; la corta de verdad es liviana.
        let songs = [
            ("pesada.wav", wav.as_slice(), None, "audio/ogg"),
            ("rota.wav", b"no es audio", None, "audio/wav"),
            ("liviana.wav", wav.as_slice(), Some(1000), "audio/wav"),
        ];
        for (name, content, duration_ms, _) in songs {
            let path = config.music_dirs[0].join(name);
            std::fs::write(&path, content).unwrap();
            db.upsert_media_file(&rusonic_core::MediaFile {
                path: path.to_string_lossy().into_owned(),
                title: name.into(),
                artist: None,
                album: None,
                album_artist: None,
                track: None,
                disc: None,
                year: None,
                genre: None,
                duration_ms,
                size: content.len() as u64,
                mtime: 0,
                format: "wav".into(),
                root: String::new(),
                physical_path: None,
                start_ms: None,
            })
            .await
            .unwrap();
        }
        let login = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("username=admin&password=admin"))
            .unwrap();
        let login = app.clone().oneshot(login).await.unwrap();
        let cookie = login.headers()["set-cookie"].to_str().unwrap();
        let ffmpeg = rusonic_transcode::Transcoder::new().available();
        for (name, _, _, mime) in songs {
            let path = config.music_dirs[0].join(name);
            let req = Request::get(format!("/stream?quality=saver&path={}", path.display()))
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK, "{name}");
            let mime = if ffmpeg { mime } else { "audio/wav" };
            assert_eq!(res.headers()["content-type"], mime, "{name}");
        }
    }

    #[tokio::test]
    async fn startup_clears_a_scan_left_running() {
        // El proceso anterior murió escaneando: el flag quedó en la DB.
        let config = test_config("orphan");
        let db = rusonic_db::Db::open(&config.db_path).await.unwrap();
        db.scan_start().await.unwrap();

        let _app = build_router(&config).await.unwrap();
        let status = db.scan_status().await.unwrap();
        assert!(!status.running, "got: {status:?}");
        assert!(status.message.unwrap().contains("interrumpido"));
    }

    #[tokio::test]
    async fn web_root_redirects_to_login() {
        let app = build_router(&test_config("web")).await.unwrap();
        let req = Request::builder().uri("/").body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        // Sin sesión, la UI web redirige a /login (middleware require_auth).
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/login");
    }

    #[tokio::test]
    async fn unknown_path_is_redirected_to_login() {
        let app = build_router(&test_config("404")).await.unwrap();
        let req = Request::builder().uri("/nope").body(Body::empty()).unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        // El middleware de sesión envuelve todo el router web: rutas
        // desconocidas sin sesión también redirigen a /login.
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()["location"], "/login");
    }

    #[tokio::test]
    async fn init_fails_when_music_dir_missing() {
        let dir = std::env::temp_dir().join(format!("rusonic-server-nodir-{}", std::process::id()));
        let config = crate::config::Config {
            db_path: dir.join("rusonic.db"),
            music_dirs: vec![dir.join("no-existe")],
            admin_password: "admin".into(),
            lrclib_enabled: false,
        };
        let err = build_router(&config).await.unwrap_err();
        assert!(matches!(err, crate::ServerError::Init(_)), "got: {err}");
    }

    #[tokio::test]
    async fn init_fails_when_db_parent_cannot_be_created() {
        // El "padre" del archivo DB es un archivo plano: create_dir_all falla.
        let dir =
            std::env::temp_dir().join(format!("rusonic-server-dbparent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("file");
        std::fs::write(&blocker, b"x").unwrap();
        std::fs::create_dir_all(dir.join("music")).unwrap();
        let config = crate::config::Config {
            db_path: blocker.join("sub").join("rusonic.db"),
            music_dirs: vec![dir.join("music")],
            admin_password: "admin".into(),
            lrclib_enabled: false,
        };
        let err = build_router(&config).await.unwrap_err();
        assert!(matches!(err, crate::ServerError::Init(_)), "got: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn init_fails_when_db_path_is_unwritable() {
        // Directorio sin permiso de escritura: el padre ya existe (create_dir_all
        // OK) pero SQLite no puede crear el archivo.
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rusonic-server-dbro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("music")).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let config = crate::config::Config {
            db_path: dir.join("rusonic.db"),
            music_dirs: vec![dir.join("music")],
            admin_password: "admin".into(),
            lrclib_enabled: false,
        };
        let err = build_router(&config).await.unwrap_err();
        assert!(matches!(err, crate::ServerError::Init(_)), "got: {err}");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
