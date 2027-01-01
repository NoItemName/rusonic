//! Parser de cue sheets (escrito a mano, sin dependencias externas).
//! Módulo privado (no forma parte de la fachada).
//!
//! Un `.cue` describe un álbum de un solo archivo de audio grande: cada
//! `TRACK ... AUDIO` más sus `INDEX` definen pistas virtuales. Las líneas
//! desconocidas se ignoran; un cue malformado NUNCA hace panic (se resuelve
//! como hoja parcial o vacía).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use rusonic_core::MediaFile;

use crate::walk;

/// Frames por segundo en un cue (RED BOOK).
const FRAMES_PER_SECOND: u64 = 75;

/// Una pista declarada en el cue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueTrack {
    /// Número de pista (el `TRACK <n>`).
    pub number: u32,
    /// Nombre del FILE declarado cuando se definió la pista (basename);
    /// indica a qué archivo físico pertenece.
    pub file: Option<String>,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i32>,
    /// Offset del INDEX 01 dentro del archivo (ms).
    pub start_ms: u64,
    /// Offset del INDEX 00 (pre-gap), si lo hubiera.
    pub pre_gap_ms: Option<u64>,
    /// ¿Se vio un INDEX 01 o 00? Una pista sin ninguno no tiene ubicación.
    pub start_seen: bool,
    /// ¿Se vio explícitamente INDEX 01? Sin él, el inicio es el de 00.
    pub has_index_01: bool,
}

/// Un cue sheet parseado. Los tags de hoja (los que aparecen antes del
/// primer TRACK) sirven de fallback a todas las pistas.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CueSheet {
    /// Último FILE declarado (basename); aplica a las pistas posteriores.
    pub file_stem: Option<String>,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i32>,
    pub tracks: Vec<CueTrack>,
}

impl CueSheet {
    /// Parsea los bytes de un `.cue`. Tolera BOM, CRLF, comillas simples o
    /// dobles y keywords en cualquier capitalización; los bytes no UTF-8 se
    /// recuperan con lossy (muchos cue son Shift-JIS/Latin-1).
    pub fn parse(bytes: &[u8]) -> Self {
        let text = decode(bytes);
        let mut sheet = CueSheet::default();
        let mut track: Option<CueTrack> = None;
        // Tags de hoja: se guardan hasta ver el primer TRACK.
        let mut sheet_title: Option<String> = None;
        let mut sheet_performer: Option<String> = None;
        let mut sheet_genre: Option<String> = None;
        let mut sheet_year: Option<i32> = None;

        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let (keyword, rest) = split_keyword(line);
            match keyword.as_deref() {
                Some("file") => {
                    if let Some(value) = parse_file_value(rest) {
                        sheet.file_stem = Path::new(&value)
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned());
                    }
                }
                Some("track") => {
                    // Cierra la pista anterior si no tenía INDEX 01.
                    if let Some(done) = track.take() {
                        push_track(&mut sheet, done);
                    }
                    if let Some((number, audio)) = parse_track(rest) {
                        let file = sheet.file_stem.clone();
                        track = Some(CueTrack {
                            number,
                            file,
                            title: None,
                            performer: None,
                            genre: None,
                            year: None,
                            start_ms: 0,
                            pre_gap_ms: None,
                            start_seen: false,
                            has_index_01: false,
                        });
                        if !audio {
                            // TRACK de tipo no AUDIO (MODE1/2352, CDROM...):
                            // se ignora por completo.
                            track = None;
                        }
                    }
                }
                Some("index") => {
                    if let Some((index, ms)) = parse_index(rest) {
                        if let Some(t) = track.as_mut() {
                            match index {
                                0 => {
                                    t.start_seen = true;
                                    if t.pre_gap_ms.is_none() {
                                        t.pre_gap_ms = Some(ms);
                                    }
                                }
                                1 => {
                                    t.start_seen = true;
                                    t.has_index_01 = true;
                                    t.start_ms = ms;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Some("title") => {
                    let value = unquote(rest);
                    match track.as_mut() {
                        Some(t) if t.title.is_none() => t.title = value,
                        Some(_) => {}
                        None => sheet_title = value.or(sheet_title),
                    }
                }
                Some("performer") => {
                    let value = unquote(rest);
                    match track.as_mut() {
                        Some(t) if t.performer.is_none() => t.performer = value,
                        Some(_) => {}
                        None => sheet_performer = value.or(sheet_performer),
                    }
                }
                Some("genre") => {
                    let value = unquote(rest);
                    match track.as_mut() {
                        Some(t) if t.genre.is_none() => t.genre = value,
                        Some(_) => {}
                        None => sheet_genre = value.or(sheet_genre),
                    }
                }
                Some("date") => {
                    let value = unquote(rest).and_then(|v| year_from_date(&v));
                    match track.as_mut() {
                        Some(t) if t.year.is_none() => t.year = value,
                        Some(_) => {}
                        None => sheet_year = value.or(sheet_year),
                    }
                }
                // SONGWRITER, COMPOSER, REM, CATALOG y cualquier otra
                // línea: se ignoran.
                _ => {}
            }
        }
        if let Some(done) = track.take() {
            push_track(&mut sheet, done);
        }
        sheet.title = sheet_title;
        sheet.performer = sheet_performer;
        sheet.genre = sheet_genre;
        sheet.year = sheet_year;
        sheet.tracks.retain(|t| t.start_seen);
        sheet
    }
}

/// Descarta pistas sin ningún INDEX: no tienen ubicación conocida. Sin
/// INDEX 01, el inicio es el del 00 (pre-gap).
fn push_track(sheet: &mut CueSheet, mut track: CueTrack) {
    if !track.start_seen {
        return;
    }
    if !track.has_index_01 {
        track.start_ms = track.pre_gap_ms.unwrap_or(0);
    }
    sheet.tracks.push(track);
}

/// Decodifica bytes de un cue: quita el BOM, prueba UTF-8 estricto y si
/// falla usa lossy.
fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Separa la primera palabra (keyword) del resto de la línea. El keyword
/// se normaliza a minúsculas (son case-insensitive).
fn split_keyword(line: &str) -> (Option<String>, &str) {
    let mut split = line.splitn(2, char::is_whitespace);
    let keyword = split.next().unwrap_or("");
    (
        Some(keyword.to_ascii_lowercase()),
        split.next().unwrap_or("").trim(),
    )
}

/// Valor entre comillas simples o dobles (opcionales); sin comillas, el
/// resto de la línea sin espacios sobrantes.
fn unquote(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        let first = bytes[0];
        let last = bytes[value.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return Some(value[1..value.len() - 1].to_owned());
        }
    }
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Nombre del archivo declarado en una línea FILE: el primer token entre
/// comillas (con o sin espacios dentro) o hasta el primer espacio si no
/// hay comillas. Se descarta el encoding final (`BINARY`/`MOTIF...`).
fn parse_file_value(rest: &str) -> Option<String> {
    let rest = rest.trim();
    if rest.starts_with('"') || rest.starts_with('\'') {
        let quote = rest.as_bytes()[0];
        // Cerrar en la primera coma del mismo tipo.
        let end = rest[1..].find(quote as char)? + 1;
        let value = &rest[1..end];
        if value.is_empty() {
            None
        } else {
            Some(value.to_owned())
        }
    } else {
        let mut parts = rest.split_whitespace();
        let first = parts.next()?;
        if first.is_empty() {
            None
        } else {
            Some(first.to_owned())
        }
    }
}

/// `TRACK <n> AUDIO` -> (n, es_audio). Tipo distinto de AUDIO: ignorar.
fn parse_track(rest: &str) -> Option<(u32, bool)> {
    let mut parts = rest.split_whitespace();
    let number = parts.next()?.parse().ok()?;
    let kind = parts.next()?.to_ascii_uppercase();
    Some((number, kind == "AUDIO"))
}

/// `INDEX <mm>:<ss>:<ff>` -> (número de índice, ms). Frames de 75/s.
fn parse_index(rest: &str) -> Option<(u32, u64)> {
    let mut parts = rest.split_whitespace();
    let number: u32 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    let fields: Vec<&str> = time.split(':').collect();
    if fields.len() != 3 {
        return None;
    }
    let mm: u64 = fields[0].parse().ok()?;
    let ss: u64 = fields[1].parse().ok()?;
    let ff: u64 = fields[2].parse().ok()?;
    let frames = (mm * 60 + ss).saturating_mul(FRAMES_PER_SECOND) + ff;
    let ms = frames.saturating_mul(1000) / FRAMES_PER_SECOND;
    Some((number, ms))
}

/// DATE -> year: primeros 4 dígitos numéricos del valor.
fn year_from_date(value: &str) -> Option<i32> {
    let digits: String = value
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(4)
        .collect();
    if digits.len() == 4 {
        digits.parse().ok()
    } else {
        None
    }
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

/// Lo que el scanner indexa como pistas virtuales de un archivo físico.
#[derive(Debug, Clone)]
pub struct CueClaim {
    /// El archivo físico encontrado por el walk.
    pub file: walk::FoundFile,
    pub sheet: CueSheet,
    pub tracks: Vec<CueTrack>,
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
    fn minimal_cue() {
        let sheet = CueSheet::parse(b"FILE \"a.flac\" BINARY\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 04:00:00\n");
        assert_eq!(sheet.file_stem.as_deref(), Some("a.flac"));
        assert_eq!(sheet.tracks.len(), 2);
        assert_eq!(sheet.tracks[0].start_ms, 0);
        // 4:00 = 240s = 18000 frames -> 240000 ms.
        assert_eq!(sheet.tracks[1].start_ms, 240_000);
    }

    #[test]
    fn quoted_values_single_and_double() {
        let sheet = parse_str(
            "TITLE \"Con comillas\"\nPERFORMER 'Otro'\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        );
        assert_eq!(sheet.title.as_deref(), Some("Con comillas"));
        assert_eq!(sheet.performer.as_deref(), Some("Otro"));
    }

    #[test]
    fn bom_and_crlf() {
        let sheet =
            parse_str("\u{feff}FILE a.flac BINARY\r\nTRACK 01 AUDIO\r\n  INDEX 01 01:00:00\r\n");
        assert_eq!(sheet.file_stem.as_deref(), Some("a.flac"));
        assert_eq!(sheet.tracks.len(), 1);
        assert_eq!(sheet.tracks[0].start_ms, 60_000);
    }

    #[test]
    fn keywords_are_case_insensitive() {
        let sheet = parse_str("file a.flac binary\nTrack 01 audio\n  index 01 00:02:00\n");
        assert_eq!(sheet.file_stem.as_deref(), Some("a.flac"));
        assert_eq!(sheet.tracks.len(), 1);
        assert_eq!(sheet.tracks[0].start_ms, 2_000);
    }

    #[test]
    fn index_00_is_pre_gap_and_used_when_no_01() {
        let sheet = parse_str("FILE a.flac BINARY\nTRACK 01 AUDIO\n  INDEX 00 00:02:00\n");
        // Sin INDEX 01 pero con 00: se usa 00 como inicio.
        assert_eq!(sheet.tracks.len(), 1);
        assert_eq!(sheet.tracks[0].pre_gap_ms, Some(2_000));
        assert_eq!(sheet.tracks[0].start_ms, 2_000);
        // Con ambos: 00 es pre-gap y 01 manda.
        let sheet = parse_str(
            "FILE a.flac BINARY\nTRACK 01 AUDIO\n  INDEX 00 00:02:00\n  INDEX 01 00:05:00\n",
        );
        assert_eq!(sheet.tracks[0].pre_gap_ms, Some(2_000));
        assert_eq!(sheet.tracks[0].start_ms, 5_000);
    }

    #[test]
    fn non_audio_tracks_are_ignored() {
        let sheet = parse_str(
            "FILE a.bin BINARY\nTRACK 01 MODE1/2352\n  INDEX 01 00:00:00\nTRACK 02 CDROM\n",
        );
        assert!(sheet.tracks.is_empty());
    }

    #[test]
    fn multiple_files_assign_tracks_to_last_file() {
        let sheet = parse_str(
            "FILE d1.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\nFILE d2.flac BINARY\nTRACK 02 AUDIO\n  INDEX 01 00:00:00\n",
        );
        assert_eq!(sheet.file_stem.as_deref(), Some("d2.flac"));
        assert_eq!(sheet.tracks[0].file.as_deref(), Some("d1.flac"));
        assert_eq!(sheet.tracks[1].file.as_deref(), Some("d2.flac"));
    }

    #[test]
    fn rem_catalog_and_unknown_lines_are_ignored() {
        let sheet = parse_str(
            "REM This is a comment\nCATALOG 1234567890\nFILE a.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        );
        assert_eq!(sheet.tracks.len(), 1);
    }

    #[test]
    fn date_takes_first_four_digits() {
        let sheet =
            parse_str("DATE 1997-01-02\nFILE a.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n");
        assert_eq!(sheet.year, Some(1997));
        // Basura: sin 4 dígitos no hay year.
        let sheet = parse_str("DATE no hay fechas\nTITLE x\n");
        assert_eq!(sheet.year, None);
    }

    #[test]
    fn non_utf8_bytes_are_lossy_not_panic() {
        // "Café" en Latin-1: bytes inválidos UTF-8.
        let sheet = CueSheet::parse(
            b"TITLE Caf\xe9\nFILE a.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
        );
        assert!(sheet.title.is_some());
        assert_eq!(sheet.tracks.len(), 1);
    }

    #[test]
    fn empty_or_malformed_cues_do_not_panic() {
        assert!(CueSheet::parse(b"").tracks.is_empty());
        assert!(CueSheet::parse(b"\x00\x01\x02 garbage").tracks.is_empty());
        // TRACK sin INDEX: no tiene ubicación, se descarta.
        let sheet = parse_str("FILE a.flac BINARY\nTRACK 01 AUDIO\n");
        assert!(sheet.tracks.is_empty());
        // INDEX malformado: no panic.
        let sheet = parse_str("FILE a.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 xx\n");
        assert!(sheet.tracks.is_empty());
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
