//! Parser mínimo de playlists .m3u/.m3u8 para el import desde la web UI.
//!
//! Devuelve solo paths, uno por línea, en orden y con duplicados: se ignoran
//! las líneas vacías y todas las que empiezan con `#` (comentarios, y las
//! cabeceras `#EXTM3U`/`#EXTINF`, que nunca son paths). El UTF-8 inválido no
//! paniquea: el contenido se recupera por línea con `from_utf8_lossy` (un
//! path mal recuperado simplemente no va a resolver en la biblioteca). El
//! nombre sugerido de la playlist sale del archivo subido, fuera del parser
//! (ver [`suggest_name`]).

use std::path::Path;

/// BOM UTF-8 al inicio del archivo (los editores de Windows lo agregan).
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Parsea el contenido de un archivo m3u/m3u8 y devuelve los paths en orden.
pub(crate) fn parse_m3u(data: &[u8]) -> Vec<String> {
    let data = data.strip_prefix(BOM).unwrap_or(data);
    String::from_utf8_lossy(data)
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// Nombre sugerido para la playlist a partir del filename subido: el stem
/// (sin directorio ni extensión), sin espacios de los bordes. Si no queda
/// nada útil, "Importada".
pub(crate) fn suggest_name(filename: &str) -> String {
    let stem = Path::new(filename)
        .file_stem()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let stem = stem.trim();
    if stem.is_empty() {
        "Importada".to_owned()
    } else {
        stem.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_has_no_paths() {
        assert_eq!(parse_m3u(b""), Vec::<String>::new());
        assert_eq!(parse_m3u(b"\n\r\n  \n"), Vec::<String>::new());
    }

    #[test]
    fn header_and_comments_are_ignored() {
        let data = b"#EXTM3U\n# un comentario\n#EXTINF:123,Artista - Canci\xC3\xB3n\n";
        assert_eq!(parse_m3u(data), Vec::<String>::new());
    }

    #[test]
    fn extinf_is_skipped_but_its_path_is_kept() {
        let data = b"#EXTM3U\n#EXTINF:123,Artista - Canci\xC3\xB3n\n/m/a.mp3\n";
        assert_eq!(parse_m3u(data), ["/m/a.mp3".to_string()]);
    }

    #[test]
    fn spaces_and_weird_chars_belong_to_the_path() {
        let data = b"/m/con espacion.mp3\n/m/l'\xC3\xA9t\xC3\xA9 & \"co\" 100%+.mp3\n";
        assert_eq!(
            parse_m3u(data),
            [
                "/m/con espacion.mp3".to_string(),
                "/m/l'\u{e9}t\u{e9} & \"co\" 100%+.mp3".to_string()
            ]
        );
    }

    #[test]
    fn crlf_and_bom_are_handled() {
        let data = b"\xef\xbb\xbf#EXTM3U\r\n/m/a.mp3\r\n/m/b.mp3\r\n";
        assert_eq!(
            parse_m3u(data),
            ["/m/a.mp3".to_string(), "/m/b.mp3".to_string()]
        );
    }

    #[test]
    fn order_and_duplicates_are_preserved() {
        let data = b"/m/b.mp3\n/m/a.mp3\n/m/b.mp3\n";
        assert_eq!(
            parse_m3u(data),
            [
                "/m/b.mp3".to_string(),
                "/m/a.mp3".to_string(),
                "/m/b.mp3".to_string()
            ]
        );
    }

    #[test]
    fn invalid_utf8_does_not_panic() {
        // Bytes inválidos en una línea: se recuperan con lossy, no paniquea.
        let paths = parse_m3u(b"/m/ok.mp3\n/m/\xff\xfe roto.mp3\n");
        assert_eq!(paths[0], "/m/ok.mp3");
        assert_eq!(paths.len(), 2);
    }

    #[test]
    fn suggested_name_comes_from_the_filename() {
        assert_eq!(suggest_name("Mix de la semana.m3u"), "Mix de la semana");
        assert_eq!(suggest_name("rock.m3u8"), "rock");
        assert_eq!(suggest_name("/tmp/dir/otro.m3u"), "otro");
    }

    #[test]
    fn suggested_name_falls_back_when_there_is_nothing() {
        // ".m3u" solo-extensión: file_stem devuelve ".m3u" (Rust no lo
        // trata como extensión), así que se usa tal cual.
        assert_eq!(suggest_name(".m3u"), ".m3u");
        assert_eq!(suggest_name(""), "Importada");
        assert_eq!(suggest_name("   "), "Importada");
    }
}
