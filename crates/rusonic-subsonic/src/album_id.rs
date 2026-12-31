//! Id de álbum: `album:<artista>/<nombre>`, los dos componentes de
//! `Db::album_key` con percent-encoding.
//!
//! Solo quedan sin escapar las letras y números ASCII y `-`, `.`, `_`, `~`,
//! así que la '/' es siempre el separador. El prefijo lo distingue de los
//! otros ids: un path de pista empieza con '/' y uno de carpeta, con su hash
//! en hexadecimal. Para el cliente es un texto opaco.

use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

const PREFIX: &str = "album:";
const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Id del álbum `(artista, nombre)`.
pub(crate) fn encode((artist, name): (&str, &str)) -> String {
    let artist = utf8_percent_encode(artist, ESCAPED);
    let name = utf8_percent_encode(name, ESCAPED);
    format!("{PREFIX}{artist}/{name}")
}

/// `(artista, nombre)` de un id de [`encode`]; None si no puede ser uno.
pub(crate) fn decode(id: &str) -> Option<(String, String)> {
    let (artist, name) = id.strip_prefix(PREFIX)?.split_once('/')?;
    let part = |s| Some(percent_decode_str(s).decode_utf8().ok()?.into_owned());
    let (artist, name) = (part(artist)?, part(name)?);
    // Cada álbum tiene un solo id: no valen un escape a medias o de más.
    (encode((&artist, &name)) == id).then_some((artist, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_reversible_and_distinct() {
        let parts = [
            "",
            "Queen",
            "Greatest Hits",
            "AC/DC",
            "/",
            "//",
            "100%",
            "%2F",
            "%",
            "Rock & Roll",
            "a+b=c?d#e",
            "\"comillas\" 'simples' <xml>",
            "Éxitos de Ñandú",
            "日本語 🎵",
            "a:b",
            "al-Andalus",
            "album:x/y",
            " espacios ",
            "línea\nnueva\0",
        ];
        let mut ids = std::collections::BTreeSet::new();
        for artist in parts {
            for name in parts {
                let id = encode((artist, name));
                assert_eq!(decode(&id), Some((artist.into(), name.into())), "{id}");
                assert!(id.starts_with("album:"), "{id}");
                // Nada que un cliente o una URL puedan alterar.
                let safe = |c: char| c.is_ascii_alphanumeric() || "-._~%/:".contains(c);
                assert!(id.chars().all(safe), "{id}");
                assert!(ids.insert(id), "repetido: {artist:?} {name:?}");
            }
        }
        // Con un separador sin escapar, estos dos serían "A/B/C".
        assert_ne!(encode(("A/B", "C")), encode(("A", "B/C")));
        // Formato fijo: si cambia, los clientes pierden lo que guardaron.
        let id = encode(("AC/DC", "Back in Black"));
        assert_eq!(id, "album:AC%2FDC/Back%20in%20Black");
    }

    #[test]
    fn malformed_ids_are_rejected() {
        for id in [
            "",
            "album:",
            "album:Queen",
            "Queen/Jazz",
            "al-Jazz",
            "/m/Queen/Jazz/1.mp3",
            "cbf29ce484222325:Queen/Jazz",
            // Más de un separador.
            "album:AC/DC/Back",
            // Escapes incompletos, en minúsculas, innecesarios o faltantes.
            "album:Queen/100%",
            "album:Queen/%2",
            "album:Queen/%zz",
            "album:AC%2fDC/Back",
            "album:%51ueen/Jazz",
            "album:Queen/Greatest Hits",
            "album:Queen/Éxitos",
            // Bytes que no son UTF-8.
            "album:%FF/%FF",
        ] {
            assert_eq!(decode(id), None, "{id}");
        }
    }
}
