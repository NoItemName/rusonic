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
    /// Buscar letras en LRCLIB cuando un cliente las pide y no están
    /// ni en disco ni en la caché. `RUSONIC_LRCLIB_ENABLED`; por
    /// defecto `true`. En `false` el servidor nunca sale a esa red.
    pub lrclib_enabled: bool,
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
            lrclib_enabled: env_flag("RUSONIC_LRCLIB_ENABLED", true),
        }
    }
}

/// Flag booleano desde el entorno; ver [`flag_from`].
fn env_flag(name: &str, default: bool) -> bool {
    flag_from(std::env::var(name).ok(), default)
}

/// `false`/`0`/`no` (sin distinción de mayúsculas) apagan; cualquier
/// otro valor presente enciende; sin valor manda `default`.
fn flag_from(value: Option<String>, default: bool) -> bool {
    match value {
        Some(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "no"
        ),
        None => default,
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
        // Los tests del server no deben salir a la red de LRCLIB.
        lrclib_enabled: false,
    }
}

#[cfg(test)]
mod tests {
    use super::flag_from;

    #[test]
    fn flag_from_parses_off_values_case_insensitively() {
        for off in ["false", "FALSE", "0", "no", " No "] {
            assert!(!flag_from(Some(off.into()), true), "{off:?}");
        }
        for on in ["true", "1", "yes", "cualquier cosa", ""] {
            assert!(flag_from(Some(on.into()), false), "{on:?}");
        }
        assert!(flag_from(None, true));
        assert!(!flag_from(None, false));
    }
}
