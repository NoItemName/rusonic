//! Letra que vive junto al archivo de audio (`<stem>.lrc` o
//! `<stem>.txt`): es la fuente de mayor prioridad, como siempre fue.

use std::path::Path;

use rusonic_core::MediaFile;

use super::LyricsContent;

/// Letra junto al track: `<stem>.lrc` primero, `<stem>.txt` después.
/// Un `.lrc` aporta la sincronizada cruda y la plana (sin marcas); un
/// `.txt`, solo la plana. `None` si no hay archivo (o está vacío).
///
/// En pistas virtuales de un cue el stem sale del archivo FÍSICO (la letra
/// vive en la carpeta del álbum, junto al físico, no junto al id `#NN`).
pub(crate) fn read_lyrics_file(file: &MediaFile) -> Result<Option<LyricsContent>, std::io::Error> {
    let path = Path::new(file.physical_path.as_deref().unwrap_or(&file.path));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let dir = path.parent().unwrap_or(Path::new("/"));
    for ext in ["lrc", "txt"] {
        let candidate = dir.join(format!("{stem}.{ext}"));
        if candidate.is_file() {
            let raw = std::fs::read_to_string(&candidate)?;
            let content = if ext == "lrc" {
                let plain = strip_lrc_tags(&raw);
                LyricsContent {
                    plain: non_empty(plain),
                    synced: non_empty(raw.trim().to_string()),
                }
            } else {
                LyricsContent {
                    plain: non_empty(raw.trim().to_string()),
                    synced: None,
                }
            };
            if content.has_text() {
                return Ok(Some(content));
            }
            // Archivo vacío o solo con marcas: no cuenta, se sigue al próximo.
        }
    }
    Ok(None)
}

fn non_empty(text: String) -> Option<String> {
    (!text.trim().is_empty()).then_some(text)
}

/// Quita las marcas `[mm:ss.xx]` / `[mm:ss]` de una letra sincronizada.
pub(crate) fn strip_lrc_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let mut rest = line;
        // Las tags siempre van al inicio de la línea, pegadas o no.
        while let Some(after) = rest.strip_prefix('[') {
            match after.find(']') {
                Some(pos) => rest = &after[pos + 1..],
                // Corchete sin cerrar: se toma el texto sin el `[` inicial.
                None => {
                    rest = after;
                    break;
                }
            }
        }
        let trimmed = rest.trim();
        if !trimmed.is_empty() {
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_lrc_tags_removes_timestamps_and_metadata() {
        // `[...]` en todo el inicio de línea se considera tag (timestamps y
        // metadata como [ti:]); las líneas vacías se descartan.
        let raw = "[00:12.34]Hello\n[00:15.00]world\n[ti:algo]\n\n[00:20]bye";
        assert_eq!(strip_lrc_tags(raw), "Hello\nworld\nbye\n");
    }

    #[test]
    fn strip_lrc_tags_keeps_unclosed_bracket_text() {
        // Corchete sin cerrar: se quita solo el `[` inicial y el resto se
        // conserva (no es un tag válido).
        assert_eq!(strip_lrc_tags("[sin cerrar,\n"), "sin cerrar,\n");
    }

    #[test]
    fn strip_lrc_tags_empty_when_only_tags() {
        assert_eq!(strip_lrc_tags("[00:01.00]\n[00:02.00]\n"), "");
    }

    fn media(path: &str) -> MediaFile {
        MediaFile {
            path: path.into(),
            title: "T".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: None,
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rusonic-lyrics-local-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn lrc_file_yields_synced_and_plain() {
        let dir = temp_dir("lrc");
        std::fs::write(dir.join("tema.lrc"), "[00:01.00]hola\n[ar:Queen]\n").unwrap();
        let file = media(&dir.join("tema.mp3").display().to_string());
        let got = read_lyrics_file(&file).unwrap().unwrap();
        assert_eq!(got.plain.as_deref(), Some("hola\n"));
        assert_eq!(got.synced.as_deref(), Some("[00:01.00]hola\n[ar:Queen]"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn txt_file_yields_plain_only_and_wins_over_nothing() {
        let dir = temp_dir("txt");
        std::fs::write(dir.join("tema.txt"), "letra\n").unwrap();
        let file = media(&dir.join("tema.mp3").display().to_string());
        let got = read_lyrics_file(&file).unwrap().unwrap();
        assert_eq!(got.plain.as_deref(), Some("letra"));
        assert_eq!(got.synced, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lrc_beats_txt_when_both_exist() {
        let dir = temp_dir("both");
        std::fs::write(dir.join("tema.txt"), "de txt\n").unwrap();
        std::fs::write(dir.join("tema.lrc"), "[00:01.00]de lrc\n").unwrap();
        let file = media(&dir.join("tema.mp3").display().to_string());
        let got = read_lyrics_file(&file).unwrap().unwrap();
        assert_eq!(got.plain.as_deref(), Some("de lrc\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_sidecar_file_is_none() {
        let dir = temp_dir("none");
        let file = media(&dir.join("tema.mp3").display().to_string());
        assert!(read_lyrics_file(&file).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cue_track_reads_sidecar_next_to_the_physical_file() {
        let dir = temp_dir("cue");
        std::fs::write(dir.join("album.txt"), "del físico\n").unwrap();
        let mut file = media(&dir.join("album.flac#01").display().to_string());
        file.physical_path = Some(dir.join("album.flac").display().to_string());
        let got = read_lyrics_file(&file).unwrap().unwrap();
        assert_eq!(got.plain.as_deref(), Some("del físico"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
