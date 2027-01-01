//! Transcode vía ffmpeg: a qué formato convertir, request de transcodificación
//! (seek por cue / rango / offsetSeconds), estimación de tamaño del stream y
//! entrega del pipe.

use axum::body::Body;
use axum::http::header::{HeaderValue, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::Response;
use rusonic_transcode::Transcoder;
use tokio_util::io::ReaderStream;

use crate::SubsonicState;

use super::http::{parse_ranges, CHUNK};
use rusonic_core::MediaFile;

/// Padding de la estimación de tamaño del transcode (segundos), igual que
/// `TranscodeEstimateTimePadding` del reference (default 10s).
const TRANSCODE_TIME_PADDING_S: f64 = 10.0;

/// Padding extra de la estimación de tamaño (bytes), igual que
/// `TranscodeEstimateBytePadding` del reference (default 1KB).
const TRANSCODE_BYTE_PADDING_B: u64 = 1024;

/// A qué formato convertir la pista; None para mandar el original.
///
/// Un `format` distinto del nativo siempre convierte, y `raw` nunca. Si no, se
/// convierte solo cuando la pista supera `maxBitRate`: a Opus, que es lo que
/// mejor suena con pocos datos, o a mp3 si la app lo pidió por nombre. Como en
/// ese caso la app no pidió convertir, sin ffmpeg recibe el original.
pub(super) fn target_format<'a>(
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
pub(super) fn virtual_target_format<'a>(format: Option<&'a str>, container: &'a str) -> &'a str {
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
pub(super) async fn serve_transcoded(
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
                MediaFile::file_name(&file.path)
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

    // Sin recodificar solo cuando el destino es el formato del físico y
    // no hay bitrate nuevo (remux barato con `-c copy`).
    let physical_ext = file.physical_path.as_deref().map(|p| {
        p.rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    });
    let copy = physical_ext.as_deref() == Some(format) && max_bitrate.is_none();

    rusonic_transcode::TranscodeRequest {
        // El path físico es el del archivo de origen cuando la pista es
        // virtual; el id con `#NN` no existe en disco.
        path: file
            .physical_path
            .clone()
            .unwrap_or_else(|| file.path.clone()),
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
            physical_path: Some("/m/A/album.flac".into()),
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

        // Formato distinto del físico: transcodifica (sin remux).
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
            physical_path: None,
            start_ms: None,
        }
    }
}
