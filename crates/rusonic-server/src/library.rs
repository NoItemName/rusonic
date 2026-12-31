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
            let converted = self.transcoder.convert(&track.path, LIGHT_KBPS).await;
            converted
                .inspect_err(|e| eprintln!("rusonic-server: no se pudo convertir: {e}"))
                .ok()
        })
    }
}
