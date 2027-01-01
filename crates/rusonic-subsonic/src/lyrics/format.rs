//! Formato de la letra para cada endpoint: texto plano para el legacy
//! `getLyrics`, líneas estructuradas (con tiempos) para
//! `getLyricsBySongId`.

use crate::document::Node;
use crate::lyrics::local::strip_lrc_tags;
use crate::lyrics::LyricsContent;

/// Texto para `getLyrics`: la plana si existe; si no, la sincronizada
/// sin sus marcas de tiempo (el formato legacy no tiene tiempos).
pub(crate) fn legacy_text(content: &LyricsContent) -> String {
    if let Some(plain) = &content.plain {
        return plain.clone();
    }
    match &content.synced {
        Some(synced) => strip_lrc_tags(synced).trim().to_string(),
        None => String::new(),
    }
}

/// Una línea sincronizada: inicio en ms y texto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TimedLine {
    pub start_ms: u64,
    pub text: String,
}

/// Parsea las marcas `[mm:ss.xx]` de una letra LRC. Una línea puede
/// llevar varias marcas (el texto vale para todas). Las líneas sin
/// marca válida (metadatos `[ti:]`, `[ar:]`…) se ignoran, salvo
/// `[offset:+ms]`, que desplaza todos los tiempos.
pub(crate) fn parse_synced_lines(synced: &str) -> Vec<TimedLine> {
    let offset_ms = synced
        .lines()
        .find_map(|line| parse_offset_tag(line.trim()));
    let mut lines = Vec::new();
    for line in synced.lines() {
        let (starts, text) = split_leading_timestamps(line);
        let text = text.trim();
        for start_ms in starts {
            lines.push(TimedLine {
                start_ms: apply_offset(start_ms, offset_ms),
                text: text.to_string(),
            });
        }
    }
    lines.sort_by_key(|line| line.start_ms);
    lines.dedup();
    lines
}

fn apply_offset(start_ms: u64, offset_ms: Option<i64>) -> u64 {
    match offset_ms {
        Some(offset) => (start_ms as i64 + offset).max(0) as u64,
        None => start_ms,
    }
}

/// `[offset:123]` / `[offset:-500]` al inicio de cualquier línea.
fn parse_offset_tag(line: &str) -> Option<i64> {
    let inner = line.strip_prefix("[offset:")?.strip_suffix(']')?;
    inner.trim().parse::<i64>().ok()
}

/// Separa las marcas `[mm:ss.xx]` pegadas al inicio de la línea del
/// texto que sigue. Sin ninguna marca válida devuelve lista vacía.
fn split_leading_timestamps(line: &str) -> (Vec<u64>, &str) {
    let mut rest = line.trim_start();
    let mut starts = Vec::new();
    while let Some(after) = rest.strip_prefix('[') {
        let Some(close) = after.find(']') else { break };
        let Some(start_ms) = parse_timestamp(&after[..close]) else {
            break;
        };
        starts.push(start_ms);
        rest = after[close + 1..].trim_start();
    }
    (starts, rest)
}

/// `mm:ss`, `mm:ss.x`, `mm:ss.xx` o `mm:ss.xxx` → ms. `None` si no es
/// un timestamp (metadatos, texto común).
fn parse_timestamp(tag: &str) -> Option<u64> {
    let (minutes, seconds) = tag.split_once(':')?;
    let minutes: u64 = minutes.trim().parse().ok()?;
    let (whole, fraction) = match seconds.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (seconds, ""),
    };
    if whole.is_empty() || whole.len() > 2 || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds: u64 = whole.parse().ok()?;
    if seconds >= 60 || fraction.len() > 3 {
        return None;
    }
    // La fracción es decimal de segundo: `.5` = 500 ms, `.05` = 50 ms.
    let mut millis = fraction.to_string();
    while millis.len() < 3 {
        millis.push('0');
    }
    let fraction_ms: u64 = millis.parse().ok()?;
    Some((minutes * 60 + seconds) * 1000 + fraction_ms)
}

/// Nodo `structuredLyrics` para `getLyricsBySongId`. Con letra
/// sincronizada, cada línea lleva `start`/`end` en ms; con solo plana,
/// líneas sin tiempos. Sin letra: nodo vacío.
pub(crate) fn structured_lyrics_node(
    content: &LyricsContent,
    artist: &str,
    title: &str,
    duration_ms: Option<u64>,
) -> Node {
    let node = Node::new().attr("artist", artist).attr("title", title);
    if let Some(synced) = &content.synced {
        let lines = parse_synced_lines(synced);
        if !lines.is_empty() {
            return node.list("line", timed_line_nodes(&lines, duration_ms));
        }
    }
    match &content.plain {
        Some(plain) => node.list(
            "line",
            plain.lines().map(|text| Node::new().text(text.to_string())),
        ),
        None => node,
    }
}

/// Nodos `line` con `start` y `end`: el fin de una línea es el inicio
/// de la siguiente; el de la última, el fin de la pista (o 5 s si no
/// se conoce).
fn timed_line_nodes(lines: &[TimedLine], duration_ms: Option<u64>) -> Vec<Node> {
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let end_ms = match lines.get(index + 1) {
                Some(next) => next.start_ms,
                None => duration_ms
                    .filter(|duration| *duration > line.start_ms)
                    .unwrap_or_else(|| line.start_ms + 5000),
            };
            Node::new()
                .attr("start", line.start_ms)
                .attr("end", end_ms)
                .text(line.text.clone())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::xml_of;

    fn content(plain: Option<&str>, synced: Option<&str>) -> LyricsContent {
        LyricsContent {
            plain: plain.map(str::to_string),
            synced: synced.map(str::to_string),
        }
    }

    #[test]
    fn legacy_text_prefers_plain() {
        assert_eq!(
            legacy_text(&content(Some("plana"), Some("[00:01.00]sync"))),
            "plana"
        );
    }

    #[test]
    fn legacy_text_strips_synced_when_no_plain() {
        let got = legacy_text(&content(None, Some("[00:01.00]hola\n[00:02.00]mundo\n")));
        assert_eq!(got, "hola\nmundo");
    }

    #[test]
    fn legacy_text_empty_without_any_text() {
        assert_eq!(legacy_text(&content(None, None)), "");
    }

    #[test]
    fn parse_synced_lines_reads_timestamps_and_skips_metadata() {
        let raw = "[ti:Tema]\n[ar:Artista]\n[00:01.50]hola\n[02:03]mundo\nlínea sin marca";
        assert_eq!(
            parse_synced_lines(raw),
            [
                TimedLine {
                    start_ms: 1500,
                    text: "hola".into()
                },
                TimedLine {
                    start_ms: 123_000,
                    text: "mundo".into()
                },
            ]
        );
    }

    #[test]
    fn parse_synced_lines_expands_multiple_timestamps_on_one_line() {
        let raw = "[00:01.00][00:10.00]estribillo";
        assert_eq!(
            parse_synced_lines(raw),
            [
                TimedLine {
                    start_ms: 1000,
                    text: "estribillo".into()
                },
                TimedLine {
                    start_ms: 10_000,
                    text: "estribillo".into()
                },
            ]
        );
    }

    #[test]
    fn parse_synced_lines_fraction_is_decimal_of_a_second() {
        for (tag, expected) in [("00:01.5", 1500), ("00:01.05", 1050), ("00:01.005", 1005)] {
            let lines = parse_synced_lines(&format!("[{tag}]x"));
            assert_eq!(lines[0].start_ms, expected, "{tag}");
        }
    }

    #[test]
    fn parse_synced_lines_applies_offset_tag() {
        let raw = "[offset:-500]\n[00:01.00]hola";
        assert_eq!(parse_synced_lines(raw)[0].start_ms, 500);
        // Un offset que empuja antes de cero se clampea a 0.
        let raw = "[offset:-5000]\n[00:01.00]hola";
        assert_eq!(parse_synced_lines(raw)[0].start_ms, 0);
    }

    #[test]
    fn parse_synced_lines_sorts_and_dedups() {
        let raw = "[00:10.00]b\n[00:01.00]a\n[00:10.00]b";
        assert_eq!(
            parse_synced_lines(raw),
            [
                TimedLine {
                    start_ms: 1000,
                    text: "a".into()
                },
                TimedLine {
                    start_ms: 10_000,
                    text: "b".into()
                },
            ]
        );
    }

    #[test]
    fn parse_timestamp_rejects_non_timestamps() {
        for tag in ["ti:Tema", "00:75.00", "aa:bb", "00:01.1234", ":30", "12"] {
            assert_eq!(parse_timestamp(tag), None, "{tag}");
        }
        assert_eq!(parse_timestamp("01:30"), Some(90_000));
    }

    #[test]
    fn structured_node_with_synced_lines_carries_start_and_end() {
        let lyrics = content(None, Some("[00:01.00]hola\n[00:03.00]mundo"));
        let xml = xml_of(
            "structuredLyrics",
            &structured_lyrics_node(&lyrics, "A", "T", Some(5000)),
        );
        assert_eq!(
            xml,
            r#"<structuredLyrics artist="A" title="T"><line start="1000" end="3000">hola</line><line start="3000" end="5000">mundo</line></structuredLyrics>"#
        );
    }

    #[test]
    fn structured_node_last_line_falls_back_to_five_seconds() {
        let lyrics = content(None, Some("[00:01.00]hola"));
        let xml = xml_of(
            "structuredLyrics",
            &structured_lyrics_node(&lyrics, "A", "T", None),
        );
        assert!(
            xml.contains(r#"<line start="1000" end="6000">hola</line>"#),
            "{xml}"
        );
        // Una duración ya pasada no acorta la línea.
        let xml = xml_of(
            "structuredLyrics",
            &structured_lyrics_node(&lyrics, "A", "T", Some(500)),
        );
        assert!(xml.contains(r#"end="6000""#), "{xml}");
    }

    #[test]
    fn structured_node_with_plain_only_has_lines_without_times() {
        let lyrics = content(Some("hola\nmundo"), None);
        let xml = xml_of(
            "structuredLyrics",
            &structured_lyrics_node(&lyrics, "A", "T", Some(5000)),
        );
        assert_eq!(
            xml,
            r#"<structuredLyrics artist="A" title="T"><line>hola</line><line>mundo</line></structuredLyrics>"#
        );
    }

    #[test]
    fn structured_node_without_text_is_empty() {
        let xml = xml_of(
            "structuredLyrics",
            &structured_lyrics_node(&content(None, None), "A", "T", None),
        );
        assert_eq!(xml, r#"<structuredLyrics artist="A" title="T"/>"#);
    }

    #[test]
    fn structured_node_synced_without_valid_lines_falls_back_to_plain() {
        let lyrics = content(Some("plana"), Some("[ti:solo metadatos]"));
        let xml = xml_of(
            "structuredLyrics",
            &structured_lyrics_node(&lyrics, "A", "T", None),
        );
        assert_eq!(
            xml,
            r#"<structuredLyrics artist="A" title="T"><line>plana</line></structuredLyrics>"#
        );
    }
}
