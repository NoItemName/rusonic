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
use rusonic_core::{MediaFile, User};
use rusonic_transcode::Transcoder;

use crate::SubsonicState;

mod http;
mod transcode;

use http::{body_from, multipart_response, parse_ranges};
use transcode::{serve_transcoded, target_format, virtual_target_format};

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
            HeaderValue::from_str(&format!(
                "attachment; filename=\"{}\"",
                MediaFile::file_name(id)
            ))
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
