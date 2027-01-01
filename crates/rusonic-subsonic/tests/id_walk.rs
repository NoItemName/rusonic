//! Recorridos de un cliente: cada id se usa tal como vino en la respuesta
//! anterior, sin armarlo a mano. Cubre lo que los tests por endpoint no ven:
//! que un endpoint anuncie ids que otro no resuelve, o que resuelva a otra
//! cosa.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use axum::body::Body;
use axum::http::Request;
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use tower::ServiceExt;

/// (raíz, ruta, artista, álbum, artista del álbum, título)
type Row = (
    usize,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
    &'static str,
);

const TRACKS: [Row; 20] = [
    // Un artista con todo en una sola carpeta de la raíz 0 y otra en la 1.
    (0, "Queen/Jazz/1.mp3", QUEEN, JAZZ, None, "Uno"),
    (0, "Queen/Jazz/2.mp3", QUEEN, JAZZ, None, "Dos"),
    (1, "Queen/Live/1.mp3", QUEEN, Some("Live"), None, "Vivo"),
    // Homónimos: mismo nombre de álbum, distinto artista.
    (0, "Queen/Greatest/1.mp3", QUEEN, GREATEST, None, "GQ1"),
    (0, "Queen/Greatest/2.mp3", QUEEN, GREATEST, None, "GQ2"),
    (1, "ABBA/Greatest/1.mp3", Some("ABBA"), GREATEST, None, "GA"),
    // Pares que se confunden si los componentes se unen sin escapar.
    (0, "x/1.mp3", Some("A/B"), Some("C"), None, "X"),
    (1, "y/1.mp3", Some("A"), Some("B/C"), None, "Y"),
    // Un álbum repartido en tres carpetas: una pista con el artista del álbum
    // vacío y otra sin álbum, que se llama como él.
    (0, "Nina/Best/1.mp3", NINA, Some("Best"), None, "N"),
    (1, "otras/1.mp3", NINA, Some("Best"), Some(""), "V"),
    (1, "Nina/Best.mp3", NINA, None, None, "Best"),
    // Nina además es artista de un álbum en el que no tiene pistas.
    (1, "Duetos/1.mp3", Some("Otro"), DUETS, NINA, "D"),
    // Pistas sueltas en la raíz, una de ellas sin álbum.
    (0, "a \"b\" & c.mp3", SOLO, None, None, "\"Suelta\" & a/b"),
    (0, "otra.mp3", SOLO, Some("Solo Vivo"), None, "Otra"),
    // Nombres con '/', '&', '%' y '+'.
    (1, "AC_DC/B & F/1.mp3", ACDC, Some("Back/Forth"), None, "B"),
    (1, "AC_DC/100%/1.mp3", ACDC, Some("100% + más"), None, "C"),
    // Compilado: el artista del álbum no es el de ninguna pista.
    (1, "Comp/1.mp3", QUEEN, HITS, Some("Varios & Co"), "H1"),
    (1, "Comp/2.mp3", None, HITS, Some("Varios & Co"), "H2"),
    // Sin artista, y con todos los tags vacíos.
    (0, "anon/1.mp3", None, Some("Anónimo"), None, "S"),
    (0, "nada/1.mp3", Some(""), Some(""), Some(""), "Nada"),
];
const QUEEN: Option<&str> = Some("Queen");
const NINA: Option<&str> = Some("Nina");
const SOLO: Option<&str> = Some("Solo");
const ACDC: Option<&str> = Some("AC/DC");
const JAZZ: Option<&str> = Some("Jazz \"78\" & más");
const GREATEST: Option<&str> = Some("Greatest Hits");
const DUETS: Option<&str> = Some("Duetos");
const HITS: Option<&str> = Some("Éxitos");
/// Artistas de pista de [`TRACKS`], contando "Desconocido".
const ARTISTS: usize = 9;

type Attrs = HashMap<String, String>;
type Paths = BTreeSet<String>;

/// Valor de un tag: vacío es lo mismo que ausente.
fn tag(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

fn artist_of(track: &MediaFile) -> &str {
    tag(&track.artist).unwrap_or("Desconocido")
}

/// (artista, nombre) del álbum de una pista.
fn album_of(track: &MediaFile) -> (&str, &str) {
    (
        tag(&track.album_artist).unwrap_or(artist_of(track)),
        tag(&track.album).unwrap_or(&track.title),
    )
}

struct Client {
    st: SubsonicState,
    base: PathBuf,
    tracks: Vec<MediaFile>,
}

impl Client {
    /// Librería de [`TRACKS`]: en disco, cada carpeta tiene una portada que
    /// se distingue por su contenido.
    async fn new(name: &str) -> Client {
        let base = std::env::temp_dir().join(format!("rusonic-walk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dirs = [base.join("a"), base.join("b")];
        for dir in &dirs {
            std::fs::create_dir_all(dir).unwrap();
        }
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("admin", "pass", Some("clave"), true)
            .await
            .unwrap();
        let scanner = Scanner::new(&db, &dirs).unwrap();
        let mut tracks = Vec::new();
        for (root, rel, artist, album, album_artist, title) in TRACKS {
            let root = &scanner.music_dirs()[root];
            let path = root.join(rel);
            let folder = path.parent().unwrap();
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(&path, b"ID3audio").unwrap();
            std::fs::write(folder.join("cover.jpg"), cover_of(folder.to_str().unwrap())).unwrap();
            tracks.push(MediaFile {
                path: path.to_str().unwrap().into(),
                title: title.into(),
                artist: artist.map(Into::into),
                album: album.map(Into::into),
                album_artist: album_artist.map(Into::into),
                track: None,
                disc: None,
                year: Some(2000),
                genre: None,
                duration_ms: Some(2000),
                size: 8,
                mtime: 1_700_000_000,
                format: ["mp3", "flac", "opus", "m4a"][tracks.len() % 4].into(),
                root: root.to_str().unwrap().into(),
                physical_path: None,
                start_ms: None,
            });
        }
        db.upsert_media_files(&tracks).await.unwrap();
        let st = SubsonicState {
            db,
            transcoder: Transcoder::new(),
            scanner,
            lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
        };
        Client { st, base, tracks }
    }

    /// Rutas (el id de las pistas) de las que cumplen `keep`.
    fn paths(&self, keep: impl Fn(&MediaFile) -> bool) -> Paths {
        let kept = self.tracks.iter().filter(|t| keep(t));
        kept.map(|t| t.path.clone()).collect()
    }

    /// Pistas de los álbumes que tienen alguna pista que cumple `keep`:
    /// (cantidad de álbumes, rutas).
    fn albums_with(&self, keep: impl Fn(&MediaFile) -> bool) -> (usize, Paths) {
        let kept = self.tracks.iter().filter(|t| keep(t));
        let albums: BTreeSet<_> = kept.map(album_of).collect();
        let paths = self.paths(|t| albums.contains(&album_of(t)));
        (albums.len(), paths)
    }

    /// Content-Type y cuerpo de un endpoint.
    async fn raw(&self, endpoint: &str, args: &[(&str, &str)]) -> (String, Vec<u8>) {
        let query = form_urlencoded::Serializer::new(String::new())
            // Con API key: son cientos de pedidos y la contraseña usa bcrypt.
            .extend_pairs([("apiKey", "clave"), ("v", "1.16.1"), ("c", "t")])
            .extend_pairs(args)
            .finish();
        let req = Request::get(format!("/rest/{endpoint}?{query}"))
            .body(Body::empty())
            .unwrap();
        let res = router(self.st.clone()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), 200, "{endpoint} {args:?}");
        let mime = res.headers()["content-type"].to_str().unwrap().to_owned();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (mime, bytes.to_vec())
    }

    /// Elementos de una respuesta que tiene que ser exitosa. Se pide en los
    /// dos formatos y tienen que coincidir: así cada recorrido vale para un
    /// cliente XML y para uno JSON.
    async fn xml(&self, endpoint: &str, args: &[(&str, &str)]) -> Vec<(String, Attrs)> {
        let (_, body) = self.raw(endpoint, args).await;
        let body = String::from_utf8(body).unwrap();
        assert!(
            body.contains(r#"status="ok""#),
            "{endpoint} {args:?}: {body}"
        );
        let found = elements(&body);

        let args = [args, &[("f", "json")]].concat();
        let (mime, body) = self.raw(endpoint, &args).await;
        assert_eq!(mime, "application/json");
        let mut from_json = Vec::new();
        json_elements(&serde_json::from_slice(&body).unwrap(), &mut from_json);
        // JSON agrupa por nombre; dentro de cada uno, el orden es el mismo.
        let mut by_name = found.clone();
        for (_, attrs) in &mut by_name {
            attrs.remove("xmlns");
        }
        by_name.sort_by(|a, b| a.0.cmp(&b.0));
        from_json.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(from_json, by_name, "{endpoint} {args:?}");
        found
    }

    /// Solo los elementos `tag` de la respuesta.
    async fn list(&self, endpoint: &str, tag: &str, args: &[(&str, &str)]) -> Vec<Attrs> {
        let all = self.xml(endpoint, args).await;
        all.into_iter()
            .filter(|(name, _)| name == tag)
            .map(|(_, attrs)| attrs)
            .collect()
    }

    /// Sigue todos los ids de una pista y devuelve el suyo.
    async fn check_song(&self, song: &Attrs) -> String {
        let id = &song["id"];
        let again = self.list("getSong", "song", &[("id", id)]).await;
        assert_eq!(again, std::slice::from_ref(song));
        let (mime, _) = self.raw("stream", &[("id", id)]).await;
        assert_eq!(mime, song["contentType"], "{id}");
        self.check_cover(song, &Paths::from([id.clone()])).await;
        let track = self.tracks.iter().find(|t| t.path == *id).unwrap();
        assert_eq!(song["suffix"], track.format);
        // Una pista sin tag de álbum no anuncia ninguno.
        assert_eq!(song.contains_key("albumId"), tag(&track.album).is_some());
        if let Some(album) = song.get("albumId") {
            let songs = self.list("getAlbum", "song", &[("id", album)]).await;
            assert!(songs.contains(song), "{id} no está en {album}");
            let same = self.paths(|t| album_of(t) == album_of(track));
            assert_eq!(ids(&songs), same, "{album}");
        }
        let dir = self
            .list("getMusicDirectory", "child", &[("id", &song["parent"])])
            .await;
        assert!(dir.contains(song), "{id} no está en {}", song["parent"]);
        id.clone()
    }

    /// `coverArt` del elemento da la portada de la carpeta de una de `tracks`.
    async fn check_cover(&self, element: &Attrs, tracks: &Paths) {
        let cover = element
            .get("coverArt")
            .unwrap_or_else(|| panic!("sin coverArt: {element:?}"));
        let (mime, bytes) = self.raw("getCoverArt", &[("id", cover)]).await;
        assert_eq!(mime, "image/jpeg", "{cover}");
        let mut folders = tracks.iter().map(|t| t.rsplit_once('/').unwrap().0);
        assert!(folders.any(|f| bytes == cover_of(f)), "{cover}: {tracks:?}");
    }

    /// Abre un álbum anunciado por otra respuesta y comprueba que sea ese:
    /// todas sus pistas, solo las suyas, y su portada. Devuelve las pistas.
    async fn open_album(&self, album: &Attrs) -> Paths {
        let response = self.xml("getAlbum", &[("id", &album["id"])]).await;
        let (_, header) = response.iter().find(|(tag, _)| tag == "album").unwrap();
        let mut paths = Paths::new();
        for (_, song) in response.iter().filter(|(tag, _)| tag == "song") {
            paths.insert(self.check_song(song).await);
        }
        let key = (header["artist"].as_str(), header["name"].as_str());
        assert!(!paths.is_empty(), "álbum vacío: {album:?}");
        assert_eq!(paths, self.paths(|t| album_of(t) == key), "{header:?}");
        for shown in [album, header] {
            assert_eq!(shown["id"], album["id"]);
            assert_eq!((&*shown["artist"], &*shown["name"]), key, "{shown:?}");
            if let Some(count) = shown.get("songCount") {
                assert_eq!(*count, paths.len().to_string(), "{shown:?}");
            }
            self.check_cover(shown, &paths).await;
        }
        // El id también sirve de portada.
        let as_cover = Attrs::from([("coverArt".into(), album["id"].clone())]);
        self.check_cover(&as_cover, &paths).await;
        paths
    }

    /// Abre un artista y todos sus álbumes; devuelve cuántos y sus pistas.
    async fn open_artist(&self, id: &str) -> (usize, Paths) {
        let albums = self.list("getArtist", "album", &[("id", id)]).await;
        let mut paths = Paths::new();
        for album in &albums {
            assert!(album.contains_key("songCount"), "{album:?}");
            paths.extend(self.open_album(album).await);
        }
        (albums.len(), paths)
    }

    /// Pistas de un directorio y sus subdirectorios.
    async fn walk_dir(&self, id: &str) -> Paths {
        let mut pending = vec![id.to_owned()];
        let mut paths = Paths::new();
        while let Some(dir) = pending.pop() {
            for child in self
                .list("getMusicDirectory", "child", &[("id", &dir)])
                .await
            {
                if child["isDir"] == "true" {
                    pending.push(child["id"].clone());
                } else {
                    paths.insert(self.check_song(&child).await);
                }
            }
        }
        paths
    }

    /// Id y raíz de cada carpeta de música.
    async fn folders(&self) -> Vec<(String, String)> {
        let folders = self.list("getMusicFolders", "musicFolder", &[]).await;
        let roots = self.st.scanner.music_dirs().iter();
        folders
            .iter()
            .map(|f| f["id"].clone())
            .zip(roots.map(|r| r.to_str().unwrap().to_owned()))
            .collect()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn cover_of(folder: &str) -> Vec<u8> {
    [b"\xff\xd8", folder.as_bytes()].concat()
}

fn ids(elements: &[Attrs]) -> Paths {
    elements.iter().map(|e| e["id"].clone()).collect()
}

/// Elementos de un XML con sus atributos ya desescapados. Alcanza para estas
/// respuestas: `<` y `>` siempre vienen escapados en los valores.
fn elements(xml: &str) -> Vec<(String, Attrs)> {
    xml.split('<')
        .filter(|part| part.starts_with(|c: char| c.is_ascii_alphabetic()))
        .map(|part| {
            let (tag, text) = part.split_once('>').unwrap();
            assert_eq!(text.trim(), "", "texto suelto en {xml}");
            let (name, attrs) = tag.split_once(' ').unwrap_or((tag, ""));
            let quoted: Vec<&str> = attrs.split('"').collect();
            let attrs = quoted
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    let value = pair[1]
                        .replace("&quot;", "\"")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">")
                        .replace("&amp;", "&");
                    (pair[0].trim().trim_end_matches('=').to_owned(), value)
                })
                .collect();
            (name.trim_end_matches('/').to_owned(), attrs)
        })
        .collect()
}

/// Lo mismo que [`elements`] desde JSON: cada objeto con sus valores como
/// texto. Los ids tienen que venir ya como texto.
fn json_elements(value: &serde_json::Value, out: &mut Vec<(String, Attrs)>) {
    for (name, value) in value.as_object().unwrap() {
        let items = match value {
            serde_json::Value::Array(items) => items.as_slice(),
            serde_json::Value::Object(_) => std::slice::from_ref(value),
            _ => continue,
        };
        for item in items {
            let mut attrs = Attrs::new();
            for (key, value) in item.as_object().unwrap() {
                let is_id = ["id", "parent", "coverArt"].contains(&&**key) || key.ends_with("Id");
                match value {
                    serde_json::Value::String(text) => attrs.insert(key.clone(), text.clone()),
                    serde_json::Value::Array(_) | serde_json::Value::Object(_) => None,
                    other if is_id => panic!("{name}.{key} no es texto: {other}"),
                    other => attrs.insert(key.clone(), other.to_string()),
                };
            }
            out.push((name.clone(), attrs));
            json_elements(item, out);
        }
    }
}

#[tokio::test]
async fn albums_with_the_same_name_stay_apart_on_every_path() {
    let client = Client::new("same-name").await;
    let name = "Greatest Hits";
    for (artist, tracks) in [("Queen", 2), ("ABBA", 1)] {
        // (de dónde salió, id del álbum, id de portada)
        let mut found: Vec<(&str, String, String)> = Vec::new();
        let mut add = |from, albums: Vec<Attrs>| {
            for a in albums.iter().filter(|a| a["name"] == name) {
                found.push((from, a["id"].clone(), a["coverArt"].clone()));
            }
        };
        let args = [("type", "alphabeticalByName"), ("size", "500")];
        let mut listed = client.list("getAlbumList2", "album", &args).await;
        listed.retain(|a| a["artist"] == artist);
        add("getAlbumList2", listed);
        for index in ["getArtists", "getIndexes"] {
            let artists = client.list(index, "artist", &[]).await;
            let entry = artists.iter().find(|a| a["name"] == artist).unwrap();
            let args = [("id", entry["id"].as_str())];
            add(index, client.list("getArtist", "album", &args).await);
        }
        let results = client.xml("search3", &[("query", name)]).await;
        for (tag, attrs) in &results {
            if tag == "song" && attrs["artist"] == artist {
                let ids = (attrs["albumId"].clone(), attrs["coverArt"].clone());
                found.push(("song", ids.0, ids.1));
            } else if tag == "album" && attrs["artist"] == artist {
                let ids = (attrs["id"].clone(), attrs["coverArt"].clone());
                found.push(("search3", ids.0, ids.1));
            }
        }

        let from: Vec<&str> = found.iter().map(|f| f.0).collect();
        let mut expected = vec!["getAlbumList2", "getArtists", "getIndexes", "search3"];
        expected.extend(vec!["song"; tracks]);
        assert_eq!(from, expected, "{artist}");
        for (from, id, cover) in found {
            let songs = client.list("getAlbum", "song", &[("id", &id)]).await;
            assert_eq!(songs.len(), tracks, "{from}: {songs:?}");
            assert!(songs.iter().all(|s| s["artist"] == artist), "{from}");
            for cover in [&cover, &id] {
                let (_, image) = client.raw("getCoverArt", &[("id", cover)]).await;
                let image = String::from_utf8_lossy(&image);
                let folder = format!("/{artist}/Greatest");
                assert!(image.ends_with(&folder), "{from}: {image}");
            }
        }
    }
}

#[tokio::test]
async fn artists_lead_to_every_song() {
    let client = Client::new("artists").await;
    let artists = client.list("getArtists", "artist", &[]).await;
    assert_eq!(artists.len(), ARTISTS, "{artists:?}");
    let mut reached = Paths::new();
    for artist in &artists {
        let name = artist["name"].as_str();
        let header = client
            .list("getArtist", "artist", &[("id", &artist["id"])])
            .await;
        assert_eq!(header[0]["name"], name);
        // Los álbumes con pistas suyas y los que son suyos, completos.
        let expected = client.albums_with(|t| artist_of(t) == name || album_of(t).0 == name);
        let opened = client.open_artist(&artist["id"]).await;
        assert_eq!(opened, expected, "{artist:?}");
        assert_eq!(artist["albumCount"], opened.0.to_string(), "{artist:?}");
        reached.extend(opened.1);
    }
    assert_eq!(reached, client.paths(|_| true));
}

#[tokio::test]
async fn artists_of_one_folder_can_be_opened() {
    let client = Client::new("artists-folder").await;
    for (folder, root) in client.folders().await {
        let args = [("musicFolderId", folder.as_str())];
        for artist in client.list("getArtists", "artist", &args).await {
            let name = artist["name"].as_str();
            // El conteo es el de la carpeta; getArtist muestra todas.
            let (count, _) = client
                .albums_with(|t| t.root == root && (artist_of(t) == name || album_of(t).0 == name));
            assert_eq!(artist["albumCount"], count.to_string(), "{artist:?}");
            let (albums, _) = client.open_artist(&artist["id"]).await;
            assert!((1..=albums).contains(&count), "{artist:?}: {albums}");
        }
    }
}

#[tokio::test]
async fn indexes_lead_to_every_song_through_directories() {
    let client = Client::new("indexes").await;
    let mut reached = Paths::new();
    for (folder, _) in client.folders().await {
        let args = [("musicFolderId", folder.as_str())];
        for artist in client.list("getIndexes", "artist", &args).await {
            reached.extend(client.walk_dir(&artist["id"]).await);
        }
    }
    assert_eq!(reached, client.paths(|_| true));
}

#[tokio::test]
async fn indexes_lead_to_albums_through_get_artist() {
    let client = Client::new("indexes-artist").await;
    let artists = client.list("getIndexes", "artist", &[]).await;
    assert_eq!(artists.len(), ARTISTS, "{artists:?}");
    for artist in artists {
        let dir = client.walk_dir(&artist["id"]).await;
        let own = client.paths(|t| artist_of(t) == artist["name"]);
        assert!(!dir.is_disjoint(&own), "{artist:?}: {dir:?}");
        // Los álbumes con alguna pista en la carpeta, completos.
        let expected = client.albums_with(|t| dir.contains(&t.path));
        let opened = client.open_artist(&artist["id"]).await;
        assert_eq!(opened, expected, "{artist:?}");
    }
}

#[tokio::test]
async fn album_list_leads_to_albums_and_artists() {
    let client = Client::new("album-list").await;
    let mut args = vec![("type", "alphabeticalByName"), ("size", "500")];
    // Solo los álbumes con nombre y artista en los tags, como el reference.
    let tagged = |t: &MediaFile| {
        tag(&t.album).is_some() && (tag(&t.artist).is_some() || tag(&t.album_artist).is_some())
    };
    let albums = client.list("getAlbumList2", "album", &args).await;
    assert_eq!(albums.len(), client.albums_with(tagged).0, "{albums:?}");
    let mut reached = Paths::new();
    for album in &albums {
        assert!(album.contains_key("songCount"), "{album:?}");
        let paths = client.open_album(album).await;
        let (_, by_artist) = client.open_artist(&album["artistId"]).await;
        assert!(by_artist.is_superset(&paths), "{album:?}: {by_artist:?}");
        reached.extend(paths);
    }
    assert_eq!(reached, client.albums_with(tagged).1);

    // Con carpeta: los que tienen algo en ella, anunciados igual que sin ella.
    let folders = client.folders().await;
    for (folder, root) in &folders {
        args.truncate(2);
        args.push(("musicFolderId", folder));
        let some = client.list("getAlbumList2", "album", &args).await;
        assert!(some.iter().all(|a| albums.contains(a)), "{some:?}");
        let expected = client.albums_with(|t| tagged(t) && t.root == *root);
        assert_eq!(some.len(), expected.0, "{some:?}");
    }
}

#[tokio::test]
async fn album_list_pages_do_not_repeat_albums_with_the_same_name() {
    let client = Client::new("album-pages").await;
    for sort in ["alphabeticalByName", "alphabeticalByArtist", "newest"] {
        let all = [("type", sort), ("size", "500")];
        let all = client.list("getAlbumList2", "album", &all).await;
        let mut paged = Vec::new();
        for offset in 0..all.len() {
            let offset = offset.to_string();
            let page = [("type", sort), ("size", "1"), ("offset", &offset)];
            paged.extend(client.list("getAlbumList2", "album", &page).await);
        }
        assert_eq!(paged, all, "{sort}");
    }
}

#[tokio::test]
async fn search_leads_to_albums_and_artists() {
    let client = Client::new("search").await;
    let folders = client.folders().await;
    for track in &client.tracks {
        let (folder, _) = folders.iter().find(|(_, r)| *r == track.root).unwrap();
        let mut args = vec![("query", track.title.as_str())];
        for filter in [None, Some(("musicFolderId", folder.as_str()))] {
            args.extend(filter);
            let found = client.xml("search3", &args).await;
            let mut albums = BTreeSet::new();
            let mut songs = Paths::new();
            for (tag, attrs) in &found {
                match tag.as_str() {
                    "artist" => assert!(client.open_artist(&attrs["id"]).await.0 > 0),
                    "album" => {
                        client.open_album(attrs).await;
                        assert!(albums.insert(attrs["id"].clone()), "repetido: {attrs:?}");
                    }
                    "song" => {
                        songs.insert(client.check_song(attrs).await);
                    }
                    _ => {}
                }
            }
            assert!(songs.contains(&track.path), "{args:?}");
            let of_songs = found.iter().filter(|(tag, _)| tag == "song");
            let of_songs = of_songs.filter_map(|(_, s)| s.get("albumId").cloned());
            assert_eq!(albums, of_songs.collect(), "{args:?}");
        }
    }
}

/// Todas las respuestas que listan pistas, álbumes o artistas.
async fn everything_listed(client: &Client) -> Vec<(String, Attrs)> {
    let mut found = Vec::new();
    let all = [("type", "alphabeticalByName"), ("size", "500")];
    for (endpoint, args) in [
        ("getArtists", &[][..]),
        ("getIndexes", &[]),
        ("getAlbumList2", &all),
        ("getRandomSongs", &[("size", "500")]),
        ("getStarred", &[]),
        ("getStarred2", &[]),
        ("search", &[("query", "e"), ("count", "500")]),
        ("search3", &[("query", "e"), ("songCount", "500")]),
    ] {
        // Al azar, los dos formatos no coinciden: se mira solo XML.
        if endpoint == "getRandomSongs" {
            let (_, body) = client.raw(endpoint, args).await;
            found.extend(elements(&String::from_utf8(body).unwrap()));
        } else {
            found.extend(client.xml(endpoint, args).await);
        }
    }
    let ids = |tag: &str| {
        let of_tag = found.iter().filter(|(name, _)| name == tag);
        of_tag
            .map(|(_, attrs)| attrs["id"].clone())
            .collect::<Paths>()
    };
    let (artists, albums, songs) = (ids("artist"), ids("album"), ids("song"));
    for (endpoint, ids) in [
        ("getArtist", artists),
        ("getAlbum", albums),
        ("getSong", songs),
    ] {
        for id in ids {
            found.extend(client.xml(endpoint, &[("id", &id)]).await);
        }
    }
    let mut dirs: Vec<String> = client.folders().await.into_iter().map(|f| f.0).collect();
    while let Some(dir) = dirs.pop() {
        let children = client
            .list("getMusicDirectory", "child", &[("id", &dir)])
            .await;
        for child in children {
            if child["isDir"] == "true" {
                dirs.push(child["id"].clone());
            } else {
                found.push(("song".into(), child));
            }
        }
    }
    found.retain(|(tag, _)| ["artist", "album", "song"].contains(&tag.as_str()));
    found
}

#[tokio::test]
async fn stars_show_up_wherever_the_item_is_listed() {
    let client = Client::new("stars").await;
    let song = &client.list("search3", "song", &[("query", "GQ1")]).await[0];
    let album = &client.list("search3", "album", &[("query", "GQ1")]).await[0];
    let artists = client.list("getArtists", "artist", &[]).await;
    let artist = artists.iter().find(|a| a["name"] == "Queen").unwrap();
    let args = [
        ("id", song["id"].as_str()),
        ("albumId", &album["id"]),
        ("artistId", &artist["id"]),
    ];
    for (change, expected) in [("star", true), ("star", true), ("unstar", false)] {
        client.xml(change, &args).await;
        let mut seen = HashMap::new();
        for (tag, attrs) in everything_listed(&client).await {
            let wanted = match tag.as_str() {
                "song" => attrs["id"] == song["id"],
                // Ni el álbum homónimo de ABBA ni los otros de Queen.
                "album" => attrs["id"] == album["id"],
                _ => attrs["name"] == "Queen",
            };
            let starred = attrs.get("starred");
            assert_eq!(starred.is_some(), wanted && expected, "{tag} {attrs:?}");
            if let Some(date) = starred {
                assert!(date.starts_with("20") && date.ends_with('Z'), "{date}");
                assert_eq!(date.len(), "2026-01-01T00:00:00Z".len());
            }
            *seen.entry(tag).or_insert(0) += usize::from(wanted);
        }
        // Se vio cada uno en varias respuestas, no solo en una.
        assert!(seen.values().all(|times| *times >= 4), "{seen:?}");
    }
}

#[tokio::test]
async fn every_announced_id_can_be_starred_and_followed_back() {
    let client = Client::new("star-all").await;
    let mut args: Vec<(&str, String)> = Vec::new();
    for artist in client.list("getArtists", "artist", &[]).await {
        args.push(("artistId", artist["id"].clone()));
        for album in client
            .list("getArtist", "album", &[("id", &artist["id"])])
            .await
        {
            // Su artista, aunque no tenga pistas propias.
            args.push(("artistId", album["artistId"].clone()));
            args.push(("albumId", album["id"].clone()));
            for song in client
                .list("getAlbum", "song", &[("id", &album["id"])])
                .await
            {
                args.push(("id", song["id"].clone()));
            }
        }
    }
    let args: Vec<_> = args.iter().map(|(k, v)| (*k, v.as_str())).collect();
    client.xml("star", &args).await;

    let everything = |_: &MediaFile| true;
    for endpoint in ["getStarred", "getStarred2"] {
        let starred = client.xml(endpoint, &[]).await;
        let of = |tag: &str| {
            let of_tag = starred.iter().filter(|(name, _)| name == tag);
            of_tag.map(|(_, attrs)| attrs).collect::<Vec<_>>()
        };
        let mut songs = Paths::new();
        for song in of("song") {
            songs.insert(client.check_song(song).await);
        }
        assert_eq!(songs, client.paths(everything));
        let mut reached = Paths::new();
        for album in of("album") {
            reached.extend(client.open_album(album).await);
        }
        assert_eq!((of("album").len(), reached), client.albums_with(everything));
        // Los de pista más "Varios & Co", que solo es de álbum.
        assert_eq!(of("artist").len(), ARTISTS + 1);
        for artist in of("artist") {
            let (albums, _) = client.open_artist(&artist["id"]).await;
            assert_eq!(artist["albumCount"], albums.to_string(), "{artist:?}");
        }
    }
    // Con carpeta: lo que tiene algo en ella.
    for (folder, root) in client.folders().await {
        let args = [("musicFolderId", folder.as_str())];
        let songs = client.list("getStarred2", "song", &args).await;
        assert_eq!(ids(&songs), client.paths(|t| t.root == root));
        let albums = client.list("getStarred2", "album", &args).await;
        let expected = client.albums_with(|t| t.root == root);
        assert_eq!(albums.len(), expected.0, "{albums:?}");
        let artists = client.list("getStarred2", "artist", &args).await;
        let in_root = client.tracks.iter().filter(|t| t.root == root);
        let in_root: BTreeSet<_> = in_root
            .flat_map(|t| [artist_of(t), album_of(t).0])
            .collect();
        let names: BTreeSet<_> = artists.iter().map(|a| a["name"].as_str()).collect();
        assert_eq!(names, in_root);
    }
    let nothing = client.xml("getStarred2", &[("musicFolderId", "x")]).await;
    assert_eq!(nothing.len(), 2, "{nothing:?}");

    client.xml("unstar", &args).await;
    assert_eq!(client.xml("getStarred2", &[]).await.len(), 2);
}

#[tokio::test]
async fn index_artists_are_starred_as_artists_and_folders_are_not() {
    let client = Client::new("star-dirs").await;
    let artists = client.list("getIndexes", "artist", &[]).await;
    let mut starred = BTreeSet::new();
    for artist in &artists {
        let dir = client.walk_dir(&artist["id"]).await;
        // Solo si en su carpeta no hay pistas de nadie más.
        let alone = client
            .tracks
            .iter()
            .filter(|t| dir.contains(&t.path))
            .all(|t| tag(&t.artist) == Some(artist["name"].as_str()));
        let code = if alone { "" } else { r#"code="0""# };
        let args = [("artistId", artist["id"].as_str())];
        let (_, body) = client.raw("star", &args).await;
        let body = String::from_utf8(body).unwrap();
        assert!(body.contains(code), "{artist:?}: {body}");
        assert_eq!(body.contains(r#"status="ok""#), alone, "{artist:?}: {body}");
        if alone {
            starred.insert(artist["name"].clone());
        }
    }
    assert!(!starred.is_empty() && starred.len() < artists.len());
    let found = client.list("getStarred2", "artist", &[]).await;
    let found: BTreeSet<_> = found.iter().map(|a| a["name"].clone()).collect();
    assert_eq!(found, starred);

    // Una carpeta como `id`, y todo lo que no existe o no es de ese tipo.
    let (folder, _) = &client.folders().await[0];
    let song = client.tracks[0].path.as_str();
    let missing = format!("{folder}:no/existe");
    let queen = format!("{folder}:Queen");
    for (bad, code) in [
        (("id", queen.as_str()), 0),
        (("id", folder), 0),
        (("id", &missing), 70),
        (("artistId", &missing), 70),
        (("id", "/no.mp3"), 70),
        (("id", "Queen"), 70),
        (("id", ""), 70),
        (("id", "album:Queen/Greatest%20Hits"), 70),
        (("albumId", song), 70),
        (("albumId", "album:Queen/No"), 70),
        (("artistId", "Nadie"), 70),
        (("artistId", song), 70),
    ] {
        for endpoint in ["star", "unstar"] {
            // Junto a uno válido, que tampoco se tiene que marcar.
            for args in [vec![bad], vec![("id", song), bad], vec![bad, ("id", song)]] {
                let (_, body) = client.raw(endpoint, &args).await;
                let body = String::from_utf8(body).unwrap();
                let code = format!("code=\"{code}\"");
                assert!(body.contains(&code), "{endpoint} {args:?}: {body}");
            }
        }
        let songs = client.list("getStarred2", "song", &[]).await;
        assert!(songs.is_empty(), "{bad:?}: {songs:?}");
    }
    for endpoint in ["star", "unstar"] {
        let (_, body) = client.raw(endpoint, &[("rating", "1")]).await;
        assert!(String::from_utf8(body).unwrap().contains(r#"code="10""#));
    }
}

#[tokio::test]
async fn album_ids_do_not_break_the_endpoints_that_take_songs() {
    let client = Client::new("misplaced").await;
    let args = [("type", "alphabeticalByName"), ("size", "500")];
    for album in client.list("getAlbumList2", "album", &args).await {
        let id = ("id", album["id"].as_str());
        // Lo que no es de una pista se acepta sin hacer nada.
        client.xml("scrobble", &[id]).await;
        client.xml("setRating", &[id, ("rating", "5")]).await;
        // No se confunde con una pista, una carpeta ni un artista.
        for endpoint in [
            "getSong",
            "stream",
            "download",
            "getLyrics",
            "getMusicDirectory",
            "getArtist",
        ] {
            let (_, body) = client.raw(endpoint, &[id]).await;
            let body = String::from_utf8(body).unwrap();
            assert!(body.contains(r#"code="70""#), "{endpoint} {id:?}: {body}");
        }
    }
    let ratings = client.raw("getRatings", &[]).await.1;
    assert!(String::from_utf8(ratings)
        .unwrap()
        .contains("status=\"ok\""));
}

#[tokio::test]
async fn malformed_album_ids_are_not_found() {
    let client = Client::new("malformed").await;
    let args = [("type", "alphabeticalByName"), ("size", "1")];
    let album = &client.list("getAlbumList2", "album", &args).await[0];
    let good = album["id"].as_str();
    let mut bad: Vec<String> = ["", "/", "%", "%FF/%FF", "Greatest Hits", "al-x"]
        .map(Into::into)
        .into();
    bad.push(format!("{good}/"));
    bad.push(format!("{good}%"));
    bad.push(format!("al-{good}"));
    bad.push(good[..good.len() - 1].into());
    bad.push(good[1..].into());
    for id in bad {
        for endpoint in ["getAlbum", "getCoverArt"] {
            let (_, body) = client.raw(endpoint, &[("id", &id)]).await;
            let body = String::from_utf8(body).unwrap();
            assert!(body.contains(r#"code="70""#), "{endpoint} {id:?}: {body}");
        }
    }
}
