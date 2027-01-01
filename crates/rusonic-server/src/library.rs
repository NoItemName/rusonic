//! Adapter entre el puerto `Library` de la UI web y el escáner + conversor.

/// Bitrate de la calidad "ahorro" de la web, en kbps de Opus. La página de
/// Ajustes lo menciona.
pub(crate) const LIGHT_KBPS: u32 = 96;

/// Conecta el puerto `Library` de la UI web con el escáner y el conversor.
pub(crate) struct ServerLibrary {
    pub scanner: rusonic_scanner::Scanner,
    pub transcoder: rusonic_transcode::Transcoder,
}

impl rusonic_web::Library for ServerLibrary {
    fn start_scan(&self) {
        let scanner = self.scanner.clone();
        tokio::spawn(async move {
            if let Err(e) = scanner.scan().await {
                eprintln!("rusonic-server: el escaneo falló: {e}");
            }
        });
    }

    fn folders(&self) -> Vec<String> {
        let dirs = self.scanner.music_dirs().iter();
        // La misma conversión que hace el escaneo al guardar la raíz.
        dirs.map(|dir| dir.to_string_lossy().into_owned()).collect()
    }

    fn cover<'a>(
        &'a self,
        track: &'a std::path::Path,
        size: Option<u32>,
    ) -> rusonic_web::CoverFuture<'a> {
        Box::pin(self.scanner.cover(track, size))
    }

    fn light_audio<'a>(
        &'a self,
        track: &'a rusonic_core::MediaFile,
    ) -> rusonic_web::AudioFuture<'a> {
        Box::pin(async move {
            // Sin ffmpeg se manda el original, igual que en la API.
            if !self.transcoder.available() || !track.exceeds_bitrate(LIGHT_KBPS) {
                return None;
            }
            // Pista virtual de un cue: el path con `#NN` no existe en disco
            // y el archivo entero no es la pista; se convierte solo el trozo
            // del archivo físico (seek al INDEX 01, `-t` con la duración).
            let req = if track.is_virtual() {
                rusonic_transcode::TranscodeRequest {
                    path: track.physical_path.clone().unwrap_or_default(),
                    format: "opus".into(),
                    max_bitrate: Some(LIGHT_KBPS),
                    offset_seconds: Some(track.start_ms.unwrap_or(0) as f64 / 1000.0),
                    duration_ms: track.duration_ms,
                    remux: false,
                }
            } else {
                rusonic_transcode::TranscodeRequest {
                    path: track.path.clone(),
                    format: "opus".into(),
                    max_bitrate: Some(LIGHT_KBPS),
                    offset_seconds: None,
                    duration_ms: None,
                    remux: false,
                }
            };
            let converted = self.transcoder.convert_req(&req).await;
            converted
                .inspect_err(|e| eprintln!("rusonic-server: no se pudo convertir: {e}"))
                .ok()
        })
    }
}
