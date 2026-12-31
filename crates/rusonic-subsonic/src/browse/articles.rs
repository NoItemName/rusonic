//! Artículos ignorados ("The", "Los"...), nombres de ordenación e iniciales
//! del índice de artistas.

use std::collections::BTreeMap;

use crate::SubsonicState;

use super::ids::{dir_id, folder_id};

/// Default del ajuste `ignoredArticles` cuando la DB no lo define (o no se
/// puede leer): el mismo set que usa el reference.
const DEFAULT_IGNORED_ARTICLES: &str = "The El La Los Las Le Les";

/// Artículos ignorados al indexar y ordenar artistas, desde la config
/// `ignoredArticles` de la DB (lista separada por espacios). Si la lectura
/// falla o está vacía, vale el default.
pub(crate) async fn ignored_articles(state: &SubsonicState) -> Vec<String> {
    let value = state
        .db
        .setting("ignoredArticles")
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| DEFAULT_IGNORED_ARTICLES.to_string());
    value.split_whitespace().map(str::to_string).collect()
}

/// Nombre sin el artículo inicial: "The Beatle" -> "Beatle", "Los abuelos"
/// -> "abuelos". Un nombre que ES solo un artículo queda como está.
/// `articles` viene de la config `ignoredArticles` de la DB.
pub(crate) fn sort_name<'a>(name: &'a str, articles: &[String]) -> &'a str {
    match name.split_once(char::is_whitespace) {
        Some((first, rest)) if articles.iter().any(|a| a.eq_ignore_ascii_case(first)) => {
            rest.trim_start()
        }
        _ => name,
    }
}

/// Primera letra del índice (mayúscula) o '#' si no es alfabética. Los
/// acentos se colapsan a su letra base ("Álex" -> A) y el caso no importa:
/// así los artistas con la misma inicial quedan en un único índice. El
/// artículo inicial se ignora ("Los abuelos" indexa bajo A).
pub(crate) fn initial(name: &str, articles: &[String]) -> char {
    let c = sort_name(name, articles).chars().next().unwrap_or('#');
    let lower = c.to_lowercase().next().unwrap_or(c);
    match lower {
        'á' | 'à' | 'ã' | 'ä' | 'â' | 'å' => 'A',
        'é' | 'è' | 'ê' | 'ë' => 'E',
        'í' | 'ì' | 'î' | 'ï' => 'I',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'O',
        'ú' | 'ù' | 'û' | 'ü' => 'U',
        'ñ' => 'N',
        'ç' => 'C',
        'a'..='z' => c.to_ascii_uppercase(),
        _ => '#',
    }
}

/// Carpeta común (ruta relativa) de un conjunto de pistas: los directorios
/// compartidos por todas. Vacía si están sueltas en la raíz.
pub(crate) fn common_dir(rels: &[String]) -> String {
    let mut common: Option<Vec<&str>> = None;
    for rel in rels {
        let comps: Vec<&str> = rel.split('/').collect();
        let dirs = &comps[..comps.len().saturating_sub(1)];
        let next = match common {
            None => dirs.to_vec(),
            Some(prev) => prev
                .into_iter()
                .zip(dirs)
                .take_while(|(a, b)| a == *b)
                .map(|(a, _)| a)
                .collect(),
        };
        common = Some(next);
    }
    common.unwrap_or_default().join("/")
}

/// Para un artista: la raíz con más pistas suyas (empate: la primera por
/// nombre) y el id de directorio de la carpeta común de esas pistas.
pub(crate) fn pick_artist_dir(roots: &BTreeMap<String, Vec<String>>) -> Option<String> {
    let mut best: Option<(&String, &Vec<String>)> = None;
    for (root, rels) in roots {
        let better = match best {
            None => true,
            Some((_, b)) => rels.len() > b.len(),
        };
        if better {
            best = Some((root, rels));
        }
    }
    best.map(|(root, rels)| dir_id(&folder_id(root), &common_dir(rels)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_articles() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn initial_is_uppercase_letter_or_hash() {
        let a = no_articles();
        assert_eq!(initial("queen", &a), 'Q');
        assert_eq!(initial("10cc", &a), '#');
        assert_eq!(initial("", &a), '#');
    }

    #[test]
    fn initial_folds_accents_and_case() {
        let a = no_articles();
        assert_eq!(initial("Álex", &a), 'A');
        assert_eq!(initial("ábaco", &a), 'A');
        assert_eq!(initial("Ñandubay", &a), 'N');
        assert_eq!(initial("a-ha", &a), 'A');
        assert_eq!(initial("Ü", &a), 'U');
        assert_eq!(initial("+44", &a), '#');
    }

    #[test]
    fn sort_name_skips_leading_article() {
        let a: Vec<String> = ["The", "El", "Los", "Les"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(sort_name("The Beatle", &a), "Beatle");
        assert_eq!(sort_name("los abuelos", &a), "abuelos");
        assert_eq!(sort_name("Les Misérables", &a), "Misérables");
        // Sin artículo no toca nada; un nombre que ES un artículo queda.
        assert_eq!(sort_name("Queen", &a), "Queen");
        assert_eq!(sort_name("The", &a), "The");
        // La lista viene de la DB: sin configuración, no se ignora nada.
        assert_eq!(sort_name("The Beatle", &no_articles()), "The Beatle");
    }

    #[test]
    fn common_dir_is_shared_directory_prefix() {
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            common_dir(&v(&["Queen/A/01.mp3", "Queen/B/02.mp3"])),
            "Queen"
        );
        assert_eq!(common_dir(&v(&["Queen/A/01.mp3"])), "Queen/A");
        assert_eq!(common_dir(&v(&["x.mp3", "Queen/A/01.mp3"])), "");
        assert_eq!(common_dir(&v(&[])), "");
    }

    #[test]
    fn pick_artist_dir_prefers_root_with_most_tracks() {
        let mut roots = BTreeMap::new();
        roots.insert("/a".to_string(), vec!["Q/1.mp3".to_string()]);
        roots.insert(
            "/b".to_string(),
            vec!["Q/X/1.mp3".to_string(), "Q/X/2.mp3".to_string()],
        );
        let got = pick_artist_dir(&roots).unwrap();
        assert_eq!(got, dir_id(&folder_id("/b"), "Q/X"));
        assert_eq!(pick_artist_dir(&BTreeMap::new()), None);
    }
}
