//! Escaneo del sistema de archivos: extensiones soportadas y walk.
//! Módulo privado (no forma parte de la fachada).

use std::path::{Path, PathBuf};
use walkdir::{DirEntry, WalkDir};

/// Extensiones de audio que el escáner reconoce (minúsculas, sin punto).
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "m4a", "aac", "wav", "wma", "aiff", "aif",
];

/// Un archivo encontrado durante el walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFile {
    pub path: PathBuf,
    /// tamaño + mtime (segundos unix) leídos del stat inicial.
    pub size: u64,
    pub mtime: i64,
}

/// Resultado de recorrer una raíz.
#[derive(Debug, Default)]
pub struct Walk {
    pub files: Vec<FoundFile>,
    /// Archivos `.cue` encontrados (case-insensitive); el scanner los
    /// parsea para crear pistas virtuales. No son audio y no se indexan
    /// como pista suelta.
    pub cues: Vec<FoundFile>,
    /// Algo no se pudo leer (la raíz, una subcarpeta o un stat): que un
    /// archivo no esté en `files` no prueba que ya no exista.
    pub incomplete: bool,
}

/// Recorre `root` en profundidad y devuelve los archivos de audio.
///
/// Los errores de lectura no abortan el walk (un disco montado a medias no
/// debe romper el escaneo): se omiten y quedan anotados en `incomplete`.
pub fn walk_audio(root: &Path) -> Walk {
    let mut walk = Walk::default();
    let entries = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            // Ignorar carpetas ocultas y las de rusonic avanzado viejo.
            !entry.file_name().to_string_lossy().starts_with('.')
        });
    for entry in entries {
        let file = match entry {
            Ok(entry) if is_audio(&entry) || is_cue(&entry) => found(&entry),
            Ok(_) => continue,
            Err(e) => Err(e),
        };
        match file {
            Ok(file) => {
                if is_cue_path(&file.path) {
                    walk.cues.push(file);
                } else {
                    walk.files.push(file);
                }
            }
            Err(_) => walk.incomplete = true,
        }
    }
    walk
}

/// ¿Es un archivo regular con extensión de audio?
///
/// Se descartan los paths que no son UTF-8 válido: la librería guarda el
/// path como texto, y uno con bytes inválidos quedaría como fila fantasma
/// no-streamable. En Unix un nombre como `bad\xff.mp3` no es elegible; en
/// Windows los paths son UTF-16 y el chequeo nunca falla.
fn is_audio(entry: &DirEntry) -> bool {
    let path = entry.path();
    entry.file_type().is_file()
        && path.to_str().is_some()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// ¿Es un archivo regular `.cue` (case-insensitive) con nombre UTF-8?
/// La metadata del cue vive en `walk.cues`; el scanner la parsea aparte.
fn is_cue(entry: &DirEntry) -> bool {
    is_cue_path(entry.path()) && entry.file_type().is_file()
}

/// ¿La extensión del path es `cue` en cualquier capitalización?
fn is_cue_path(path: &Path) -> bool {
    path.to_str().is_some()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cue"))
}

fn found(entry: &DirEntry) -> Result<FoundFile, walkdir::Error> {
    let meta = entry.metadata()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
    Ok(FoundFile {
        path: entry.path().to_path_buf(),
        size: meta.len(),
        mtime,
    })
}

/// Ruta canónica sin symlink y normalizada; None si el path no existe.
pub fn canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path) {
        std::fs::create_dir_all(root.join("Artist/Album")).unwrap();
        std::fs::write(root.join("Artist/Album/01 track.mp3"), b"fake").unwrap();
        std::fs::write(root.join("Artist/cover.jpg"), b"img").unwrap();
        std::fs::create_dir_all(root.join(".hidden")).unwrap();
        std::fs::write(root.join(".hidden/song.flac"), b"fake").unwrap();
    }

    #[test]
    fn walk_collects_cues_separately() {
        let dir = tempfile_dir("cues");
        tree(&dir);
        std::fs::write(dir.join("Artist/Album/album.cue"), b"FILE x.flac").unwrap();
        std::fs::write(dir.join("Artist/Album/UPPER.CUE"), b"FILE y.flac").unwrap();
        std::fs::write(dir.join("Artist/Album/cover.txt"), b"not a cue").unwrap();
        let walk = walk_audio(&dir);
        let mut cues: Vec<_> = walk.cues.iter().map(|f| f.path.clone()).collect();
        cues.sort();
        assert_eq!(
            cues,
            vec![
                dir.join("Artist/Album/UPPER.CUE"),
                dir.join("Artist/Album/album.cue"),
            ]
        );
        // Los cues NO aparecen como audio.
        assert_eq!(walk.files.len(), 1);
        assert!(!walk.incomplete);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn walk_skips_cue_with_invalid_utf8_name() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile_dir("cues-bad");
        let path = dir.join(std::ffi::OsStr::from_bytes(b"bad\xff.cue"));
        std::fs::write(&path, b"x").unwrap();
        let walk = walk_audio(&dir);
        assert!(walk.cues.is_empty());
        assert!(!walk.incomplete);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn walk_finds_only_audio_files() {
        let dir = tempfile_dir("walk");
        tree(&dir);
        let walk = walk_audio(&dir);
        let found: Vec<_> = walk.files.into_iter().map(|f| f.path).collect();
        assert_eq!(found, vec![dir.join("Artist/Album/01 track.mp3")]);
        assert!(!walk.incomplete);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn walk_skips_hidden_dirs_and_records_metadata() {
        let dir = tempfile_dir("hidden");
        tree(&dir);
        let files = walk_audio(&dir).files;
        assert!(!files
            .iter()
            .any(|f| f.path.starts_with(dir.join(".hidden"))));
        assert_eq!(files[0].size, 4);
        assert!(files[0].mtime > 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn walk_skips_files_with_invalid_utf8_names() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile_dir("invalid-utf8");
        tree(&dir);
        // Nombre con bytes inválidos UTF-8: no elegible, sin abortar el walk.
        let bad = dir.join(std::ffi::OsStr::from_bytes(b"bad\xff.mp3"));
        std::fs::write(&bad, b"x").unwrap();
        let walk = walk_audio(&dir);
        assert!(!walk.incomplete);
        assert_eq!(walk.files.len(), 1);
        assert_eq!(walk.files[0].path, dir.join("Artist/Album/01 track.mp3"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn walk_missing_root_is_incomplete() {
        let walk = walk_audio(Path::new("/no/existe/jamás"));
        assert!(walk.files.is_empty());
        assert!(walk.incomplete);
    }

    #[test]
    fn canonical_resolves_real_paths() {
        let dir = tempfile_dir("canon");
        let real = canonical(&dir).unwrap();
        assert!(real.is_absolute());
        assert_eq!(real, std::fs::canonicalize(&dir).unwrap());
        assert!(canonical(Path::new("/no/existe")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    pub(crate) fn tempfile_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rusonic-scanner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
