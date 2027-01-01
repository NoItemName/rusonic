//! La misma respuesta en XML, JSON y JSONP: todos los endpoints dan la misma
//! información, las listas de JSON son arrays y los errores respetan `f`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use rusonic_core::MediaFile;
use rusonic_db::Db;
use rusonic_scanner::Scanner;
use rusonic_subsonic::{router, SubsonicState};
use rusonic_transcode::Transcoder;
use serde_json::Value;
use tower::ServiceExt;

const AUTH: &str = "apiKey=clave&v=1.16.1&c=t";

struct Server {
    st: SubsonicState,
    dir: PathBuf,
}

impl Server {
    /// Dos pistas de un álbum, con letra y portada; una con caracteres que
    /// hay que escapar en los dos formatos.
    async fn new(name: &str) -> Server {
        let dir =
            std::env::temp_dir().join(format!("rusonic-formats-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Queen/Jazz")).unwrap();
        let db = Db::open_in_memory().await.unwrap();
        db.create_user("admin", "pass", Some("clave"), true)
            .await
            .unwrap();
        let scanner = Scanner::new(&db, std::slice::from_ref(&dir)).unwrap();
        let root = scanner.music_dirs()[0].to_str().unwrap().to_owned();
        for (file, title) in [("1.mp3", "Uno"), ("2.mp3", "\"Dos\" & <más>\n\\ñ")] {
            let path = format!("{root}/Queen/Jazz/{file}");
            std::fs::write(&path, b"ID3audio").unwrap();
            let song = MediaFile {
                path,
                title: title.into(),
                artist: Some("Queen".into()),
                album: Some("Jazz".into()),
                album_artist: None,
                track: Some(1),
                disc: None,
                year: Some(1978),
                genre: Some("Rock".into()),
                duration_ms: Some(2000),
                size: 8,
                mtime: 1_700_000_000,
                format: "mp3".into(),
                root: root.clone(),
                physical_path: None,
                start_ms: None,
            };
            db.upsert_media_file(&song).await.unwrap();
        }
        std::fs::write(format!("{root}/Queen/Jazz/1.txt"), "a < b\ny & z").unwrap();
        std::fs::write(format!("{root}/Queen/Jazz/cover.jpg"), b"\xff\xd8jpeg").unwrap();
        let st = SubsonicState {
            db,
            transcoder: Transcoder::new(),
            scanner,
            lrclib: std::sync::Arc::new(rusonic_subsonic::LrclibClient::disabled()),
        };
        Server { st, dir }
    }

    fn song(&self, file: &str) -> String {
        let root = self.st.scanner.music_dirs()[0].to_str().unwrap();
        encode(&format!("{root}/Queen/Jazz/{file}"))
    }

    /// Content-Type y cuerpo de `/rest/<call>`, donde `call` ya trae sus
    /// parámetros.
    async fn get(&self, call: &str) -> (String, String) {
        let and = if call.contains('?') { '&' } else { '?' };
        self.raw(&format!("/rest/{call}{and}{AUTH}")).await
    }

    async fn raw(&self, uri: &str) -> (String, String) {
        let req = Request::get(uri).body(Body::empty()).unwrap();
        let res = router(self.st.clone()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{uri}");
        let mime = res.headers()["content-type"].to_str().unwrap().to_owned();
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (mime, String::from_utf8_lossy(&body).into_owned())
    }

    async fn json(&self, call: &str) -> Value {
        let and = if call.contains('?') { '&' } else { '?' };
        let (mime, body) = self.get(&format!("{call}{and}f=json")).await;
        assert_eq!(mime, "application/json", "{call}");
        let mut body: Value = serde_json::from_str(&body).unwrap();
        body["subsonic-response"].take()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn encode(s: &str) -> String {
    form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Un elemento sin importar de qué formato salió. Los números y booleanos
/// quedan como texto, y una lista vacía es lo mismo que ninguna.
#[derive(Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Element {
    attrs: BTreeMap<String, String>,
    text: String,
    children: BTreeMap<String, Vec<Element>>,
}

fn from_json(value: &Value) -> Element {
    let mut element = Element::default();
    for (key, value) in value.as_object().unwrap() {
        match value {
            Value::Object(_) => {
                element.children.insert(key.clone(), vec![from_json(value)]);
            }
            Value::Array(items) if items.is_empty() => {}
            Value::Array(items) => {
                let items = items.iter().map(from_json).collect();
                element.children.insert(key.clone(), items);
            }
            _ => {
                let text = value.as_str().map_or_else(|| value.to_string(), Into::into);
                if key == "value" {
                    element.text = text;
                } else {
                    element.attrs.insert(key.clone(), text);
                }
            }
        }
    }
    element
}

/// Parser mínimo: alcanza porque los valores vienen siempre escapados.
fn from_xml(xml: &str) -> Element {
    let body = xml.split_once("?>").unwrap().1.trim_start();
    let mut open: Vec<(String, Element)> = vec![(String::new(), Element::default())];
    for part in body.split('<').skip(1) {
        let (tag, text) = part.split_once('>').unwrap();
        let mut closed = tag.starts_with('/');
        if !closed {
            closed = tag.ends_with('/');
            let tag = tag.trim_end_matches('/');
            let (name, attrs) = tag.split_once(' ').unwrap_or((tag, ""));
            let mut element = Element::default();
            let quoted: Vec<&str> = attrs.split('"').collect();
            for pair in quoted.as_chunks::<2>().0 {
                let key = pair[0].trim().trim_end_matches('=').to_owned();
                element.attrs.insert(key, unescape(pair[1]));
            }
            element.text = unescape(text);
            open.push((name.to_owned(), element));
        }
        if closed {
            let (name, element) = open.pop().unwrap();
            let parent = &mut open.last_mut().unwrap().1;
            parent.children.entry(name).or_default().push(element);
        }
    }
    let (_, mut root) = open.pop().unwrap();
    assert!(open.is_empty(), "sin cerrar: {xml}");
    let mut response = root.children.remove("subsonic-response").unwrap().remove(0);
    let xmlns = response.attrs.remove("xmlns");
    assert_eq!(xmlns.as_deref(), Some("http://subsonic.org/restapi"));
    response
}

fn unescape(s: &str) -> String {
    [
        ("&quot;", "\""),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&#10;", "\n"),
        ("&#9;", "\t"),
        ("&#13;", "\r"),
        ("&amp;", "&"),
    ]
    .iter()
    .fold(s.to_owned(), |s, (from, to)| s.replace(from, to))
}

/// Las rutas que declara el router, para que ningún endpoint quede afuera.
fn declared_endpoints() -> Vec<&'static str> {
    let source = include_str!("../src/lib.rs");
    let router = source.split("mod tests").next().unwrap();
    router
        .split("\"/rest/")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap())
        .filter(|name| name.chars().all(|c| c.is_ascii_alphanumeric()) && !name.is_empty())
        .collect()
}

/// Endpoints que responden audio o imágenes.
const BINARY: [&str; 3] = ["stream", "download", "getCoverArt"];

#[tokio::test]
async fn every_endpoint_says_the_same_in_xml_and_json() {
    let server = Server::new("same").await;
    let db = &server.st.db;
    let (one, two) = (server.song("1.mp3"), server.song("2.mp3"));
    let folder = server.json("getMusicFolders").await["musicFolders"]["musicFolder"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut ids = Vec::new();
    for name in ["una", "a borrar", "a borrar"] {
        ids.push(db.create_playlist(name, "admin", &[]).await.unwrap());
    }
    let list = ids[0];

    let calls = [
        "ping".into(),
        "getScanStatus".into(),
        "getIndexes".into(),
        "getArtists".into(),
        format!("getMusicDirectory?id={folder}"),
        format!("getMusicDirectory?id={folder}:Queen/Jazz"),
        "getArtist?id=Queen".into(),
        "getAlbum?id=album:Queen/Jazz".into(),
        format!("getSong?id={two}"),
        format!("getLyrics?id={one}"),
        format!("getLyrics?id={two}"),
        format!("getLyricsBySongId?id={one}"),
        format!("getLyricsBySongId?id={two}"),
        "search?query=Queen".into(),
        "search3?query=Queen".into(),
        "search3?query=nada".into(),
        "getRandomSongs".into(),
        "getMusicFolders".into(),
        "getGenres".into(),
        "getAlbumList2?type=newest".into(),
        "getAlbumList2?type=newest&musicFolderId=otra".into(),
        format!("setRating?id={one}&rating=4"),
        "getRatings".into(),
        // Lo que sigue lleva `starred`.
        format!("star?id={one}&albumId=album:Queen/Jazz&artistId=Queen"),
        "getStarred".into(),
        "getStarred2".into(),
        "getArtists".into(),
        "getAlbum?id=album:Queen/Jazz".into(),
        "search3?query=Queen".into(),
        format!("unstar?id={two}"),
        "getUser?username=admin".into(),
        "getUsers".into(),
        format!("createPlaylist?playlistId={list}&songId={one}&songId={two}"),
        format!("updatePlaylist?playlistId={list}&name=otra"),
        "getPlaylists".into(),
        format!("getPlaylist?id={list}"),
        "deletePlaylist?id={}".to_owned(),
        format!("scrobble?id={one}"),
        // Al final: borra de la DB lo que no es audio de verdad.
        "startScan".into(),
    ];
    let mut covered: Vec<&str> = calls.iter().map(|c| c.split('?').next().unwrap()).collect();
    covered.extend(BINARY);
    for endpoint in declared_endpoints() {
        assert!(covered.contains(&endpoint), "falta probar {endpoint}");
    }

    for call in &calls {
        let (mime, xml) = server.get(&call.replace("{}", &ids[1].to_string())).await;
        assert_eq!(mime, "application/xml", "{call}");
        let mut xml = from_xml(&xml);
        let mut json = from_json(&server.json(&call.replace("{}", &ids[2].to_string())).await);
        assert_eq!(xml.attrs["status"], "ok", "{call}: {xml:?}");
        // Lo que cambia entre un pedido y el siguiente.
        for response in [&mut xml, &mut json] {
            for (name, children) in &mut response.children {
                match name.as_str() {
                    "randomSongs" => children[0].children.get_mut("song").unwrap().sort(),
                    "scanStatus" => {
                        for value in children[0].attrs.values_mut() {
                            value.clear();
                        }
                    }
                    "playlist" => {
                        children[0].attrs.remove("changed");
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(xml, json, "{call}");
    }
}

#[tokio::test]
async fn json_lists_are_arrays_with_one_item_and_with_none() {
    let server = Server::new("lists").await;
    server
        .st
        .db
        .set_rating("admin", "/x", Some(3))
        .await
        .unwrap();
    let id = server.st.db.create_playlist("p", "admin", &[]).await;
    let id = id.unwrap();
    // (pedido, dónde está la lista, cuántos tiene)
    let lists = [
        ("getMusicFolders", "/musicFolders/musicFolder", 1),
        ("getIndexes", "/indexes/index", 1),
        ("getIndexes", "/indexes/index/0/artist", 1),
        ("getIndexes?musicFolderId=x", "/indexes/index", 0),
        ("getArtists", "/artists/index/0/artist", 1),
        ("getArtists?musicFolderId=x", "/artists/index", 0),
        ("getArtist?id=Queen", "/artist/album", 1),
        ("getAlbum?id=album:Queen/Jazz", "/album/song", 2),
        ("search?query=Uno", "/searchResult2/artist", 1),
        ("search3?query=Uno", "/searchResult3/artist", 1),
        ("search3?query=Uno", "/searchResult3/album", 1),
        ("search3?query=Uno", "/searchResult3/song", 1),
        ("search3?query=nada", "/searchResult3/artist", 0),
        ("search3?query=nada", "/searchResult3/album", 0),
        ("search3?query=nada", "/searchResult3/song", 0),
        ("getRandomSongs?size=1", "/randomSongs/song", 1),
        ("getRandomSongs?genre=x", "/randomSongs/song", 0),
        ("getGenres", "/genres/genre", 1),
        ("getAlbumList2?type=newest", "/albumList2/album", 1),
        ("getAlbumList2?type=newest&offset=9", "/albumList2/album", 0),
        ("getRatings", "/ratings/rating", 1),
        ("getStarred", "/starred/song", 0),
        ("getStarred2", "/starred2/artist", 0),
        ("getStarred2", "/starred2/album", 0),
        ("getStarred2", "/starred2/song", 0),
        ("getUsers", "/users/user", 1),
        ("getPlaylists", "/playlists/playlist", 1),
        (&format!("getPlaylist?id={id}"), "/playlist/entry", 0),
    ];
    for (call, pointer, count) in lists {
        let json = server.json(call).await;
        let list = json.pointer(pointer).and_then(Value::as_array);
        let list = list.unwrap_or_else(|| panic!("{call} {pointer}: {json}"));
        assert_eq!(list.len(), count, "{call} {pointer}: {json}");
    }
}

#[tokio::test]
async fn json_values_keep_their_type() {
    let server = Server::new("types").await;
    let json = server.json("getAlbum?id=album:Queen/Jazz").await;
    assert_eq!(json["status"], "ok");
    assert_eq!(json["version"], "1.16.1");
    let album = &json["album"];
    assert_eq!(album["songCount"], 2);
    assert_eq!(album["year"], 1978);
    assert_eq!(album["song"][0]["duration"], 2);
    assert_eq!(album["song"][0]["isDir"], false);
    assert_eq!(album["song"][0]["id"], album["song"][0]["coverArt"]);
    // Los ids son texto aunque parezcan números.
    let id = server.st.db.create_playlist("p", "admin", &[]).await;
    let id = id.unwrap().to_string();
    let json = server.json("getPlaylists").await;
    assert_eq!(json["playlists"]["playlist"][0]["id"], id);
    assert_eq!(json["playlists"]["playlist"][0]["public"], false);
    // El texto de un elemento va en `value`.
    let json = server.json("getGenres").await;
    let genre = serde_json::json!({"songCount": 2, "albumCount": 1, "value": "Rock"});
    assert_eq!(json["genres"]["genre"][0], genre);
    let song = server.song("1.mp3");
    let json = server.json(&format!("getLyrics?id={song}")).await;
    assert_eq!(json["lyrics"]["value"], "a < b\ny & z");
    let json = server.json("getUser?username=admin").await;
    assert_eq!(json["user"]["adminRole"], true);
    let json = server.json("getScanStatus").await;
    let status = serde_json::json!({"scanning": false, "count": 0});
    assert_eq!(json["scanStatus"], status);
}

/// Cada camino por el que sale un error: (URI, código).
fn failures() -> Vec<(String, u32)> {
    let auth = |call: &str| format!("/rest/{call}{AUTH}");
    vec![
        // Autenticación: parámetros, credenciales y versión.
        ("/rest/ping?x=1".into(), 10),
        ("/rest/ping?v=1.16.1&c=t".into(), 10),
        ("/rest/ping?v=1.16.1&c=t&apiKey=mal".into(), 44),
        ("/rest/ping?v=1.16.1&c=t&u=admin&p=mal".into(), 40),
        ("/rest/ping?v=1.16.1&c=t&u=admin&t=mal&s=x".into(), 41),
        ("/rest/ping?v=1.16.1&c=t&u=admin&apiKey=clave".into(), 43),
        ("/rest/ping?v=0.9.0&c=t&apiKey=clave".into(), 20),
        ("/rest/ping?v=1.99.0&c=t&apiKey=clave".into(), 30),
        // Handlers, también los que responden binario.
        (auth("getAlbum?"), 10),
        (auth("getAlbum?id=no&"), 70),
        (auth("getMusicDirectory?id=no&"), 70),
        (auth("getUser?username=no&"), 70),
        (auth("getPlaylist?id=99&"), 70),
        (auth("getPlaylist?id=x&"), 10),
        (auth("stream?id=/no&"), 70),
        (auth("stream?"), 10),
        (auth("download?id=/no&"), 70),
        (auth("getCoverArt?id=/no&"), 70),
    ]
}

#[tokio::test]
async fn errors_come_in_the_requested_format() {
    let server = Server::new("errors").await;
    for (uri, code) in failures() {
        for f in ["", "&f=xml", "&f=otro"] {
            let (mime, body) = server.raw(&format!("{uri}{f}")).await;
            assert_eq!(mime, "application/xml", "{uri}{f}");
            let error = from_xml(&body);
            assert_eq!(error.attrs["status"], "failed", "{uri}{f}");
            let error = &error.children["error"][0];
            assert_eq!(error.attrs["code"], code.to_string(), "{uri}{f}");
        }
        let (mime, body) = server.raw(&format!("{uri}&f=json")).await;
        assert_eq!(mime, "application/json", "{uri}");
        let json: Value = serde_json::from_str(&body).unwrap();
        let response = &json["subsonic-response"];
        assert_eq!(response["status"], "failed", "{uri}");
        assert_eq!(response["error"]["code"], code, "{uri}");
        assert!(response["error"]["message"].is_string(), "{uri}");

        let (mime, jsonp) = server.raw(&format!("{uri}&f=jsonp&callback=cb")).await;
        assert_eq!(mime, "text/javascript; charset=utf-8", "{uri}");
        assert_eq!(jsonp, format!("cb({body});"), "{uri}");
    }
}

#[tokio::test]
async fn binary_answers_ignore_the_format() {
    let server = Server::new("binary").await;
    let song = server.song("1.mp3");
    for (endpoint, expected) in [
        ("stream", "audio/mpeg"),
        ("download", "audio/mpeg"),
        ("getCoverArt", "image/jpeg"),
    ] {
        for f in ["xml", "json", "jsonp&callback=cb"] {
            let (mime, body) = server.get(&format!("{endpoint}?id={song}&f={f}")).await;
            assert_eq!(mime, expected, "{endpoint} {f}");
            assert!(!body.contains("subsonic-response"), "{endpoint} {f}");
        }
    }
}

#[tokio::test]
async fn a_bad_callback_is_rejected_before_doing_anything() {
    let server = Server::new("callback").await;
    for callback in ["", "&callback=", "&callback=alert(1)//", "&callback=a%0Ab"] {
        let call = format!("createPlaylist?name=x&f=jsonp{callback}");
        let (mime, body) = server.get(&call).await;
        assert_eq!(mime, "application/json", "{call}");
        assert!(body.contains(r#""code":10"#), "{call}: {body}");
        assert!(!body.contains("alert"), "{call}: {body}");
    }
    let lists = server.st.db.playlists_of("admin").await.unwrap();
    assert!(lists.is_empty(), "{lists:?}");
}

#[tokio::test]
async fn control_characters_do_not_break_the_document() {
    let server = Server::new("control").await;
    let mut song = server.st.db.random_songs(None, None, 1).await.unwrap();
    song[0].title = "a\u{1}b\u{0}c".into();
    server.st.db.upsert_media_file(&song[0]).await.unwrap();
    let id = encode(&song[0].path);
    let (_, xml) = server.get(&format!("getSong?id={id}")).await;
    assert!(xml.contains("title=\"a\u{fffd}b\u{fffd}c\""), "{xml}");
    let json = server.json(&format!("getSong?id={id}")).await;
    assert_eq!(json["song"]["title"], "a\u{1}b\u{0}c");
}

#[tokio::test]
async fn head_announces_the_length_of_the_document() {
    let server = Server::new("head").await;
    let (_, body) = server.get("getGenres?f=json").await;
    let req = Request::head(format!("/rest/getGenres?f=json&{AUTH}"));
    let req = req.body(Body::empty()).unwrap();
    let res = router(server.st.clone()).oneshot(req).await.unwrap();
    assert_eq!(res.headers()["content-type"], "application/json");
    assert_eq!(res.headers()["content-length"], body.len().to_string());
    let empty = axum::body::to_bytes(res.into_body(), 10).await.unwrap();
    assert!(empty.is_empty());
}
