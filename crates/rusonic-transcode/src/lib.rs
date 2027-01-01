//! rusonic-transcode: wrapper de ffmpeg (subprocess + pipe a stdout).
//! Depende: core. Fachada pública única: `Transcoder`.
//!
//! El servidor NO falla si ffmpeg no está: se degrada a solo entrega del
//! archivo original y cada pedido de transcode devuelve `Unsupported`.
//! El multi-rango sobre el stream transcodeado queda para futuras
//! iteraciones (el pipe de ffmpeg no tiene tamaño conocido).

mod cache;
mod ffmpeg;

use std::path::PathBuf;
use std::sync::Arc;

use rusonic_core::CoreError;

use cache::Cache;

/// Tope de la caché de pistas convertidas: unas 350 de 4 minutos a 96 kbps.
const CACHE_MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// Conversiones a archivo simultáneas: cada una ocupa un núcleo.
const CACHE_SLOTS: usize = 2;

/// Bitrates que existen en mp3, en kbps.
const MP3_KBPS: [u32; 14] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];

/// Pedido de transcoding de una pista.
///
/// `format` es el formato destino (mp3, ogg, opus, flac, wav, aac);
/// `max_bitrate` en kbps (None o 0 = sin límite); `offset_seconds` para
/// saltar el inicio del archivo antes de transcodear; `duration_ms` corta
/// el resultado en ese largo desde el offset (para pistas virtuales de un
/// cue); `remux` remuxa sin recodificar (solo con offset, sin bitrate nuevo).
#[derive(Debug, Clone, PartialEq)]
pub struct TranscodeRequest {
    pub path: String,
    pub format: String,
    pub max_bitrate: Option<u32>,
    pub offset_seconds: Option<f64>,
    pub duration_ms: Option<u64>,
    pub remux: bool,
}

/// Fachada del transcoding vía ffmpeg.
#[derive(Debug, Clone, Default)]
pub struct Transcoder {
    ffmpeg: Option<PathBuf>,
    cache: Option<Arc<Cache>>,
}

impl Transcoder {
    /// Busca ffmpeg en el PATH una sola vez (barato) y guarda el resultado.
    pub fn new() -> Self {
        Self {
            ffmpeg: ffmpeg::find(),
            cache: None,
        }
    }

    /// Guarda en `dir` lo que hace [`convert`](Self::convert). La carpeta es
    /// de uso exclusivo de la caché.
    pub fn with_cache(mut self, dir: PathBuf) -> Self {
        self.cache = Some(Arc::new(Cache::new(dir, CACHE_MAX_BYTES, CACHE_SLOTS)));
        self
    }

    /// Construye con un binario explícito (tests).
    #[cfg(test)]
    pub(crate) fn with_bin(path: Option<PathBuf>) -> Self {
        Self {
            ffmpeg: path,
            cache: None,
        }
    }

    /// ffmpeg disponible en esta máquina.
    pub fn available(&self) -> bool {
        self.ffmpeg.is_some()
    }

    /// Content-Type de un formato: los de destino y los demás que acepta el
    /// scanner.
    pub fn content_type(format: &str) -> &'static str {
        match format {
            "mp3" => "audio/mpeg",
            "flac" => "audio/flac",
            // ffmpeg entrega el Opus dentro de un Ogg.
            "ogg" | "oga" | "opus" => "audio/ogg",
            "wav" => "audio/wav",
            "m4a" => "audio/mp4",
            "aac" => "audio/aac",
            "wma" => "audio/x-ms-wma",
            "aiff" | "aif" => "audio/aiff",
            _ => "application/octet-stream",
        }
    }

    /// Formato destino válido para transcodear.
    pub fn supports(format: &str) -> bool {
        matches!(
            format,
            "mp3" | "ogg" | "opus" | "flac" | "wav" | "aac" | "m4a"
        )
    }

    /// Bitrate que se usa de verdad cuando se piden `kbps`: el mayor que el
    /// formato permite sin pasarse, o su mínimo.
    pub fn bitrate_for(format: &str, kbps: u32) -> u32 {
        match format {
            // ffmpeg redondea al más cercano, que puede ser mayor.
            "mp3" => {
                let fits = MP3_KBPS.iter().rev().find(|step| **step <= kbps);
                fits.copied().unwrap_or(MP3_KBPS[0])
            }
            "opus" => kbps.clamp(6, 510),
            _ => kbps,
        }
    }

    /// Args de ffmpeg para el pedido (sin el binario): puro y testeable.
    pub fn plan(&self, req: &TranscodeRequest) -> Result<Vec<String>, CoreError> {
        ffmpeg::args(req, "pipe:1")
    }

    /// Spawnea ffmpeg transcodeando `req` y devuelve el reader de su
    /// stdout para servirlo en streaming (ver [`ffmpeg::spawn`]).
    pub async fn spawn(
        &self,
        req: &TranscodeRequest,
    ) -> Result<tokio::process::ChildStdout, CoreError> {
        ffmpeg::spawn(self, req).await
    }

    /// Convierte la pista entera a Ogg Opus de `kbps` y devuelve el archivo
    /// abierto. Lo ya convertido sale de la caché, salvo que la pista haya
    /// cambiado en disco. Hace falta [`with_cache`](Self::with_cache).
    pub async fn convert(&self, path: &str, kbps: u32) -> Result<tokio::fs::File, CoreError> {
        ffmpeg::convert(self, path, kbps).await
    }

    /// Convierte según `req` y devuelve el archivo abierto, cacheado por el
    /// pedido completo (formato, seek, duración y bitrate). Sirve para
    /// pistas virtuales de un cue, cuyo trozo no es el archivo entero.
    /// Hace falta [`with_cache`](Self::with_cache).
    pub async fn convert_req(&self, req: &TranscodeRequest) -> Result<tokio::fs::File, CoreError> {
        ffmpeg::convert_req(self, req).await
    }
}
