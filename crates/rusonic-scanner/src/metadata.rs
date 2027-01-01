//! Lectura de metadata con lofty (tags) + fallback a ffprobe.
//! Módulo privado (no forma parte de la fachada).

use std::io::Read;
use std::path::Path;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::{Accessor, ItemKey};
use rusonic_core::MediaFile;

/// Construye un `MediaFile` desde `path`, leyendo tags.
///
/// Fallbacks acordados: título = stem del archivo, y el escaneo NO falla
/// por tags ausentes — solo por archivos ilegibles (Err), que el scanner
/// cuenta como error sin abortar.
pub fn read_media_file(path: &Path, size: u64, mtime: i64) -> Result<MediaFile, String> {
    // Falla temprano si el archivo no se puede abrir ni leer (permisos,
    // error de disco, borrado entre el walk y acá): el scanner lo cuenta
    // como error. Hay que leer algo: lofty toma un error de E/S por formato
    // desconocido y los tags ya guardados se pisarían con los fallbacks.
    std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut [0; 1]))
        .map_err(|e| format!("no se pudo abrir {}: {e}", path.display()))?;

    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("desconocido")
        .to_string();
    let format = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut media = MediaFile {
        path: path.to_string_lossy().into_owned(),
        title: fallback_title,
        artist: None,
        album: None,
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: None,
        size,
        mtime,
        format,
        // La raíz la fija el scanner (depende de la carpeta recorrida).
        root: String::new(),
        physical_path: None,
        start_ms: None,
    };

    // `open` valida que lofty reconozca el formato por contenido.
    let Ok(tagged) = lofty::probe::Probe::open(path).and_then(|p| p.read()) else {
        // Formato que lofty no entiende: ffprobe como fallback de duración.
        media.duration_ms = ffprobe_probe(path);
        return Ok(media);
    };

    // Duration::as_millis() devuelve u128; ninguna canción llega a 2^64 ms.
    media.duration_ms = Some(tagged.properties().duration().as_millis() as u64);
    if let Some(tag) = tagged.primary_tag() {
        if let Some(t) = non_empty(tag.title()) {
            media.title = t;
        }
        media.artist = non_empty(tag.artist());
        media.album = non_empty(tag.album());
        media.genre = non_empty(tag.genre());
        media.year = tag.date().map(|d| i32::from(d.year)).filter(|y| *y > 0);
        media.track = tag.track().filter(|t| *t > 0);
        media.disc = tag.disk().filter(|d| *d > 0);
        // Album artist no tiene accessor propio: clave cruda del tag.
        media.album_artist = tag
            .get_string(ItemKey::AlbumArtist)
            .map(str::to_owned)
            .filter(|s| !s.is_empty());
    }

    Ok(media)
}

fn non_empty(value: Option<std::borrow::Cow<'_, str>>) -> Option<String> {
    value.map(|v| v.into_owned()).filter(|s| !s.is_empty())
}

/// Duración en ms vía ffprobe (fallback para formatos sin lofty).
fn ffprobe_probe(path: &Path) -> Option<u64> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let seconds: f64 = text.parse().ok()?;
    Some((seconds * 1000.0).max(0.0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmpdir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rusonic-meta-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_media_file_without_tags_uses_fallbacks() {
        let dir = tmpdir("notags");
        // .mp3 inválido (bytes basura): lofty no lo abre, ffprobe tampoco.
        let path = dir.join("basura.mp3");
        std::fs::write(&path, b"no es audio").unwrap();
        let media = read_media_file(&path, 10, 100).unwrap();
        assert_eq!(media.title, "basura");
        assert_eq!(media.format, "mp3");
        assert_eq!(media.artist, None);
        assert_eq!(media.duration_ms, None);
        assert_eq!(media.size, 10);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_media_file_reads_real_tags() {
        // Generar un mp3 real con tags vía ffmpeg (testdata lo hace igual).
        let dir = tmpdir("tags");
        let path = dir.join("cancion.mp3");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-metadata",
                "title=Prueba",
                "-metadata",
                "artist=Artista Uno",
                "-metadata",
                "album=Album X",
                "-metadata",
                "genre=Rock",
                "-y",
                path.to_str().unwrap(),
            ])
            .status();
        match status {
            Ok(s) if s.success() => {
                let media = read_media_file(&path, 1000, 100).unwrap();
                assert_eq!(media.title, "Prueba");
                assert_eq!(media.artist.as_deref(), Some("Artista Uno"));
                assert_eq!(media.album.as_deref(), Some("Album X"));
                assert_eq!(media.genre.as_deref(), Some("Rock"));
                assert!(media.duration_ms.unwrap() > 0);
            }
            _ => eprintln!("ffmpeg no disponible: test de tags salteado"),
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_media_file_reads_track_and_album_artist() {
        // track/disc y album_artist requieren tags específicos que el
        // ffmpeg del test anterior no genera: verificar con lofty directo.
        let dir = tmpdir("track");
        let path = dir.join("t.mp3");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-metadata",
                "title=T",
                "-metadata",
                "album_artist=Varios",
                "-y",
                path.to_str().unwrap(),
            ])
            .status();
        if status.map(|s| s.success()).unwrap_or(false) {
            let media = read_media_file(&path, 100, 0).unwrap();
            // album_artist vía clave cruda; track/disc ausentes -> None.
            assert_eq!(media.album_artist.as_deref(), Some("Varios"));
            assert_eq!(media.track, None);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_media_file_errors_on_unopenable_file() {
        let dir = tmpdir("noperm");
        let path = dir.join("locked.mp3");
        std::fs::write(&path, b"x").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let err = read_media_file(&path, 1, 1).unwrap_err();
        assert!(err.contains("no se pudo abrir"), "got: {err}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_media_file_errors_when_open_works_but_read_fails() {
        // Una carpeta se abre bien pero leerla da EISDIR: sirve de doble de
        // un error de E/S del disco.
        let dir = tmpdir("eisdir");
        assert!(read_media_file(&dir, 1, 1).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ffprobe_probe_on_garbage_returns_none() {
        let dir = tmpdir("probe");
        let path = dir.join("x.mp3");
        std::fs::write(&path, b"basura").unwrap();
        assert_eq!(ffprobe_probe(&path), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
