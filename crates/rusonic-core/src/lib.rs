//! rusonic-core: tipos de dominio puros. Cero I/O, cero deps del workspace.
//! Fachada pública única: los tipos de dominio + `CoreError`.

/// Errores de dominio usados por todo el workspace.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CoreError {
    #[error("recurso no encontrado: {0}")]
    NotFound(String),
    #[error("entrada no válida: {0}")]
    InvalidInput(String),
    #[error("operación no soportada: {0}")]
    Unsupported(String),
    #[error("error de base de datos: {0}")]
    Db(String),
}

/// Archivo de música detectado en el escaneo.
///
/// Es la entrada que el scanner persiste vía la fachada `Db`; los campos
/// `Option` reflejan tags ausentes (fallback: nombre del archivo / "desconocido").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFile {
    /// Ruta absoluta normalizada del archivo.
    pub path: String,
    /// Título de la pista (fallback: stem del archivo).
    pub title: String,
    /// Artista de la pista (tag).
    pub artist: Option<String>,
    /// Álbum de la pista (tag).
    pub album: Option<String>,
    /// Artista del álbum (compilations pueden diferir de `artist`).
    pub album_artist: Option<String>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    /// Duración en milisegundos (None si el formato no la expone).
    pub duration_ms: Option<u64>,
    pub size: u64,
    /// mtime del archivo en segundos unix.
    pub mtime: i64,
    /// Extensiones en minúsculas sin punto ("mp3", "flac", ...).
    pub format: String,
    /// Carpeta de música (raíz) a la que pertenece, en ruta canónica. Vacía
    /// en filas anteriores a la migración 0007 hasta el próximo escaneo.
    pub root: String,
    /// Path del archivo físico cuando la pista es VIRTUAL (pista de un cue
    /// sheet, `path = "<físico>#<NN>"`). `None` en pistas normales.
    pub physical_path: Option<String>,
    /// Offset del INDEX 01 dentro del `physical_path` (ms). `None` si no
    /// aplica (pistas normales).
    pub start_ms: Option<u64>,
}

impl MediaFile {
    /// ¿Es una pista virtual de un cue sheet (tiene `physical_path`)?
    pub fn is_virtual(&self) -> bool {
        self.physical_path.is_some()
    }

    /// Id de una pista virtual: `<physical_path>#<NN>` con `number` de dos
    /// dígitos (más si hace falta). Convención única del workspace.
    pub fn virtual_id(physical_path: &str, number: u32) -> String {
        format!("{physical_path}#{number:02}")
    }

    /// Nombre presentable del archivo físico a partir de un id: último
    /// segmento del id quitándole el sufijo `#NN` de una pista virtual. Si
    /// el id no termina en `#` + dígitos, devuelve el último segmento tal
    /// cual (pistas normales y paths con `#` en el nombre).
    pub fn file_name(id: &str) -> &str {
        let name = id.rsplit('/').next().unwrap_or(id);
        if let Some(pos) = name.rfind('#') {
            let suffix = &name[pos + 1..];
            if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
                return &name[..pos];
            }
        }
        name
    }

    /// ¿Tiene un bitrate mayor que `kbps`? Se estima con el tamaño y la
    /// duración, con margen para tags y portada: 5% más 256 KiB. Sin duración
    /// no se puede saber y se asume que sí.
    pub fn exceeds_bitrate(&self, kbps: u32) -> bool {
        let Some(ms) = self.duration_ms.filter(|ms| *ms > 0) else {
            return true;
        };
        // kbps x ms = bits.
        let allowed = u128::from(ms) * u128::from(kbps) / 8;
        u128::from(self.size) > allowed * 105 / 100 + 256 * 1024
    }
}

/// Estado del escaneo para `getScanStatus` y el scanner.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScanStatus {
    /// Hay un escaneo en curso.
    pub running: bool,
    /// Archivos de audio vistos en el último escaneo (nuevos o actualizados).
    pub files: u64,
    /// Archivos que fallaron al leerse (no abortan el escaneo).
    pub errors: u64,
    /// Avisos o error del último escaneo (None si terminó sin novedades).
    pub message: Option<String>,
    /// Hora de inicio del último escaneo (UTC, RFC3339 de SQLite).
    pub started_at: Option<String>,
    /// Hora de fin del último escaneo (UTC, RFC3339 de SQLite).
    pub finished_at: Option<String>,
}

/// Usuario de la aplicación (autenticación Subsonic y web).
///
/// La contraseña se almacena como hash bcrypt (ver [`hash_password`]); nunca
/// se guarda la contraseña en claro ni en hex reversible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub username: String,
    /// Hash bcrypt de la contraseña (ver [`hash_password`]).
    pub password_hash: String,
    /// API key opcional para clientes que la usan en lugar de la contraseña.
    pub api_key: Option<String>,
    /// Rol de administrador (igual que el reference: puede ver otros usuarios).
    pub admin: bool,
}

/// Lista de reproducción del usuario. Las canciones se referencian por
/// path; el conteo y la duración total los calcula la DB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub owner: String,
    pub public: bool,
    /// Epochs (segundos) de creación y última modificación.
    pub created: i64,
    pub changed: i64,
    pub song_count: u64,
    /// Suma de duraciones en ms (0 si las pistas no tienen duración).
    pub duration_ms: u64,
}

/// Portada de una pista. Solo se construye con [`Cover::from_bytes`], así que
/// siempre es una imagen de un tipo conocido (nunca SVG, que puede traer
/// scripts).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cover {
    pub bytes: Vec<u8>,
    /// Tipo MIME según el contenido, no según la extensión.
    pub mime: &'static str,
}

impl Cover {
    /// Reconoce la imagen por su firma. None si no es JPEG, PNG, GIF o WebP.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Cover> {
        let mime = match bytes.as_slice() {
            [0xff, 0xd8, ..] => "image/jpeg",
            [0x89, b'P', b'N', b'G', ..] => "image/png",
            [b'G', b'I', b'F', b'8', ..] => "image/gif",
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
            _ => return None,
        };
        Some(Cover { bytes, mime })
    }
}

/// Costo bcrypt usado para hashear contraseñas (mayor = más lento pero más
/// seguro; 10 es un equilibrio razonable para una app de música).
const PASSWORD_HASH_COST: u32 = 10;

/// Largo máximo de una contraseña, en bytes: bcrypt ignora el resto.
const MAX_PASSWORD_BYTES: usize = 72;

/// Largo máximo de un nombre de usuario, en caracteres.
const MAX_USERNAME_CHARS: usize = 64;

/// Hash con el que se compara cuando el usuario no existe. Tiene el mismo
/// costo que los reales; no importa de qué contraseña sale.
const NO_USER_HASH: &str = "$2b$10$vnWV/gI.ni.U4Hkicrujse9OCblqXuZX4VT8wM4A97VBzlRwxZwJi";

/// Valida un nombre de usuario nuevo: de 1 a 64 letras, números o `. _ - @`.
/// El mensaje del error es para mostrar.
pub fn validate_username(username: &str) -> Result<(), CoreError> {
    let allowed = |c: char| c.is_alphanumeric() || "._-@".contains(c);
    let length = username.chars().count();
    if (1..=MAX_USERNAME_CHARS).contains(&length) && username.chars().all(allowed) {
        return Ok(());
    }
    Err(CoreError::InvalidInput(format!(
        "El nombre de usuario puede tener hasta {MAX_USERNAME_CHARS} letras, números, \
         puntos, guiones, guiones bajos o arrobas, sin espacios."
    )))
}

/// Contraseñas que bcrypt distingue de cualquier otra. Más allá de los 72
/// bytes no mira, y como repite la clave separada por un NUL, "a" y "a\0a" le
/// dan lo mismo.
fn validate_password(password: &str) -> Result<(), CoreError> {
    let error = if password.is_empty() {
        "La contraseña no puede estar vacía.".to_owned()
    } else if password.len() > MAX_PASSWORD_BYTES {
        format!(
            "La contraseña es demasiado larga: el máximo es {MAX_PASSWORD_BYTES} bytes \
             (los acentos y emojis ocupan más de uno)."
        )
    } else if password.contains('\0') {
        "La contraseña tiene un carácter no permitido.".to_owned()
    } else {
        return Ok(());
    };
    Err(CoreError::InvalidInput(error))
}

/// Hashea una contraseña con bcrypt al formato de almacenamiento (`$2b$...`,
/// con sal integrada). Es lento a propósito: no llamarla en el runtime async.
///
/// Una contraseña vacía o de más de 72 bytes es `InvalidInput`, con un mensaje
/// para mostrar.
pub fn hash_password(password: &str) -> Result<String, CoreError> {
    validate_password(password)?;
    bcrypt::hash(password, PASSWORD_HASH_COST)
        .map_err(|e| CoreError::InvalidInput(format!("hash_password: {e}")))
}

/// Verifica la contraseña de `user`. Si es None da false después del mismo
/// trabajo, para que la demora no revele qué usuarios existen. Es lento a
/// propósito: no llamarla en el runtime async.
///
/// Una contraseña que [`hash_password`] rechaza nunca coincide, y tampoco si
/// el hash almacenado no es un bcrypt válido.
pub fn password_matches(password: &str, user: Option<&User>) -> bool {
    let hash = user.map_or(NO_USER_HASH, |u| &u.password_hash);
    validate_password(password).is_ok()
        && bcrypt::verify(password, hash).unwrap_or(false)
        && user.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exceeds_bitrate_allows_for_tags_and_cover() {
        let song = |kbps: u64, extra: u64, duration_ms| MediaFile {
            path: "/m/t.mp3".into(),
            title: "t".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms,
            size: 240 * kbps * 1000 / 8 + extra,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        };
        let four_minutes = Some(240_000);
        assert!(!song(128, 300_000, four_minutes).exceeds_bitrate(128));
        assert!(song(160, 0, four_minutes).exceeds_bitrate(128));
        assert!(!song(900, 0, four_minutes).exceeds_bitrate(u32::MAX));
        for unknown in [None, Some(0)] {
            assert!(song(8, 0, unknown).exceeds_bitrate(320));
        }
    }

    #[test]
    fn error_messages_are_human_readable() {
        assert_eq!(
            CoreError::NotFound("album 7".into()).to_string(),
            "recurso no encontrado: album 7"
        );
        assert_eq!(
            CoreError::InvalidInput("ruta vacía".into()).to_string(),
            "entrada no válida: ruta vacía"
        );
        assert_eq!(
            CoreError::Unsupported("mp3 a ac3".into()).to_string(),
            "operación no soportada: mp3 a ac3"
        );
        assert_eq!(
            CoreError::Db("constraint".into()).to_string(),
            "error de base de datos: constraint"
        );
    }

    #[test]
    fn errors_compare_by_variant_and_payload() {
        assert_eq!(
            CoreError::NotFound("x".into()),
            CoreError::NotFound("x".into())
        );
        assert_ne!(
            CoreError::NotFound("x".into()),
            CoreError::InvalidInput("x".into())
        );
    }

    #[test]
    fn media_file_roundtrips_all_fields() {
        let mf = MediaFile {
            path: "/music/A/album/01 t.mp3".into(),
            title: "t".into(),
            artist: Some("A".into()),
            album: Some("album".into()),
            album_artist: None,
            track: Some(1),
            disc: Some(1),
            year: Some(2024),
            genre: Some("Rock".into()),
            duration_ms: Some(1000),
            size: 123,
            mtime: 1_700_000_000,
            format: "mp3".into(),
            root: "/music".into(),
            physical_path: Some("/music/A/album.flac".into()),
            start_ms: Some(120_000),
        };
        assert_eq!(mf.path, "/music/A/album/01 t.mp3");
        assert_eq!(mf.year, Some(2024));
        assert!(mf.is_virtual());
        assert!(!MediaFile {
            physical_path: None,
            ..mf.clone()
        }
        .is_virtual());
    }

    #[test]
    fn virtual_id_formats_track_number_with_two_digits() {
        assert_eq!(
            MediaFile::virtual_id("/m/A/album.flac", 1),
            "/m/A/album.flac#01"
        );
        assert_eq!(
            MediaFile::virtual_id("/m/A/álbum con espacios.flac", 12),
            "/m/A/álbum con espacios.flac#12"
        );
        // Números de más de dos dígitos no se truncan.
        assert_eq!(MediaFile::virtual_id("/m/x.flac", 123), "/m/x.flac#123");
    }

    #[test]
    fn file_name_returns_the_last_segment() {
        assert_eq!(MediaFile::file_name("/m/Queen/Jazz/01 t.mp3"), "01 t.mp3");
        assert_eq!(MediaFile::file_name("singles.mp3"), "singles.mp3");
        assert_eq!(MediaFile::file_name("sin-slash"), "sin-slash");
    }

    #[test]
    fn file_name_strips_virtual_track_suffix() {
        // `<físico>#NN`: el sufijo no existe en disco.
        assert_eq!(MediaFile::file_name("/m/A/album.flac#01"), "album.flac");
        assert_eq!(
            MediaFile::file_name("/m/A/álbum con espacios.flac#12"),
            "álbum con espacios.flac"
        );
        // No se toca lo que no es un sufijo `#` + dígitos.
        assert_eq!(MediaFile::file_name("/m/A/#tag.flac"), "#tag.flac");
        assert_eq!(MediaFile::file_name("/m/A/album#.flac"), "album#.flac");
    }

    #[test]
    fn cover_type_comes_from_the_content() {
        let mime = |bytes: &[u8]| Cover::from_bytes(bytes.to_vec()).map(|c| c.mime);
        assert_eq!(mime(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(mime(b"\x89PNG\r\n\x1a\n"), Some("image/png"));
        assert_eq!(mime(b"GIF89a"), Some("image/gif"));
        assert_eq!(mime(b"RIFF\x10\0\0\0WEBPVP8 "), Some("image/webp"));
        // RIFF también es WAV; SVG y HTML no se aceptan.
        for other in [
            &b"RIFF\x10\0\0\0WAVEfmt "[..],
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
            b"<html>",
            b"",
        ] {
            assert_eq!(mime(other), None);
        }
    }

    fn user_with(password_hash: String) -> User {
        User {
            username: "ana".into(),
            password_hash,
            api_key: None,
            admin: false,
        }
    }

    #[test]
    fn password_hash_roundtrips_and_matches() {
        let hash = hash_password("secreto").unwrap();
        // El hash es una cadena bcrypt con prefix `$2b$`.
        assert!(hash.starts_with("$2b$"), "got: {hash}");
        let user = user_with(hash);
        assert!(password_matches("secreto", Some(&user)));
        assert!(!password_matches("otro", Some(&user)));
        // Un hash que no es bcrypt válido no debe coincidir (y no panic).
        for broken in ["no-es-un-hash", "zzz", ""] {
            let user = user_with(broken.into());
            assert!(!password_matches("secreto", Some(&user)));
        }
    }

    #[test]
    fn passwords_are_never_truncated() {
        // 72 bytes entran justo; uno más se rechaza en vez de ignorarse.
        let longest = "ñ".repeat(36);
        let user = user_with(hash_password(&longest).unwrap());
        assert!(password_matches(&longest, Some(&user)));
        assert!(!password_matches(&format!("{longest}x"), Some(&user)));
        for invalid in ["", &format!("{longest}x"), "a\0a"] {
            let err = hash_password(invalid).unwrap_err();
            assert!(matches!(err, CoreError::InvalidInput(_)), "got: {err}");
        }
        // Para bcrypt "a" y "a\0a" son la misma clave.
        let user = user_with(hash_password("a").unwrap());
        assert!(!password_matches("a\0a", Some(&user)));
    }

    #[test]
    fn unknown_user_costs_the_same_and_never_matches() {
        // Si cambia el costo hay que rehacer NO_USER_HASH.
        let real = hash_password("x").unwrap();
        assert_eq!(NO_USER_HASH.len(), real.len());
        assert_eq!(NO_USER_HASH[..7], real[..7]);
        assert_eq!(bcrypt::verify("rusonic", NO_USER_HASH).ok(), Some(true));
        assert!(!password_matches("rusonic", None));
    }

    #[test]
    fn username_rules() {
        for ok in ["ana", "José.Pérez", "a", "a_b-c@d.com", &"x".repeat(64)] {
            assert!(validate_username(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            " ",
            "ana ",
            "a b",
            "a/b",
            "a\nb",
            "<b>",
            &"x".repeat(65),
        ] {
            assert!(validate_username(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn scan_status_defaults_to_idle() {
        let s = ScanStatus::default();
        assert!(!s.running);
        assert_eq!(s.errors, 0);
        assert_eq!(s.message, None);
    }
}
