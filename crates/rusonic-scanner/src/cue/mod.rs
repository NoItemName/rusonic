//! Cue sheets: resolución contra el walk y pistas virtuales.
//! Módulo privado (no forma parte de la fachada).
//!
//! Un `.cue` describe un álbum de un solo archivo de audio grande: cada
//! `TRACK ... AUDIO` más sus `INDEX` definen pistas virtuales. El parseo
//! puro vive en [`parse`]; este módulo decide qué archivo físico reclama
//! cada cue y deriva las pistas `<físico>#NN`.

mod parse;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use rusonic_core::MediaFile;

use crate::walk;

pub use parse::{CueSheet, CueTrack};

/// Lo que el scanner indexa como pistas virtuales de un archivo físico.
#[derive(Debug, Clone)]
pub struct CueClaim {
    /// El archivo físico encontrado por el walk.
    pub file: walk::FoundFile,
    pub sheet: CueSheet,
    pub tracks: Vec<CueTrack>,
}

/// Resuelve qué archivo de audio reclama cada cue.
///
/// Devuelve un mapa path físico -> (hoja, pistas) listo para indexar como
/// pistas virtuales. Reglas deterministas: los cues se procesan ordenados
/// por path; un audio reclamado por un cue anterior ya no se reclama (el
/// segundo cue se ignora entero). Las pistas cuyo FILE no se encuentra se
/// descartan; si todas se descartan, el cue entero se ignora en silencio.
pub fn resolve_cues(
    cue_files: &[walk::FoundFile],
    audio: &[walk::FoundFile],
) -> BTreeMap<PathBuf, CueClaim> {
    let mut claims: BTreeMap<PathBuf, CueClaim> = BTreeMap::new();
    let mut claimed_by: HashSet<PathBuf> = HashSet::new();

    let mut sorted: Vec<&walk::FoundFile> = cue_files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));

    for cue in sorted {
        let Ok(bytes) = std::fs::read(&cue.path) else {
            continue;
        };
        let sheet = CueSheet::parse(&bytes);
        if sheet.tracks.is_empty() {
            continue;
        }
        let dir = cue.path.parent().unwrap_or(Path::new(""));
        // Archivo buscado por pista (un cue puede declarar varios FILEs).
        let mut per_track: Vec<(walk::FoundFile, CueTrack)> = Vec::new();
        for t in &sheet.tracks {
            let Some(file) = t.file.as_deref() else {
                continue;
            };
            if let Some(target) = find_audio(dir, file, audio) {
                per_track.push((target.clone(), t.clone()));
            }
        }
        if per_track.is_empty() {
            // Cue sin audio encontrado: se ignora en silencio.
            continue;
        }
        // Dos cues que reclamen el mismo audio: gana el primero por path;
        // el segundo se ignora entero.
        if per_track
            .iter()
            .any(|(file, _)| claimed_by.contains(&file.path))
        {
            continue;
        }
        let tracks: Vec<CueTrack> = per_track.iter().map(|(_, t)| t.clone()).collect();
        for (file, _) in per_track {
            claimed_by.insert(file.path.clone());
            claims.insert(
                file.path.clone(),
                CueClaim {
                    file: file.clone(),
                    sheet: sheet.clone(),
                    tracks: tracks.clone(),
                },
            );
        }
    }
    claims
}

/// Busca en `dir` el archivo de audio cuyo basename matchea `name` (del
/// FILE del cue). Primero match exacto, después case-insensitive; ante
/// varios candidatos se toma el determinista (ordenado por path).
fn find_audio<'a>(
    dir: &Path,
    name: &str,
    audio: &'a [walk::FoundFile],
) -> Option<&'a walk::FoundFile> {
    let name = Path::new(name).file_name()?.to_str()?;
    let mut candidates: Vec<&walk::FoundFile> = audio
        .iter()
        .filter(|f| f.path.parent() == Some(dir))
        .collect();
    candidates.sort_by(|a, b| a.path.cmp(&b.path));
    candidates
        .iter()
        .find(|f| f.path.file_name().and_then(|n| n.to_str()) == Some(name))
        .or_else(|| {
            candidates.iter().find(|f| {
                f.path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
            })
        })
        .copied()
}

/// Deriva las pistas virtuales de un archivo físico reclamado por un cue.
///
/// `physical` es la metadata normal del archivo (tags + duración). Cada
/// pista apunta a `<físico>#<NN>` con `container` y `start_ms`; la duración
/// de la pista i es el INDEX 01 de la siguiente menos el actual (la última,
/// la duración del físico menos su inicio). Sin duración del físico, todas
/// quedan con `None`.
pub fn virtual_tracks(
    physical: &MediaFile,
    sheet: &CueSheet,
    tracks: &[CueTrack],
) -> Vec<MediaFile> {
    let mut ordered: Vec<&CueTrack> = tracks.iter().collect();
    ordered.sort_by_key(|t| t.start_ms);
    ordered
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let duration = if i + 1 < ordered.len() {
                Some(ordered[i + 1].start_ms.saturating_sub(t.start_ms))
            } else {
                physical.duration_ms.map(|d| d.saturating_sub(t.start_ms))
            };
            let title = t
                .title
                .clone()
                .or_else(|| sheet.title.clone())
                .unwrap_or_else(|| physical.title.clone());
            let artist = t
                .performer
                .clone()
                .or_else(|| sheet.performer.clone())
                .or_else(|| physical.artist.clone());
            let media = MediaFile {
                path: format!("{}#{:02}", physical.path, t.number),
                title,
                artist,
                // El cue no declara Álbum/AlbumArtist: vienen del físico.
                album: physical.album.clone(),
                album_artist: physical.album_artist.clone(),
                track: Some(t.number),
                disc: physical.disc,
                year: t.year.or(sheet.year).or(physical.year),
                genre: t
                    .genre
                    .clone()
                    .or_else(|| sheet.genre.clone())
                    .or_else(|| physical.genre.clone()),
                duration_ms: duration,
                size: physical.size,
                mtime: physical.mtime,
                format: physical.format.clone(),
                // La raíz la fija el scanner.
                root: String::new(),
                container: Some(physical.path.clone()),
                start_ms: Some(t.start_ms),
            };
            media
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(path: &str) -> walk::FoundFile {
        walk::FoundFile {
            path: PathBuf::from(path),
            size: 0,
            mtime: 0,
        }
    }

    fn parse_str(text: &str) -> CueSheet {
        CueSheet::parse(text.as_bytes())
    }

    fn tmpcue(name: &str, contents: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rusonic-cue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("album.cue");
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn media(path: &str, duration_ms: Option<u64>) -> MediaFile {
        MediaFile {
            path: path.to_owned(),
            title: path.to_owned(),
            artist: Some("Físico".into()),
            album: Some("Disco".into()),
            album_artist: None,
            track: None,
            disc: None,
            year: Some(1990),
            genre: None,
            duration_ms,
            size: 100,
            mtime: 1,
            format: "flac".into(),
            root: "/m".into(),
            container: None,
            start_ms: None,
        }
    }

    #[test]
    fn resolve_cues_matches_by_basename_in_same_dir() {
        let dir = std::env::temp_dir().join(format!("rusonic-cue-match-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cue = found(dir.join("album.cue").to_str().unwrap());
        std::fs::write(
            &cue.path,
            "FILE album.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        )
        .unwrap();
        let audio = [
            found(dir.join("album.flac").to_str().unwrap()),
            found(dir.join("otro/album.flac").to_str().unwrap()),
        ];
        let claims = resolve_cues(std::slice::from_ref(&cue), &audio);
        // Solo el audio del MISMO directorio del cue cuenta.
        assert!(claims.contains_key(&dir.join("album.flac")));
        assert!(!claims.contains_key(&dir.join("otro/album.flac")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolve_cues_case_insensitive_fallback_and_deterministic() {
        let path = tmpcue(
            "ci",
            "FILE ALBUM.FLAC BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        );
        let dir = path.parent().unwrap().to_path_buf();
        let audio = [
            found(dir.join("zzz.flac").to_str().unwrap()),
            found(dir.join("Album.flac").to_str().unwrap()),
            found(dir.join("album.flac").to_str().unwrap()),
        ];
        let claims = resolve_cues(&[found(path.to_str().unwrap())], &audio);
        // Sin match exacto, case-insensitive con dos candidatos: gana el
        // primero ordenado por path ("Album.flac" < "album.flac").
        assert_eq!(
            claims.keys().collect::<Vec<_>>(),
            vec![&dir.join("Album.flac").as_path()]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolve_cues_without_audio_is_ignored_silently() {
        let path = tmpcue(
            "noaudio",
            "FILE inexistente.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        );
        let claims = resolve_cues(&[found(path.to_str().unwrap())], &[]);
        assert!(claims.is_empty());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn second_cue_claiming_same_audio_is_ignored() {
        let a = tmpcue(
            "dup-a",
            "FILE album.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        );
        // Segundo cue en el mismo directorio con nombre posterior: gana el
        // primero por path (a.cue < b.cue).
        let dir = a.parent().unwrap().to_path_buf();
        let b = dir.join("zzz.cue");
        std::fs::write(
            &b,
            "FILE album.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        )
        .unwrap();
        let audio = [found(dir.join("album.flac").to_str().unwrap())];
        let claims = resolve_cues(
            &[found(a.to_str().unwrap()), found(b.to_str().unwrap())],
            &audio,
        );
        assert_eq!(claims.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn virtual_tracks_derive_paths_durations_and_fallbacks() {
        let physical = media("/m/A/Album/album.flac", Some(600_000));
        let sheet = parse_str(
            "PERFORMER \"Del cue\"\nGENRE \"Rock\"\nFILE album.flac BINARY\nTRACK 01 AUDIO\n  TITLE \"Uno\"\n  PERFORMER \"Voz\"\n  INDEX 01 00:00:00\nTRACK 02 AUDIO\n  INDEX 01 01:00:00\nTRACK 03 AUDIO\n  INDEX 01 03:30:00\n",
        );
        let tracks = virtual_tracks(&physical, &sheet, &sheet.tracks);
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].path, "/m/A/Album/album.flac#01");
        assert_eq!(tracks[2].path, "/m/A/Album/album.flac#03");
        assert_eq!(
            tracks[0].container.as_deref(),
            Some("/m/A/Album/album.flac")
        );
        assert!(tracks[0].is_virtual());
        assert_eq!(tracks[0].start_ms, Some(0));
        // Duraciones: 1:00 y luego 2:30.
        assert_eq!(tracks[0].duration_ms, Some(60_000));
        assert_eq!(tracks[1].duration_ms, Some(150_000));
        // Última: 600s del físico - 210s de inicio.
        assert_eq!(tracks[2].duration_ms, Some(390_000));
        // Fallbacks: performer del track gana, después hoja, después físico.
        assert_eq!(tracks[0].artist.as_deref(), Some("Voz"));
        assert_eq!(tracks[1].artist.as_deref(), Some("Del cue"));
        // Álbum del físico; año del físico.
        assert_eq!(tracks[0].album.as_deref(), Some("Disco"));
        assert_eq!(tracks[0].year, Some(1990));
        assert_eq!(tracks[0].genre.as_deref(), Some("Rock"));
        assert_eq!(tracks[0].format, "flac");
        assert_eq!(tracks[0].size, 100);
    }

    #[test]
    fn virtual_tracks_without_physical_duration_are_none() {
        let physical = media("/m/x.flac", None);
        let sheet = parse_str(
            "FILE x.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\nTRACK 02 AUDIO\n  INDEX 01 00:10:00\n",
        );
        let tracks = virtual_tracks(&physical, &sheet, &sheet.tracks);
        assert_eq!(tracks[0].duration_ms, Some(10_000));
        assert_eq!(tracks[1].duration_ms, None);
    }
}
