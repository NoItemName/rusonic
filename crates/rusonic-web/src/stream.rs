//! Entrega de audio para el reproductor web:
//! `GET /stream?path=<path>&quality=saver`.
//!
//! Con `quality=saver`, la versión liviana que dé `Library::light_audio`; si
//! no hay, y en cualquier otro caso, el archivo original. Siempre es un
//! archivo completo, así que los dos tienen tamaño y `Range` para saltar. Se
//! lee en streaming (64 KiB, sin cargar el archivo en memoria).

use axum::body::Body;
use axum::extract::{Extension, RawQuery, State};
use axum::http::header::{
    HeaderValue, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE, RANGE,
};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusonic_core::User;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use crate::access::song_for;
use crate::WebState;

/// Chunk de lectura del archivo (64 KiB).
const CHUNK: usize = 64 * 1024;

/// Corto, como en las portadas: alcanza para que el tema precargado no se
/// vuelva a bajar. Al vencer, el navegador lo confirma con el ETag.
const CACHE: &str = "private, max-age=600";

/// `GET /stream?path=<path>&quality=saver`: audio de una pista, con Range.
pub(crate) async fn stream(
    State(state): State<WebState>,
    RawQuery(query): RawQuery,
    Extension(user): Extension<User>,
    headers: axum::http::HeaderMap,
) -> Response {
    let Some(path) = query_param(query.as_deref(), "path") else {
        return error(StatusCode::BAD_REQUEST, "falta el parámetro path");
    };
    let file = match song_for(&state, &user, &path).await {
        Ok(Some(f)) => f,
        Ok(None) => return error(StatusCode::NOT_FOUND, "pista no encontrada"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "error de base de datos"),
    };

    let saver = query_param(query.as_deref(), "quality").is_some_and(|q| q == "saver");
    // Pista virtual de un cue: los bytes del archivo físico no son la pista
    // (son el álbum entero); se sirve solo la versión liviana convertida
    // del trozo, haya o no pedido saver.
    let light = if saver || file.is_virtual() {
        state.library.light_audio(&file).await
    } else {
        None
    };
    let (mut file_handle, mime) = match light {
        Some(light) => (light, "audio/ogg"),
        // Sin conversión posible (sin ffmpeg o el original ya es liviano):
        // la pista virtual no se puede servir en crudo.
        None if file.is_virtual() => {
            return error(StatusCode::NOT_FOUND, "pista virtual sin conversión");
        }
        None => match tokio::fs::File::open(&file.path).await {
            Ok(original) => (original, content_type(&file.format)),
            Err(_) => return error(StatusCode::NOT_FOUND, "archivo ilegible"),
        },
    };
    let meta = match file_handle.metadata().await {
        Ok(m) => m,
        Err(_) => return error(StatusCode::NOT_FOUND, "archivo ilegible"),
    };
    let size = meta.len();

    // Cambia con el archivo; la versión liviana y la original no coinciden.
    let modified = meta.modified().ok();
    let modified = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    let etag = format!("\"{size:x}-{:x}\"", modified.unwrap_or_default().as_nanos());
    if crate::cover::is_cached(&headers, &etag) {
        let cache = [(CACHE_CONTROL, CACHE), (ETAG, etag.as_str())];
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }

    // Con If-Range, el rango solo vale si el navegador tiene esta versión.
    let same_version = headers.get(IF_RANGE).is_none_or(|v| *v == *etag);
    let range_hdr = headers.get(RANGE).filter(|_| same_version);
    let range_hdr = range_hdr.and_then(|v| v.to_str().ok());
    let range = range_hdr.and_then(|h| parse_range(h, size));
    if range_hdr.is_some() && range.is_none() {
        // Rango pedible pero insatisfiable: 416 con el tamaño total.
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(
                CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{size}"))
                    .unwrap_or_else(|_| HeaderValue::from_static("bytes */0")),
            )
            .body(Body::empty())
            .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "builder roto"));
    }

    let (start, len) = range.unwrap_or((0, size));
    let mut builder = Response::builder()
        .status(if range.is_some() {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(CONTENT_TYPE, HeaderValue::from_static(mime))
        .header(CACHE_CONTROL, HeaderValue::from_static(CACHE))
        .header(ETAG, &etag)
        .header(CONTENT_LENGTH, len)
        .header("Accept-Ranges", "bytes");
    if let Some((s, l)) = range {
        // `l` >= 1 siempre: parse_range garantiza end >= start.
        let end = s + l - 1;
        let value = HeaderValue::from_str(&format!("bytes {s}-{end}/{size}"))
            .unwrap_or_else(|_| HeaderValue::from_static("bytes */0"));
        builder = builder.header(CONTENT_RANGE, value);
    }

    // Seek al inicio del rango (los rangos parciales leen desde `start`).
    if start > 0 && file_handle.seek(SeekFrom::Start(start)).await.is_err() {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "seek fallido");
    }
    let reader = file_handle.take(len);
    let body = Body::from_stream(ReaderStream::with_capacity(reader, CHUNK));
    builder
        .body(body)
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "builder roto"))
}

/// Content-Type según la extensión del formato.
fn content_type(format: &str) -> &'static str {
    match format {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "m4a" | "aac" => "audio/mp4",
        _ => "application/octet-stream",
    }
}

/// Parsea un header Range simple: `bytes=a-b`, `bytes=a-` o `bytes=-N`.
/// None si el formato no es reconocido o el rango es insatisfiable.
fn parse_range(hdr: &str, size: u64) -> Option<(u64, u64)> {
    let spec = hdr.strip_prefix("bytes=")?.trim();
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.trim().is_empty() {
        // Sufijo: últimos N bytes (RFC 7233: si N > tamaño, todo el archivo).
        let n: u64 = end_s.trim().parse().ok()?;
        if n == 0 || size == 0 {
            return None;
        }
        let n = n.min(size);
        return Some((size - n, n));
    }
    let start: u64 = start_s.trim().parse().ok()?;
    if start >= size {
        return None;
    }
    let end = if end_s.trim().is_empty() {
        size - 1
    } else {
        // Un fin más allá del archivo es válido y se recorta.
        end_s.trim().parse::<u64>().ok()?.min(size - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end - start + 1))
}

/// Extrae un parámetro de la query string.
fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    let query = query?;
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        if k == key && !v.is_empty() {
            return Some(v.into_owned());
        }
    }
    None
}

/// Respuesta de error simple (texto plano).
fn error(status: StatusCode, msg: &str) -> Response {
    (status, msg.to_string()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioFuture, Library};
    use axum::body::Body;
    use axum::http::Request;
    use rusonic_core::MediaFile;
    use std::path::PathBuf;
    use tower::ServiceExt;

    /// DB con una pista `t.mp3` (10 bytes) en un dir temporal único por test.
    async fn state_with_track(name: &str) -> (WebState, PathBuf) {
        let db = rusonic_db::Db::open_in_memory().await.unwrap();
        let dir =
            std::env::temp_dir().join(format!("rusonic-web-stream-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mp3");
        std::fs::write(&path, b"audio-data").unwrap();
        db.upsert_media_file(&rusonic_core::MediaFile {
            path: path.to_string_lossy().into_owned(),
            title: "T".into(),
            artist: Some("A".into()),
            album: Some("Al".into()),
            album_artist: None,
            track: Some(1),
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(1000),
            size: 10,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            physical_path: None,
            start_ms: None,
        })
        .await
        .unwrap();
        (WebState::new(db), path)
    }

    fn uri_for(path: &std::path::Path) -> String {
        let q = form_urlencoded::Serializer::new(String::new())
            .append_pair("path", &path.to_string_lossy())
            .finish();
        format!("/stream?{q}")
    }

    async fn get(uri: &str, range: Option<&str>, st: WebState) -> Response {
        let mut b = Request::builder().uri(uri);
        if let Some(r) = range {
            b = b.header(RANGE, r);
        }
        let admin = rusonic_core::User {
            username: "root".into(),
            password_hash: String::new(),
            api_key: None,
            admin: true,
        };
        let with_user = axum::middleware::from_fn(
            move |mut req: axum::http::Request<Body>, next: axum::middleware::Next| {
                let admin = admin.clone();
                async move {
                    req.extensions_mut().insert(admin);
                    next.run(req).await
                }
            },
        );
        axum::Router::new()
            .route("/stream", axum::routing::get(stream))
            .layer(with_user)
            .with_state(st)
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn body_of(res: Response) -> Vec<u8> {
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn stream_serves_whole_file() {
        let (st, path) = state_with_track("whole").await;
        let res = get(&uri_for(&path), None, st).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "audio/mpeg");
        assert_eq!(res.headers()["accept-ranges"], "bytes");
        assert_eq!(body_of(res).await.as_slice(), b"audio-data");
    }

    #[tokio::test]
    async fn stream_range_partial() {
        let (st, path) = state_with_track("partial").await;
        let res = get(&uri_for(&path), Some("bytes=2-5"), st).await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.headers()["content-range"], "bytes 2-5/10");
        // "audio-data"[2..=5] == "dio-"
        assert_eq!(body_of(res).await.as_slice(), b"dio-");
    }

    #[tokio::test]
    async fn stream_suffix_range() {
        let (st, path) = state_with_track("suffix").await;
        let res = get(&uri_for(&path), Some("bytes=-4"), st).await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(res.headers()["content-range"], "bytes 6-9/10");
        assert_eq!(body_of(res).await.as_slice(), b"data");
    }

    #[tokio::test]
    async fn stream_unsatisfiable_range_is_416() {
        let (st, path) = state_with_track("unsat").await;
        let res = get(&uri_for(&path), Some("bytes=99-200"), st).await;
        assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(res.headers()["content-range"], "bytes */10");
    }

    #[tokio::test]
    async fn stream_missing_path_is_400() {
        let (st, _) = state_with_track("missing").await;
        let res = get("/stream", None, st).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn stream_unknown_track_is_404() {
        let (st, _) = state_with_track("unknown").await;
        let res = get("/stream?path=/no/existe.mp3", None, st).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn stream_missing_file_on_disk_is_404() {
        let (st, path) = state_with_track("gone").await;
        std::fs::remove_file(&path).unwrap();
        let res = get(&uri_for(&path), None, st).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn query_param_decodes_percent_hash() {
        // El id de una pista virtual termina en `#NN`; viaja como `%23`
        // porque un `#` crudo en la query lo corta el parser de la URI.
        assert_eq!(
            query_param(Some("path=/m/A/album.flac%2302"), "path").as_deref(),
            Some("/m/A/album.flac#02")
        );
        assert_eq!(
            query_param(Some("path=/m/a.mp3"), "path").as_deref(),
            Some("/m/a.mp3")
        );
    }

    /// Biblioteca de prueba: la versión liviana de la pista es su `physical_path`
    /// con extensión `.light` (solo pistas virtuales).
    struct CueLight;

    impl Library for CueLight {
        fn start_scan(&self) {}

        fn light_audio<'a>(&'a self, track: &'a MediaFile) -> AudioFuture<'a> {
            let light = track
                .physical_path
                .as_deref()
                .unwrap_or(&track.path)
                .to_string()
                + ".light";
            Box::pin(async move { tokio::fs::File::open(light).await.ok() })
        }
    }

    /// DB con una pista virtual `t.flac#02` cuyo físico existe.
    async fn state_with_virtual(name: &str) -> (WebState, PathBuf) {
        let db = rusonic_db::Db::open_in_memory().await.unwrap();
        let dir =
            std::env::temp_dir().join(format!("rusonic-web-virtual-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("t.flac"), b"album-entero").unwrap();
        db.upsert_media_file(&rusonic_core::MediaFile {
            path: dir.join("t.flac#02").to_string_lossy().into_owned(),
            title: "T".into(),
            artist: Some("A".into()),
            album: Some("Al".into()),
            album_artist: None,
            track: Some(2),
            disc: None,
            year: None,
            genre: None,
            duration_ms: Some(5000),
            size: 10,
            mtime: 0,
            format: "flac".into(),
            root: String::new(),
            physical_path: Some(dir.join("t.flac").to_string_lossy().into_owned()),
            start_ms: Some(5000),
        })
        .await
        .unwrap();
        (
            WebState::new(db).with_library(std::sync::Arc::new(CueLight)),
            dir,
        )
    }

    #[tokio::test]
    async fn stream_virtual_track_without_conversion_is_404() {
        let (st, dir) = state_with_virtual("none").await;
        let res = get(&uri_for(&dir.join("t.flac#02")), None, st).await;
        // Nunca salen bytes crudos del físico (el álbum entero).
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn stream_virtual_track_serves_the_converted_piece() {
        let (st, dir) = state_with_virtual("served").await;
        std::fs::write(dir.join("t.flac.light"), b"trozo-5s").unwrap();
        let res = get(&uri_for(&dir.join("t.flac#02")), None, st).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "audio/ogg");
        assert_eq!(body_of(res).await.as_slice(), b"trozo-5s");
    }

    #[test]
    fn parse_range_variants() {
        assert_eq!(parse_range("bytes=0-9", 10), Some((0, 10)));
        assert_eq!(parse_range("bytes=5-", 10), Some((5, 5)));
        assert_eq!(parse_range("bytes=5-99", 10), Some((5, 5)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 3)));
        assert_eq!(parse_range("bytes=20-", 10), None);
        assert_eq!(parse_range("bytes=5-2", 10), None);
        assert_eq!(parse_range("items=0-1", 10), None);
        assert_eq!(parse_range("bytes=-0", 10), None);
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type("mp3"), "audio/mpeg");
        assert_eq!(content_type("flac"), "audio/flac");
        assert_eq!(content_type("ogg"), "audio/ogg");
        assert_eq!(content_type("opus"), "audio/opus");
        assert_eq!(content_type("wav"), "audio/wav");
        assert_eq!(content_type("m4a"), "audio/mp4");
        assert_eq!(content_type("xyz"), "application/octet-stream");
    }
}
