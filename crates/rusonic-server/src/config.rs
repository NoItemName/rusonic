//! Config del servidor: variables de entorno `RUSONIC_*` con defaults
//! seguros para dev local.

use std::path::PathBuf;

/// Config resuelta del entorno (o defaults seguros para dev local).
#[derive(Debug, Clone)]
pub struct Config {
    /// Archivo de la DB SQLite.
    pub db_path: PathBuf,
    /// Carpetas de música a escanear (una o más, como el reference:
    /// Music + carpetas de usuario). `RUSONIC_MUSIC_DIR` acepta varias
    /// rutas separadas por `:`.
    pub music_dirs: Vec<PathBuf>,
    /// Contraseña del usuario admin por defecto (se crea si no hay
    /// usuarios). `RUSONIC_ADMIN_PASSWORD`; por defecto `admin`.
    pub admin_password: String,
}

impl Config {
    /// Desde variables de entorno `RUSONIC_DB`, `RUSONIC_DB_DIR` y
    /// `RUSONIC_MUSIC_DIR`.
    ///
    /// La DB se resuelve así, con esta prioridad:
    /// 1. `RUSONIC_DB`: ruta completa del archivo.
    /// 2. `RUSONIC_DB_DIR`: directorio; la DB vive en `<dir>/rusonic.db`.
    /// 3. Default: `~/.local/share/rusonic/rusonic.db`.
    pub fn from_env() -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        let music_dirs = match std::env::var("RUSONIC_MUSIC_DIR") {
            Ok(v) if !v.is_empty() => v
                .split(':')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect(),
            _ => vec![PathBuf::from(&home).join("Music")],
        };
        let db_path = match std::env::var("RUSONIC_DB") {
            Ok(file) => PathBuf::from(file),
            Err(_) => match std::env::var("RUSONIC_DB_DIR") {
                Ok(dir) if !dir.is_empty() => PathBuf::from(dir).join("rusonic.db"),
                _ => PathBuf::from(&home).join(".local/share/rusonic/rusonic.db"),
            },
        };
        Self {
            db_path,
            music_dirs,
            admin_password: std::env::var("RUSONIC_ADMIN_PASSWORD")
                .unwrap_or_else(|_| "admin".into()),
        }
    }
}

/// Config sobre un directorio temporal propio (tests): no toca la DB ni la
/// música reales del usuario.
#[cfg(test)]
pub(crate) fn test_config(name: &str) -> Config {
    let dir = std::env::temp_dir().join(format!("rusonic-server-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("music")).unwrap();
    Config {
        db_path: dir.join("rusonic.db"),
        music_dirs: vec![dir.join("music")],
        admin_password: "admin".into(),
    }
}
