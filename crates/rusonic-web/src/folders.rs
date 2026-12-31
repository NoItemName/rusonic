//! Filtro por carpeta de música: `?folder=<id>` en las páginas de navegación.
//!
//! El id es un hash de la raíz: estable entre reinicios y sin mostrar la ruta.
//! Un id desconocido (un favorito viejo del navegador) equivale a todas las
//! carpetas, con un aviso.

use std::path::{Component, Path, PathBuf};

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::Uri;
use axum::response::Response;

use crate::access::visible_roots;
use crate::handlers::internal;
use crate::WebState;

/// Parámetro de la URL.
const PARAM: &str = "folder";

/// Filtro elegido en la URL y lo que las plantillas necesitan para mostrarlo.
#[derive(Debug, Default)]
pub(crate) struct FolderFilter {
    /// Raíz elegida (ver [`crate::Library::folders`]); None si son todas.
    pub root: Option<String>,
    /// Scope SQL efectivo: None = todas (admin sin filtro); el filtro elegido
    /// o, si no hay, las raíces asignadas al usuario.
    pub scope: Option<String>,
    /// Scope de acceso del usuario sin aplicar el filtro de la URL: None para
    /// admin, `Some("")` para un usuario sin carpetas asignadas.
    pub access: Option<String>,
    /// Lo que se agrega a un link para conservar el filtro (puede ser vacío).
    pub query: String,
    /// Opciones del control. Vacías con una sola carpeta: no hay qué filtrar.
    pub options: Vec<FolderOption>,
    /// La URL pide una carpeta que no existe.
    pub unknown: bool,
}

/// Una opción del control: un link a la misma página con otra carpeta.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FolderOption {
    pub id: String,
    pub name: String,
    pub href: String,
    pub current: bool,
}

impl FromRequestParts<WebState> for FolderFilter {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &WebState) -> Result<Self, Response> {
        let user = parts.extensions.get::<rusonic_core::User>();
        let roots = match user {
            Some(user) => visible_roots(state, user).await.map_err(|_| internal())?,
            None => state.library.folders(),
        };
        let access = match user {
            Some(user) if !user.admin => Some(rusonic_db::scope(&roots)),
            _ => None,
        };
        Ok(FolderFilter::with_access(roots, &parts.uri, access))
    }
}

impl FolderFilter {
    #[cfg(test)]
    fn new(roots: Vec<String>, uri: &Uri) -> FolderFilter {
        FolderFilter::with_access(roots, uri, None)
    }

    fn with_access(roots: Vec<String>, uri: &Uri, access: Option<String>) -> FolderFilter {
        if roots.len() < 2 {
            return FolderFilter {
                scope: access.clone(),
                access,
                ..FolderFilter::default()
            };
        }
        let (asked, others): (Vec<_>, Vec<_>) =
            form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
                .partition(|(key, _)| key == PARAM);
        // La misma página, con los demás parámetros y la carpeta `id`.
        let href = |id: Option<&str>| {
            let mut query = form_urlencoded::Serializer::new(String::new());
            query.extend_pairs(&others);
            if let Some(id) = id {
                query.append_pair(PARAM, id);
            }
            let query = query.finish();
            let mark = if query.is_empty() { "" } else { "?" };
            format!("{}{mark}{query}", uri.path())
        };
        // Vacío es lo mismo que ausente.
        let asked = asked.first().map(|(_, id)| id.as_ref()).unwrap_or_default();
        let ids: Vec<String> = roots.iter().map(|root| folder_id(root)).collect();
        let chosen = ids.iter().position(|id| id == asked);

        let mut options = vec![FolderOption {
            id: "all".into(),
            name: "Todas".into(),
            href: href(None),
            current: chosen.is_none(),
        }];
        for ((i, id), name) in ids.iter().enumerate().zip(names(&roots)) {
            options.push(FolderOption {
                id: id.clone(),
                name,
                href: href(Some(id)),
                current: chosen == Some(i),
            });
        }
        let root = chosen.map(|i| roots[i].clone());
        let scope = root.clone().or_else(|| access.clone());
        FolderFilter {
            root,
            scope,
            access,
            query: chosen.map_or(String::new(), |i| format!("?{PARAM}={}", ids[i])),
            options,
            unknown: chosen.is_none() && !asked.is_empty(),
        }
    }
}

/// Id de una carpeta en la URL: FNV-1a de 64 bits de su raíz, en hex.
fn folder_id(root: &str) -> String {
    format!("{:016x}", crate::fnv1a(root.as_bytes()))
}

/// Nombre visible de cada carpeta: el último componente de su ruta, más los
/// anteriores que hagan falta para distinguirla de las otras.
fn names(roots: &[String]) -> Vec<String> {
    let name = |(i, root): (usize, &String)| {
        let parts: Vec<Component> = Path::new(root).components().collect();
        (0..parts.len())
            .rev()
            .map(|from| parts[from..].iter().collect::<PathBuf>())
            .find(|suffix| {
                let mut others = roots.iter().enumerate().filter(|(j, _)| *j != i);
                !others.any(|(_, other)| Path::new(other).ends_with(suffix))
            })
            .map_or_else(|| root.clone(), |suffix| suffix.display().to_string())
    };
    roots.iter().enumerate().map(name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    fn filter(roots: &[&str], uri: &str) -> FolderFilter {
        FolderFilter::new(strings(roots), &uri.parse().unwrap())
    }

    #[test]
    fn repeated_names_show_as_much_path_as_needed() {
        let cases: [(&[&str], &[&str]); 5] = [
            (&["/srv/Music", "/home/ana/Pop"], &["Music", "Pop"]),
            (
                &["/home/ana/Music", "/home/beto/Music", "/srv/Vivo"],
                &["ana/Music", "beto/Music", "Vivo"],
            ),
            (&["/a/x/Music", "/b/x/Music"], &["a/x/Music", "b/x/Music"]),
            // Una es el final de la otra.
            (&["/Music", "/disco/Music"], &["/Music", "disco/Music"]),
            (&["/", "/Music"], &["/", "Music"]),
        ];
        for (roots, expected) in cases {
            assert_eq!(names(&strings(roots)), expected, "{roots:?}");
        }
    }

    #[test]
    fn a_single_folder_has_no_filter() {
        for roots in [&[][..], &["/m"]] {
            let uri = format!("/artists?folder={}", folder_id("/m"));
            let f = filter(roots, &uri);
            assert!(f.options.is_empty() && f.root.is_none() && f.query.is_empty());
            assert!(!f.unknown);
        }
    }

    #[test]
    fn options_link_to_the_same_page_without_exposing_paths() {
        let id = folder_id("/srv/b");
        let f = filter(
            &["/srv/a", "/srv/b"],
            &format!("/artist/AC%2FDC?q=rock+%26+pop&folder={id}&x=1"),
        );
        assert_eq!(f.root.as_deref(), Some("/srv/b"));
        assert_eq!(f.query, format!("?folder={id}"));
        let current: Vec<_> = f.options.iter().map(|o| o.current).collect();
        assert_eq!(current, [false, false, true]);
        let base = "/artist/AC%2FDC?q=rock+%26+pop&x=1";
        assert_eq!(f.options[0].href, base);
        assert_eq!(f.options[2].href, format!("{base}&folder={id}"));
        assert!(f.options.iter().all(|o| !o.href.contains("srv")));
    }

    #[test]
    fn an_unknown_folder_means_all_of_them() {
        // Ni rutas ni bytes que no son UTF-8 llegan a filtrar nada.
        for (query, unknown) in [
            ("", false),
            ("?folder=", false),
            ("?folder=nada", true),
            ("?folder=/a", true),
            ("?folder=%ff%00", true),
        ] {
            let f = filter(&["/a", "/b"], &format!("/artists{query}"));
            assert_eq!((f.root, f.query.as_str()), (None, ""), "{query}");
            assert_eq!(f.unknown, unknown, "{query}");
            assert!(f.options[0].current, "{query}");
            assert_eq!(f.options[0].href, "/artists", "{query}");
        }
    }
}
