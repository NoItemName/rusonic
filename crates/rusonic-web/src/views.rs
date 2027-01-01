//! Vistas de la UI web: structs de datos compartidos para las plantillas
//! askama (las páginas viven en `crate::pages`) y el helper de render
//! (askama_axum está deprecado, así que el glue es un `IntoResponse` manual).

use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use rusonic_core::{MediaFile, Playlist, User};

/// Fila de pista para las tablas (álbum, búsqueda, playlist, starred).
/// Los campos que la plantilla muestra se pre-formatean acá.
#[derive(Debug, Clone)]
pub(crate) struct TrackRow {
    /// Path del archivo (id del track; también la clave de star/rating).
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Número de pista formateado ("1", "12", o "-" si no hay).
    pub track: String,
    /// Duración "m:ss" o "-" si no se conoce.
    pub duration: String,
    pub starred: bool,
    /// Rating 1-5 (0 = sin rating).
    pub rating: u8,
    /// En una playlist propia, la entrada que se puede quitar.
    pub entry: Option<PlaylistEntry>,
}

/// Lugar de una pista dentro de una playlist.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlaylistEntry {
    pub playlist: i64,
    pub position: i64,
}

impl TrackRow {
    /// Construye la fila desde un `MediaFile` + datos del usuario.
    pub(crate) fn from_media(file: &MediaFile, starred: bool, rating: u8) -> TrackRow {
        TrackRow {
            path: file.path.clone(),
            title: file.title.clone(),
            artist: file.artist.clone().unwrap_or_else(|| "Desconocido".into()),
            album: file.album.clone().unwrap_or_default(),
            track: file
                .track
                .map(|t| t.to_string())
                .unwrap_or_else(|| "-".into()),
            duration: file
                .duration_ms
                .map(format_duration)
                .unwrap_or_else(|| "-".into()),
            starred,
            rating,
            entry: None,
        }
    }
}

/// Vista de álbum en la página de un artista.
#[derive(Debug, Clone)]
pub(crate) struct AlbumCard {
    pub name: String,
    pub songs: u64,
    pub year: String,
    /// Pista de la que sale la portada.
    pub cover: String,
}

/// Vista de playlist en la lista.
#[derive(Debug, Clone)]
pub(crate) struct PlaylistRow {
    pub id: i64,
    pub name: String,
    pub owner: String,
    pub public: bool,
    pub song_count: u64,
    pub duration: String,
    /// El usuario actual es el dueño (puede editar/borrar).
    pub editable: bool,
}

impl PlaylistRow {
    pub(crate) fn from_playlist(p: &Playlist, user: &User) -> PlaylistRow {
        PlaylistRow {
            id: p.id,
            name: p.name.clone(),
            owner: p.owner.clone(),
            public: p.public,
            song_count: p.song_count,
            duration: format_duration(p.duration_ms),
            editable: p.owner == user.username,
        }
    }
}

/// Estado de la sesión para la barra de navegación.
#[derive(Debug, Clone)]
pub(crate) struct NavUser {
    pub username: String,
    pub admin: bool,
}

/// Contexto que comparten todas las plantillas.
#[derive(Debug)]
pub(crate) struct Page {
    pub user: NavUser,
    pub title: String,
}

/// Página de login (sin nav).
#[derive(askama::Template)]
#[template(path = "login.html")]
pub(crate) struct LoginPage {
    pub error: Option<String>,
}

/// Página de login con mensaje de error (lo usa el handler de login).
pub(crate) fn login_page(error: &str) -> axum::response::Response {
    render(LoginPage {
        error: Some(error.to_string()),
    })
}

/// Página de login sin error (GET /login, ruta pública).
pub(crate) fn login_form() -> axum::response::Response {
    render(LoginPage { error: None })
}

/// Formatea milisegundos como "m:ss" (o "h:mm:ss" si >= 1h).
fn format_duration(ms: u64) -> String {
    let total_s = ms / 1000;
    let (h, rest) = (total_s / 3600, total_s % 3600);
    let (m, s) = (rest / 60, rest % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Glue askama -> axum: renderiza y responde 200 text/html.
/// Un fallo de render (nunca debe pasar con las plantillas de este crate)
/// responde 500 en vez de paniquear.
pub(crate) fn render<T: askama::Template>(tpl: T) -> Response {
    match tpl.render() {
        Ok(html) => (
            StatusCode::OK,
            [(
                CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            )],
            html,
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(CONTENT_TYPE, HeaderValue::from_static("text/plain"))],
            "error al renderizar la página",
        )
            .into_response(),
    }
}

// Los tests de vistas usan tipos pub(crate) (TrackRow, LoginPage, …) que
// no son accesibles desde tests/: quedan inline con #[cfg(test)].
#[cfg(test)]
mod tests {
    use super::*;
    use askama::Template;
    use rusonic_core::Playlist;

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(59_000), "0:59");
        assert_eq!(format_duration(60_000), "1:00");
        assert_eq!(format_duration(125_000), "2:05");
        assert_eq!(format_duration(3_600_000), "1:00:00");
        assert_eq!(format_duration(3_661_000), "1:01:01");
    }

    #[test]
    fn track_row_from_media() {
        let file = MediaFile {
            path: "/m/a.mp3".into(),
            title: "Canción".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: Some(3),
            disc: None,
            year: Some(1999),
            genre: None,
            duration_ms: Some(65_000),
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        };
        let row = TrackRow::from_media(&file, true, 4);
        assert_eq!(row.artist, "Desconocido");
        assert_eq!(row.album, "");
        assert_eq!(row.track, "3");
        assert_eq!(row.duration, "1:05");
        assert!(row.starred);
        assert_eq!(row.rating, 4);
    }

    #[test]
    fn track_row_missing_fields() {
        let file = MediaFile {
            path: "/m/b.flac".into(),
            title: "T".into(),
            artist: Some("A".into()),
            album: Some("Al".into()),
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: None,
            size: 1,
            mtime: 0,
            format: "flac".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        };
        let row = TrackRow::from_media(&file, false, 0);
        assert_eq!(row.track, "-");
        assert_eq!(row.duration, "-");
        assert!(!row.starred);
    }

    #[test]
    fn playlist_row_editable() {
        let p = Playlist {
            id: 1,
            name: "Mix".into(),
            owner: "ana".into(),
            public: false,
            created: 0,
            changed: 0,
            song_count: 5,
            duration_ms: 125_000,
        };
        let user = User {
            username: "ana".into(),
            password_hash: rusonic_core::hash_password("x").unwrap(),
            api_key: None,
            admin: true,
        };
        let row = PlaylistRow::from_playlist(&p, &user);
        assert!(row.editable);
        assert_eq!(row.duration, "2:05");

        let other = User {
            username: "bob".into(),
            password_hash: rusonic_core::hash_password("x").unwrap(),
            api_key: None,
            admin: false,
        };
        assert!(!PlaylistRow::from_playlist(&p, &other).editable);
    }

    #[test]
    fn login_page_renders() {
        let html = LoginPage { error: None }.render().unwrap();
        assert!(html.contains("Iniciar sesión"));
        // Sin error no se renderiza el párrafo (la clase .error del CSS
        // siempre está, por eso se chequea el párrafo completo).
        assert!(!html.contains("<p class=\"error\">"));
        let html = LoginPage {
            error: Some("malo".into()),
        }
        .render()
        .unwrap();
        assert!(html.contains("malo"));
    }

    #[test]
    fn track_row_fragment_renders() {
        let file = MediaFile {
            path: "/m/a.mp3".into(),
            title: "C".into(),
            artist: Some("A".into()),
            album: Some("Al".into()),
            album_artist: None,
            track: Some(1),
            disc: None,
            year: Some(2000),
            genre: None,
            duration_ms: Some(1000),
            size: 1,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        };
        let html = crate::pages::TrackRowFragment {
            track: TrackRow::from_media(&file, true, 3),
        }
        .render()
        .unwrap();
        assert!(html.contains("data-path=\"/m/a.mp3\""));
        assert!(html.contains("★"));
    }
}
