//! Integration tests del servidor: usan solo la API pública (`Server`,
//! `Config`, `ServerError`). El resto de los tests (router interno y
//! ciclo de vida con `run_with`) vive inline en `src/`, porque necesitan
//! internals que no forman parte de la fachada pública.

use std::path::PathBuf;

use rusonic_server::{Config, Server, ServerError};

/// Config sobre un directorio temporal propio: no toca la DB ni la música
/// reales del usuario.
fn test_config(name: &str) -> Config {
    let dir = std::env::temp_dir().join(format!("rusonic-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("music")).unwrap();
    Config {
        db_path: dir.join("rusonic.db"),
        music_dirs: vec![dir.join("music")],
        admin_password: "admin".into(),
        lrclib_enabled: false,
    }
}

#[test]
fn config_from_env_reads_defaults_and_env_vars() {
    // Mismo test (mismo hilo): los set_var/remove_var no pisan a otro
    // test que corra en paralelo leyendo estas vars.
    // HOME existe en el entorno de test; defaults bajo él.
    let c = Config::from_env();
    assert_eq!(c.music_dirs.len(), 1);
    assert!(c.music_dirs[0].ends_with("Music"));
    assert!(c.db_path.ends_with("rusonic.db"));

    unsafe { std::env::set_var("RUSONIC_DB", "/tmp/rusonic-env.db") };
    unsafe { std::env::set_var("RUSONIC_MUSIC_DIR", "/tmp/rusonic-env-music") };
    let c = Config::from_env();
    assert_eq!(c.db_path, PathBuf::from("/tmp/rusonic-env.db"));
    assert_eq!(c.music_dirs, vec![PathBuf::from("/tmp/rusonic-env-music")]);

    // Varias carpetas separadas por `:`.
    unsafe {
        std::env::set_var(
            "RUSONIC_MUSIC_DIR",
            "/var/music:/var/users/fguida:/var/users/gaby",
        )
    };
    let c = Config::from_env();
    assert_eq!(
        c.music_dirs,
        vec![
            PathBuf::from("/var/music"),
            PathBuf::from("/var/users/fguida"),
            PathBuf::from("/var/users/gaby"),
        ]
    );
    unsafe { std::env::remove_var("RUSONIC_DB") };
    unsafe { std::env::remove_var("RUSONIC_MUSIC_DIR") };

    // RUSONIC_DB_DIR: la DB vive en <dir>/rusonic.db.
    unsafe { std::env::set_var("RUSONIC_DB_DIR", "/var/lib/rusonic-data") };
    let c = Config::from_env();
    assert_eq!(c.db_path, PathBuf::from("/var/lib/rusonic-data/rusonic.db"));

    // Un directorio vacío se ignora: cae al default.
    unsafe { std::env::set_var("RUSONIC_DB_DIR", "") };
    let c = Config::from_env();
    assert!(c.db_path.ends_with("rusonic.db"));
    assert!(
        !c.db_path.starts_with("/var/lib/rusonic-data"),
        "got: {}",
        c.db_path.display()
    );

    // RUSONIC_DB gana sobre el directorio.
    unsafe { std::env::set_var("RUSONIC_DB", "/tmp/rusonic-dir-test.db") };
    let c = Config::from_env();
    assert_eq!(c.db_path, PathBuf::from("/tmp/rusonic-dir-test.db"));

    unsafe { std::env::remove_var("RUSONIC_DB") };
    unsafe { std::env::remove_var("RUSONIC_DB_DIR") };
}

#[tokio::test]
async fn run_with_config_fails_when_port_is_taken() {
    let taken = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = taken.local_addr().unwrap().to_string();
    let err = Server::run_with_config(&addr, &test_config("taken2"))
        .await
        .unwrap_err();
    assert!(matches!(err, ServerError::Bind { .. }), "got: {err}");
}
