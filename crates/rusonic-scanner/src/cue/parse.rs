//! Parser puro de cue sheets (escrito a mano, sin dependencias externas).
//! Sin I/O ni conocimiento del walk: solo convierte bytes en `CueSheet`.

use std::path::Path;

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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(text: &str) -> CueSheet {
        CueSheet::parse(text.as_bytes())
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
}
