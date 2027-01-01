//! Utilidades HTTP de entrega: rangos (`Range` / multi-rango RFC 7233),
//! cuerpo por streaming y nombres de archivo para Content-Disposition.

use axum::body::Body;
use axum::http::header::{
    HeaderValue, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE,
};
use axum::http::StatusCode;
use axum::response::Response;
use rusonic_transcode::Transcoder;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio_util::io::ReaderStream;

/// Chunk de lectura del archivo (64 KiB).
pub(super) const CHUNK: usize = 64 * 1024;

/// Respuesta multipart/byteranges (RFC 7233) para multi-rango.
///
/// Cada parte lleva su propio header `Content-Type` y `Content-Range`
/// (ambos requeridos por la RFC) y los bytes del rango. El boundary es
/// aleatorio (hex de 8 bytes) y se declara en el Content-Type.
pub(super) async fn multipart_response(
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
pub(super) async fn body_from(
    mut file: tokio::fs::File,
    start: u64,
    len: u64,
) -> std::io::Result<Body> {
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
pub(super) fn parse_ranges(hdr: &str, size: u64) -> Option<Vec<(u64, u64)>> {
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

/// Nombre del archivo para Content-Disposition: último segmento del id.
pub(super) fn file_name(id: &str) -> &str {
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
