//! Handlers de entrega de audio: getStream / download.
//!
//! Modelo de IDs (igual que browse): el `id` de una pista es su path. Se
//! sirve el archivo original con lectura en streaming (no se carga el
//! archivo completo en memoria) y soporte de `Range` (206 Partial Content)
//! para seek, incluido multi-rango (`multipart/byteranges`, RFC 7233).
//!
//! El transcode vía ffmpeg NO sirve 206 exacto: el pipe no tiene tamaño
//! conocido, así que un rango se aproxima como offset de inicio en segundos
//! (`-ss`, con tamaño estimado desde duración y bitrate, como el reference)
//! y se responde 200 (seek best-effort, sin Accept-Ranges).

use axum::body::Body;
use axum::extract::{RawQuery, State};
use axum::http::header::{
    HeaderValue, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE,
};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use rusonic_core::User;
use rusonic_transcode::Transcoder;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

use crate::SubsonicState;

/// Chunk de lectura del archivo (64 KiB).
const CHUNK: usize = 64 * 1024;

/// Padding de la estimación de tamaño del transcode (segundos), igual que
/// `TranscodeEstimateTimePadding` del reference (default 10s).
const TRANSCODE_TIME_PADDING_S: f64 = 10.0;

/// Padding extra de la estimación de tamaño (bytes), igual que
/// `TranscodeEstimateBytePadding` del reference (default 1KB).
const TRANSCODE_BYTE_PADDING_B: u64 = 1024;

/// `GET /rest/stream?id=<path>`: el archivo original, o convertido si así lo
/// piden `format` o `maxBitRate`.
pub async fn stream(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    headers: axum::http::HeaderMap,
) -> Response {
    serve(
        &state,
        &user,
        query.as_deref(),
        false,
        headers.get(RANGE).and_then(|v| v.to_str().ok()),
    )
    .await
}

/// `GET /rest/download?id=<path>`: misma entrega pero como adjunto
/// (Content-Disposition: attachment).
pub async fn download(
    State(state): State<SubsonicState>,
    RawQuery(query): RawQuery,
    user: Extension<User>,
    headers: axum::http::HeaderMap,
) -> Response {
    serve(
        &state,
        &user,
        query.as_deref(),
        true,
        headers.get(RANGE).and_then(|v| v.to_str().ok()),
    )
    .await
}

async fn serve(
    state: &SubsonicState,
    user: &User,
    query: Option<&str>,
    attachment: bool,
    range_hdr: Option<&str>,
) -> Response {
    let params = crate::browse::params(query);
    let Some(id) = crate::browse::param(&params, "id") else {
        return crate::auth::api_error(10, "Required parameter is missing.", None);
    };
    let scope = match crate::access::scope_for(state, user).await {
        Ok(s) => s,
        Err(e) => return crate::browse::internal(e),
    };
    let file = match state.db.song_by_path(id).await {
        Ok(Some(f)) if crate::access::allowed(&f.root, scope.as_deref()) => f,
        Ok(_) => {
            return crate::auth::api_error(70, "The requested data was not found.", None);
        }
        Err(e) => return crate::browse::internal(e),
    };

    // El límite es para escuchar: una descarga lo ignora. 0 es sin límite.
    let max_bitrate = crate::browse::param(&params, "maxBitRate")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|kbps| *kbps > 0 && !attachment);
    let format = crate::browse::param(&params, "format");
    // Pista virtual: nunca salen bytes crudos (el físico es el álbum entero
    // y cortar por bytes no entrega la pista). Siempre por ffmpeg.
    if file.is_virtual() {
        let target = virtual_target_format(format, &file.format);
        return serve_transcoded(
            state,
            &file,
            target,
            max_bitrate,
            &params,
            attachment,
            range_hdr,
        )
        .await;
    }
    if let Some(target) = target_format(&file, format, max_bitrate, state.transcoder.available()) {
        return serve_transcoded(
            state,
            &file,
            target,
            max_bitrate,
            &params,
            attachment,
            range_hdr,
        )
        .await;
    }

    let file_handle = match tokio::fs::File::open(&file.path).await {
        Ok(f) => f,
        Err(_) => {
            return crate::auth::api_error(70, "The requested data was not found.", None);
        }
    };
    let size = match file_handle.metadata().await {
        Ok(m) => m.len(),
        Err(_) => {
            return crate::auth::api_error(70, "The requested data was not found.", None);
        }
    };

    // Range: `bytes=a-b`, `bytes=a-`, `bytes=-N` o lista separada por comas
    // (multi-rango). Sin header -> archivo completo.
    let ranges = range_hdr.and_then(|h| parse_ranges(h, size));
    if range_hdr.is_some() && ranges.is_none() {
        // Rango pedible pero insatisfiable: 416 (el header dice el tamaño).
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(CONTENT_RANGE, format!("bytes */{size}"))
            .body(Body::from(format!("file size: {size}")))
            .unwrap_or_else(|_| crate::auth::api_error(0, "A generic error.", None));
    }
    let ranges = ranges.unwrap_or_default();
    if ranges.len() > 1 {
        // Multi-rango: 206 con cuerpo multipart/byteranges (RFC 7233).
        return multipart_response(file_handle, &file.format, size, &ranges, attachment, id).await;
    }

    let (start, len) = ranges.first().copied().unwrap_or((0, size));
    let partial = !ranges.is_empty();
    let mut builder = Response::builder();
    if partial {
        builder = builder.status(StatusCode::PARTIAL_CONTENT).header(
            CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", start + len - 1),
        );
    }
    let mut builder = builder
        .header(CONTENT_TYPE, Transcoder::content_type(&file.format))
        .header(CONTENT_LENGTH, len)
        .header(axum::http::header::ACCEPT_RANGES, "bytes");
    if attachment {
        builder = builder.header(
            CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename=\"{}\"", file_name(id)))
                .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
        );
    }
    match body_from(file_handle, start, len).await {
        Ok(body) => builder
            .body(body)
            .unwrap_or_else(|_| crate::auth::api_error(0, "A generic error.", None)),
        Err(_) => crate::auth::api_error(70, "The requested data was not found.", None),
    }
}

/// A qué formato convertir la pista; None para mandar el original.
///
/// Un `format` distinto del nativo siempre convierte, y `raw` nunca. Si no, se
/// convierte solo cuando la pista supera `maxBitRate`: a Opus, que es lo que
/// mejor suena con pocos datos, o a mp3 si la app lo pidió por nombre. Como en
/// ese caso la app no pidió convertir, sin ffmpeg recibe el original.
fn target_format<'a>(
    file: &rusonic_core::MediaFile,
    format: Option<&'a str>,
    max_bitrate: Option<u32>,
    ffmpeg: bool,
) -> Option<&'a str> {
    match format {
        Some("raw") => None,
        Some(format) if format != file.format => Some(format),
        _ if !ffmpeg || !file.exceeds_bitrate(max_bitrate?) => None,
        Some("mp3") => Some("mp3"),
        _ => Some("opus"),
    }
}

/// A qué formato convertir una pista virtual; nunca None (los bytes crudos
/// del físico son el álbum entero, no la pista).
///
/// El `format` pedido se usa si es otro contenedor; si no, se remuxa al
/// formato del propio archivo (para poder servir la pista con `-t`).
fn virtual_target_format<'a>(format: Option<&'a str>, container: &'a str) -> &'a str {
    match format {
        Some(f) if f != "raw" && f != container => f,
        _ => container,
    }
}

/// Entrega transcodeada vía ffmpeg.
///
/// Con `Range` (o `offsetSeconds`): el pipe de ffmpeg no tiene tamaño
/// conocido, así que se responde 200 (igual que el reference, que solo
/// saltea bytes y deja el tamaño estimado). El rango se aproxima como
/// offset de inicio en segundos: `offsetSeconds` salta primero y el rango
/// se aplica sobre los bytes restantes, estimando el tamaño del stream
/// (duración x bitrate) para convertir bytes a segundos. Sin estimación
/// posible, el rango se ignora (200 del archivo completo).
async fn serve_transcoded(
    state: &SubsonicState,
    file: &rusonic_core::MediaFile,
    format: &str,
    max_bitrate: Option<u32>,
    params: &[(String, String)],
    attachment: bool,
    range_hdr: Option<&str>,
) -> Response {
    if !Transcoder::supports(format) {
        let msg = format!("Formato no soportado: {format}");
        return crate::auth::api_error(10, &msg, None);
    }
    if !state.transcoder.available() {
        return crate::auth::api_error(0, "Sorry, transcoding is not available.", None);
    }
    let client_offset =
        crate::browse::param(params, "offsetSeconds").and_then(|v| v.parse::<f64>().ok());

    // Estimación de tamaño del stream (reference: getExpectedLength). En una
    // virtual la duración es la de la pista, que es lo que se sirve.
    let kbps = max_bitrate.map(|max| Transcoder::bitrate_for(format, max));
    let estimate = estimate_transcoded_size(file, kbps);

    // Range sobre el stream: se aproxima como offset de inicio en segundos
    // (ffmpeg -ss, best-effort). Se convierte bytes->segundos con la
    // duración y la estimación (reference: byteOffset = est * secs / dur).
    // El seek final es: inicio de la pista + rango + offsetSeconds.
    let range_secs = range_hdr.and_then(|hdr| {
        let (start, _len) = parse_ranges(hdr, estimate?)?.first().copied()?;
        let dur_ms = file.duration_ms.filter(|ms| *ms > 0)?;
        Some(start as f64 * (dur_ms as f64 / 1000.0) / estimate? as f64)
    });

    let req = transcode_request(file, format, max_bitrate, client_offset, range_secs);
    let stdout = match state.transcoder.spawn(&req).await {
        Ok(s) => s,
        Err(rusonic_core::CoreError::NotFound(_)) => {
            return crate::auth::api_error(70, "The requested data was not found.", None);
        }
        Err(e) => return crate::browse::internal(e),
    };
    let mut builder = Response::builder().header(CONTENT_TYPE, Transcoder::content_type(format));
    if attachment {
        builder = builder.header(
            CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!(
                "attachment; filename=\"{}\"",
                file_name(&file.path)
            ))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
        );
    }
    let body = Body::from_stream(ReaderStream::with_capacity(stdout, CHUNK));
    builder
        .body(body)
        .unwrap_or_else(|_| crate::auth::api_error(0, "A generic error.", None))
}

/// Arma el request de transcode de `file` hacia `format`.
///
/// Seek = inicio de la pista (INDEX 01 del cue, 0 si no hay) + rango +
/// `offsetSeconds`. `duration_ms` corta la pista menos lo que el cliente ya
/// saltó (solo virtuales: en un físico el seek ya acota el archivo). El
/// remux (`copy`) solo si el destino es el formato del container y no hay
/// bitrate nuevo.
fn transcode_request(
    file: &rusonic_core::MediaFile,
    format: &str,
    max_bitrate: Option<u32>,
    client_offset: Option<f64>,
    range_secs: Option<f64>,
) -> rusonic_transcode::TranscodeRequest {
    let track_start = file.start_ms.unwrap_or(0) as f64 / 1000.0;
    let has_seek = track_start > 0.0 || client_offset.is_some() || range_secs.is_some();
    let offset_seconds =
        has_seek.then(|| track_start + range_secs.unwrap_or(0.0) + client_offset.unwrap_or(0.0));

    let duration_ms = if file.is_virtual() {
        file.duration_ms
            .map(|ms| (ms as f64 - client_offset.unwrap_or(0.0) * 1000.0).max(0.0) as u64)
    } else {
        None
    };

    // Sin recodificar solo cuando el destino es el formato del container y
    // no hay bitrate nuevo (remux barato con `-c copy`).
    let container_is = file.container.as_deref().map(|p| {
        p.rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    });
    let copy = container_is.as_deref() == Some(format) && max_bitrate.is_none();

    rusonic_transcode::TranscodeRequest {
        // El path físico es el del container cuando la pista es virtual;
        // el id con `#NN` no existe en disco.
        path: file.container.clone().unwrap_or_else(|| file.path.clone()),
        format: format.to_string(),
        max_bitrate,
        offset_seconds,
        duration_ms,
        copy,
    }
}

/// Tamaño estimado del stream transcodeado: duración x bitrate + padding
/// (reference: `getExpectedLength`). None si falta duración o bitrate.
fn estimate_transcoded_size(
    file: &rusonic_core::MediaFile,
    max_bitrate: Option<u32>,
) -> Option<u64> {
    let dur_ms = file.duration_ms?;
    let kbps = max_bitrate.filter(|b| *b > 0)?;
    let secs = dur_ms as f64 / 1000.0;
    let bytes = (secs + TRANSCODE_TIME_PADDING_S) * (kbps as f64) * 1000.0 / 8.0;
    Some((bytes as u64) + TRANSCODE_BYTE_PADDING_B)
}

/// Respuesta multipart/byteranges (RFC 7233) para multi-rango.
///
/// Cada parte lleva su propio header `Content-Type` y `Content-Range`
/// (ambos requeridos por la RFC) y los bytes del rango. El boundary es
/// aleatorio (hex de 8 bytes) y se declara en el Content-Type.
async fn multipart_response(
    mut file: tokio::fs::File,
    format: &str,
    size: u64,
    ranges: &[(u64, u64)],
    attachment: bool,
    id: &str,
) -> Response {
    let boundary = random_boundary();
    let ctype = Transcoder::content_type(format);

    // Pre-cargar los rangos en memoria (cada parte es chica: seek + take).
    // Si un rango falla la lectura se responde 416 en vez de un cuerpo
    // multipart truncado.
    let mut parts: Vec<(Vec<u8>, String)> = Vec::with_capacity(ranges.len());
    for &(start, len) in ranges {
        let bytes = match read_range(&mut file, start, len).await {
            Ok(b) => b,
            Err(_) => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(CONTENT_RANGE, format!("bytes */{size}"))
                    .body(Body::from(format!("file size: {size}")))
                    .unwrap_or_else(|_| crate::auth::api_error(0, "A generic error.", None));
            }
        };
        parts.push((
            bytes,
            format!(
                "Content-Type: {ctype}\r\nContent-Range: bytes {start}-{}/{}\r\n\r\n",
                start + len - 1,
                size
            ),
        ));
    }

    let mut body = Vec::with_capacity(parts.iter().map(|(b, _)| b.len()).sum::<usize>() + 256);
    for (bytes, header) in &parts {
        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(header.as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");

    let mut builder = Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .header(
            CONTENT_TYPE,
            HeaderValue::from_str(&format!("multipart/byteranges; boundary={boundary}"))
                .unwrap_or_else(|_| HeaderValue::from_static("multipart/byteranges")),
        )
        .header(CONTENT_LENGTH, body.len())
        .header(axum::http::header::ACCEPT_RANGES, "bytes");
    if attachment {
        builder = builder.header(
            CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename=\"{}\"", file_name(id)))
                .unwrap_or_else(|_| HeaderValue::from_static("attachment")),
        );
    }
    builder
        .body(Body::from(body))
        .unwrap_or_else(|_| crate::auth::api_error(0, "A generic error.", None))
}

/// Lee `len` bytes desde `start` con el mismo handle (seek entre rangos).
async fn read_range(file: &mut tokio::fs::File, start: u64, len: u64) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(start)).await?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf).await?;
    Ok(buf)
}

/// Boundary aleatorio para el multipart (hex de 8 bytes).
fn random_boundary() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Lee `len` bytes desde `start` en streaming (.ReaderStream + take).
async fn body_from(mut file: tokio::fs::File, start: u64, len: u64) -> std::io::Result<Body> {
    if start > 0 {
        file.seek(SeekFrom::Start(start)).await?;
    }
    let reader = file.take(len);
    Ok(Body::from_stream(ReaderStream::with_capacity(
        reader, CHUNK,
    )))
}

/// Parsea un header `Range` con rangos separados por comas (multi-rango,
/// RFC 7233). Cada rango acepta `bytes=a-b`, `bytes=a-` y `bytes=-N`.
/// Devuelve None si la lista es inválida o si TODOS los rangos son
/// insatisfiables (el caller responde 416); si al menos uno es válido,
/// los insatisfiables se descartan silenciosamente.
fn parse_ranges(hdr: &str, size: u64) -> Option<Vec<(u64, u64)>> {
    let spec = hdr.strip_prefix("bytes=")?;
    let mut ranges = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if let Some(r) = parse_range(part, size) {
            ranges.push(r);
        }
    }
    if ranges.is_empty() {
        None
    } else {
        Some(ranges)
    }
}

/// Parsea un rango individual (`a-b`, `a-`, `-N`) contra `size`.
/// None si es inválido o insatisfiable.
fn parse_range(spec: &str, size: u64) -> Option<(u64, u64)> {
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        // Sufijo: últimos N bytes.
        let n: u64 = end_s.trim().parse().ok()?;
        if n == 0 || n > size {
            return None;
        }
        Some((size - n, n))
    } else {
        let start: u64 = start_s.trim().parse().ok()?;
        if start >= size {
            return None;
        }
        let end = if end_s.trim().is_empty() {
            size - 1
        } else {
            end_s.trim().parse::<u64>().ok()?.min(size - 1)
        };
        if end < start {
            return None;
        }
        Some((start, end - start + 1))
    }
}

fn file_name(id: &str) -> &str {
    let name = id.rsplit('/').next().unwrap_or(id);
    // Pista virtual (`<físico>#NN`): el sufijo no existe en disco; se quita
    // para que el nombre del archivo descargado sea presentable.
    if let Some(pos) = name.rfind('#') {
        let suffix = &name[pos + 1..];
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) {
            return &name[..pos];
        }
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_format_respects_the_limit_and_the_explicit_format() {
        let song = |format: &str, kbps: u64| rusonic_core::MediaFile {
            duration_ms: Some(240_000),
            size: 240 * kbps * 1000 / 8,
            format: format.into(),
            ..media_stub()
        };
        let (flac, mp3) = (song("flac", 900), song("mp3", 320));
        for (file, format, max, target) in [
            (&flac, None, None, None),
            (&flac, None, Some(128), Some("opus")),
            (&flac, None, Some(1000), None),
            (&flac, Some("flac"), Some(128), Some("opus")),
            (&flac, Some("raw"), Some(128), None),
            (&flac, Some("mp3"), None, Some("mp3")),
            (&mp3, None, Some(320), None),
            (&mp3, None, Some(192), Some("opus")),
            (&mp3, Some("mp3"), Some(192), Some("mp3")),
            (&mp3, Some("mp3"), Some(320), None),
        ] {
            let got = target_format(file, format, max, true);
            assert_eq!(got, target, "{} {format:?} {max:?}", file.format);
        }
        // Sin ffmpeg solo falla lo que se pidió por nombre.
        assert_eq!(target_format(&flac, None, Some(128), false), None);
        assert_eq!(target_format(&flac, Some("mp3"), None, false), Some("mp3"));
        // Sin duración no se sabe el bitrate: gana el límite.
        assert_eq!(
            target_format(&media_stub(), None, Some(320), true),
            Some("opus")
        );
    }

    #[test]
    fn file_name_takes_last_segment() {
        assert_eq!(file_name("/m/Queen/Jazz/01 t.mp3"), "01 t.mp3");
        assert_eq!(file_name("singles.mp3"), "singles.mp3");
        assert_eq!(file_name("sin-slash"), "sin-slash");
    }

    #[test]
    fn file_name_strips_virtual_track_suffix() {
        // `<físico>#NN`: el sufijo no existe en disco.
        assert_eq!(file_name("/m/A/album.flac#01"), "album.flac");
        assert_eq!(file_name("/m/A/album.flac#12"), "album.flac");
        // No se toca lo que no es un sufijo `#` + dígitos.
        assert_eq!(file_name("/m/A/#tag.flac"), "#tag.flac");
        assert_eq!(file_name("/m/A/album#.flac"), "album#.flac");
    }

    #[test]
    fn virtual_target_format_never_none() {
        // Pedido igual al container (o `raw`): remux al propio formato.
        assert_eq!(virtual_target_format(None, "flac"), "flac");
        assert_eq!(virtual_target_format(Some("raw"), "flac"), "flac");
        assert_eq!(virtual_target_format(Some("flac"), "flac"), "flac");
        // Otro contenedor pedido: se transcodifica.
        assert_eq!(virtual_target_format(Some("mp3"), "flac"), "mp3");
    }

    #[test]
    fn transcode_request_for_virtual_track() {
        let file = rusonic_core::MediaFile {
            path: "/m/A/album.flac#02".into(),
            container: Some("/m/A/album.flac".into()),
            start_ms: Some(180_000),
            duration_ms: Some(120_000),
            format: "flac".into(),
            ..media_stub()
        };
        let req = transcode_request(&file, "flac", None, None, None);
        assert_eq!(req.path, "/m/A/album.flac");
        assert_eq!(req.offset_seconds, Some(180.0));
        assert_eq!(req.duration_ms, Some(120_000));
        assert!(req.copy);

        // offsetSeconds del cliente: el seek se suma y la duración resta.
        let req = transcode_request(&file, "flac", None, Some(30.0), None);
        assert_eq!(req.offset_seconds, Some(210.0));
        assert_eq!(req.duration_ms, Some(90_000));

        // Rango: seek = inicio + rango + offset; sigue siendo remux.
        let req = transcode_request(&file, "flac", None, Some(5.0), Some(10.0));
        assert_eq!(req.offset_seconds, Some(195.0));

        // Formato distinto del container: transcodifica (sin remux).
        let req = transcode_request(&file, "mp3", None, None, None);
        assert!(!req.copy);
        // Bitrate pedido: tampoco remux.
        let req = transcode_request(&file, "flac", Some(128), None, None);
        assert!(!req.copy);

        // Sin start_ms (pista virtual degenerada): el seek arranca en 0.
        let mut no_start = file.clone();
        no_start.start_ms = None;
        let req = transcode_request(&no_start, "flac", None, None, None);
        assert_eq!(req.offset_seconds, None);
        assert_eq!(req.duration_ms, Some(120_000));
    }

    #[test]
    fn transcode_request_for_physical_track_is_unchanged() {
        let file = rusonic_core::MediaFile {
            duration_ms: Some(60_000),
            ..media_stub()
        };
        // Sin offset ni rango: sin seek ni corte (comportamiento histórico).
        let req = transcode_request(&file, "opus", None, None, None);
        assert_eq!(req.offset_seconds, None);
        assert_eq!(req.duration_ms, None);
        assert!(!req.copy);
        // Con offset de cliente: solo el seek; sin `-t` (el físico completo).
        let req = transcode_request(&file, "opus", None, Some(10.0), None);
        assert_eq!(req.offset_seconds, Some(10.0));
        assert_eq!(req.duration_ms, None);
        assert_eq!(req.path, file.path);
    }

    #[test]
    fn parse_range_handles_all_forms() {
        // size = 100
        assert_eq!(parse_range("0-99", 100), Some((0, 100)));
        assert_eq!(parse_range("50-", 100), Some((50, 50)));
        assert_eq!(parse_range("-20", 100), Some((80, 20)));
        // end fuera de rango se recorta al final.
        assert_eq!(parse_range("50-999", 100), Some((50, 50)));
        // start == size es insatisfiable.
        assert_eq!(parse_range("100-", 100), None);
        assert_eq!(parse_range("90-80", 100), None); // fin < inicio
        assert_eq!(parse_range("-0", 100), None);
        assert_eq!(parse_range("-999", 100), None); // pide más que el total
        assert_eq!(parse_range("items=0-9", 100), None); // otra unidad
        assert_eq!(parse_range("abc-", 100), None);
    }

    #[test]
    fn parse_ranges_multi_and_single() {
        // size = 100
        // Un solo rango: lista de uno.
        assert_eq!(parse_ranges("bytes=2-4", 100), Some(vec![(2, 3)]));
        // Multi-rango: ambos válidos, en orden.
        assert_eq!(
            parse_ranges("bytes=0-10,20-30", 100),
            Some(vec![(0, 11), (20, 11)])
        );
        // Rango insatisfiable dentro de la lista se descarta.
        assert_eq!(parse_ranges("bytes=0-5,999-", 100), Some(vec![(0, 6)]));
        // Todos insatisfiables -> None (416).
        assert_eq!(parse_ranges("bytes=999-,1000-", 100), None);
        // Sin prefijo bytes= -> None.
        assert_eq!(parse_ranges("items=0-9", 100), None);
        // Espacios tolerados.
        assert_eq!(
            parse_ranges("bytes=0-10, 20-30", 100),
            Some(vec![(0, 11), (20, 11)])
        );
        // Sufijos en multi-rango.
        assert_eq!(
            parse_ranges("bytes=-4,0-1", 100),
            Some(vec![(96, 4), (0, 2)])
        );
    }

    #[test]
    fn random_boundary_is_hex_16() {
        let b = random_boundary();
        assert_eq!(b.len(), 16);
        assert!(b.chars().all(|c| c.is_ascii_hexdigit()));
        // Dos llamadas dan boundaries distintos (aleatorio).
        assert_ne!(random_boundary(), b);
    }

    #[test]
    fn estimate_transcoded_size_uses_duration_and_bitrate() {
        let mut f = rusonic_core::MediaFile {
            duration_ms: Some(60_000),
            ..media_stub()
        };
        // 60s * 128kbps + padding 10s * 128kbps + 1024B
        let est = estimate_transcoded_size(&f, Some(128)).unwrap();
        assert!(est > 60 * 128 * 1000 / 8);
        assert!(est < 71 * 128 * 1000 / 8);
        // Sin bitrate o sin duración -> None.
        f.duration_ms = None;
        assert_eq!(estimate_transcoded_size(&f, Some(128)), None);
        assert_eq!(estimate_transcoded_size(&media_stub(), Some(128)), None);
        assert_eq!(estimate_transcoded_size(&media_stub(), Some(0)), None);
        assert_eq!(estimate_transcoded_size(&media_stub(), None), None);
    }

    /// MediaFile mínimo para tests (size 10, mp3, sin duración).
    fn media_stub() -> rusonic_core::MediaFile {
        rusonic_core::MediaFile {
            path: "/x.mp3".into(),
            title: "x".into(),
            artist: None,
            album: None,
            album_artist: None,
            track: None,
            disc: None,
            year: None,
            genre: None,
            duration_ms: None,
            size: 10,
            mtime: 0,
            format: "mp3".into(),
            root: String::new(),
            container: None,
            start_ms: None,
        }
    }

    #[tokio::test]
    async fn read_range_reads_exact_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "rusonic-stream-read-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.bin");
        std::fs::write(&file, b"0123456789").unwrap();
        let mut f = tokio::fs::File::open(&file).await.unwrap();
        assert_eq!(read_range(&mut f, 2, 4).await.unwrap(), b"2345");
        // Segunda lectura con el mismo handle (seek entre rangos).
        assert_eq!(read_range(&mut f, 7, 3).await.unwrap(), b"789");
        // Fuera de rango -> error.
        assert!(read_range(&mut f, 8, 5).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
