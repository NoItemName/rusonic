//! Lógica de subprocess de ffmpeg: args, búsqueda del binario, spawn y
//! conversión a archivo con caché. Módulo privado (no forma parte de la
//! fachada); se usa a través de `Transcoder`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusonic_core::CoreError;

use super::{TranscodeRequest, Transcoder};

/// Una conversión que tarda más está colgada (p. ej. un disco que no
/// responde) y dejaría ocupado su lugar.
const CONVERT_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Busca `ffmpeg` ejecutable en el PATH.
pub(crate) fn find() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("ffmpeg"))
        .find(|p| {
            p.is_file()
                && std::fs::metadata(p)
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
        })
}

/// Args de ffmpeg para el pedido (sin el binario): puro y testeable.
///
/// `-vn` descarta video; `-ss` va antes de `-i` (seek rápido); la salida es
/// lo que indique `output` (un pipe o un archivo) para poder servirla o
/// cachearla.
pub(crate) fn args(req: &TranscodeRequest, output: &str) -> Result<Vec<String>, CoreError> {
    if !Transcoder::supports(&req.format) {
        return Err(CoreError::InvalidInput(format!(
            "formato destino no soportado: {}",
            req.format
        )));
    }
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-vn".into(),
    ];
    if let Some(offset) = req.offset_seconds {
        if offset > 0.0 {
            args.push("-ss".into());
            args.push(offset.to_string());
        }
    }
    args.push("-i".into());
    args.push(req.path.clone());

    // `-t` corta la pista desde el seek (opción de salida: va tras `-i`).
    // Es el largo del trozo a servir: en pistas virtuales de un cue, la
    // duración de la pista menos el offset que pidó el cliente.
    if let Some(ms) = req.duration_ms.filter(|ms| *ms > 0) {
        args.push("-t".into());
        args.push(format!("{:.3}", ms as f64 / 1000.0));
    }
    // `remux` evita recodificar: solo con seek, sin bitrate nuevo
    // (quien lo pone garantiza que el formato destino es el del container).
    let recode = req.max_bitrate.filter(|kbps| *kbps > 0).is_some();
    if req.remux && req.offset_seconds.is_some() && !recode {
        args.push("-c".into());
        args.push("copy".into());
    }
    // Codecs explícitos donde el contenedor lo necesita.
    match req.format.as_str() {
        "ogg" => {
            args.push("-c:a".into());
            args.push("libvorbis".into());
        }
        "opus" => {
            args.push("-c:a".into());
            args.push("libopus".into());
            // El VBR de fábrica no tiene tope: este sigue el bitrate de
            // cerca. En estéreo entran todos los bitrates y no fallan los
            // 5.1, que libopus rechaza según cómo estén ordenados.
            args.push("-vbr".into());
            args.push("constrained".into());
            args.push("-ac".into());
            args.push("2".into());
        }
        // Un mp4 común se completa volviendo al principio, y un pipe no
        // puede.
        "m4a" => {
            args.push("-movflags".into());
            args.push("frag_keyframe+empty_moov".into());
        }
        _ => {}
    }
    if let Some(kbps) = req.max_bitrate {
        if kbps > 0 {
            args.push("-b:a".into());
            let kbps = Transcoder::bitrate_for(&req.format, kbps);
            args.push(format!("{kbps}k"));
        }
    }
    args.push("-f".into());
    // Para ffmpeg estos dos no se llaman como su extensión.
    let muxer = match req.format.as_str() {
        "m4a" => "ipod",
        "aac" => "adts",
        other => other,
    };
    args.push(muxer.into());
    args.push(output.into());
    Ok(args)
}

/// Spawnea ffmpeg transcodeando `req` y devuelve el reader de su stdout
/// para servirlo en streaming.
///
/// El child se reap-ea en un background task (no deja zombies): si el
/// cliente corta, ffmpeg muere por SIGPIPE y el task lo recoge. El fd de
/// stdout queda dueño del reader devuelto, así que se puede leer hasta EOF
/// aunque el child ya se haya reapeado.
pub(crate) async fn spawn(
    t: &Transcoder,
    req: &TranscodeRequest,
) -> Result<tokio::process::ChildStdout, CoreError> {
    let bin = t
        .ffmpeg
        .as_deref()
        .ok_or_else(|| CoreError::Unsupported("ffmpeg no disponible".into()))?;
    // El input debe existir (el scanner lo garantiza, pero el disco
    // puede haber cambiado entre el scan y el pedido).
    if !Path::new(&req.path).exists() {
        return Err(CoreError::NotFound(format!(
            "archivo no existe: {}",
            req.path
        )));
    }
    let args = args(req, "pipe:1")?;
    let mut child = tokio::process::Command::new(bin)
        .args(&args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(false)
        .spawn()
        .map_err(|e| CoreError::Unsupported(format!("no se pudo spawn-eer ffmpeg: {e}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CoreError::Unsupported("ffmpeg sin stdout".into()))?;
    // Reap en background: el child se mueve al task y se espera.
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(stdout)
}

/// Convierte la pista entera a Ogg Opus de `kbps` y devuelve el archivo
/// abierto. Lo ya convertido sale de la caché, salvo que la pista haya
/// cambiado en disco. Hace falta una caché (`Transcoder::with_cache`).
pub(crate) async fn convert(
    t: &Transcoder,
    path: &str,
    kbps: u32,
) -> Result<tokio::fs::File, CoreError> {
    convert_req(
        t,
        &TranscodeRequest {
            path: path.to_owned(),
            format: "opus".into(),
            max_bitrate: Some(kbps),
            offset_seconds: None,
            duration_ms: None,
            remux: false,
        },
    )
    .await
}

/// Convierte según `req` y devuelve el archivo abierto, cacheado por el
/// pedido completo (path, formato, seek, duración y bitrate): una pista
/// virtual de un cue no comparte entrada con el archivo físico entero.
pub(crate) async fn convert_req(
    t: &Transcoder,
    req: &TranscodeRequest,
) -> Result<tokio::fs::File, CoreError> {
    let (Some(bin), Some(cache)) = (t.ffmpeg.clone(), &t.cache) else {
        return Err(CoreError::Unsupported("ffmpeg no disponible".into()));
    };
    let meta = std::fs::metadata(&req.path)
        .map_err(|_| CoreError::NotFound(format!("archivo no existe: {}", req.path)))?;
    let mut version = DefaultHasher::new();
    (
        req.path.as_str(),
        meta.len(),
        meta.modified().ok(),
        req.format.as_str(),
        req.max_bitrate,
        req.offset_seconds.map(f64::to_bits),
        req.duration_ms,
        req.remux,
    )
        .hash(&mut version);
    let kbps = req.max_bitrate.unwrap_or(0);
    let name = format!("{:016x}-{kbps}.opus", version.finish());
    let req = req.clone();
    let make = |output: PathBuf| async move {
        let args = args(&req, &output.to_string_lossy())?;
        let run = tokio::process::Command::new(bin)
            .arg("-y")
            .args(&args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .status();
        match tokio::time::timeout(CONVERT_TIMEOUT, run).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(status)) => Err(CoreError::Unsupported(format!("ffmpeg falló: {status}"))),
            Ok(Err(e)) => Err(CoreError::Unsupported(format!("ffmpeg no arrancó: {e}"))),
            Err(_) => Err(CoreError::Unsupported("ffmpeg no terminó".into())),
        }
    };
    cache.get_or_create(name, make).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(format: &str) -> TranscodeRequest {
        TranscodeRequest {
            path: "/m/a.mp3".into(),
            format: format.into(),
            max_bitrate: None,
            offset_seconds: None,
            duration_ms: None,
            remux: false,
        }
    }

    /// Posición del token `flag` en la lista; panic si no está.
    fn pos(args: &[String], flag: &str) -> usize {
        args.iter().position(|a| a == flag).expect("flag ausente")
    }

    #[test]
    fn args_offset_duration_and_remux() {
        let mut r = req("mp3");
        r.remux = true;
        r.offset_seconds = Some(1.5);
        r.duration_ms = Some(42_500);
        let a = args(&r, "pipe:1").unwrap();
        // Seek antes de `-i`, corte y remux como opciones de salida (tras
        // `-i`), y `-f ... pipe:1` al final.
        assert!(pos(&a, "-ss") < pos(&a, "-i"));
        assert!(pos(&a, "-t") > pos(&a, "-i"));
        assert!(pos(&a, "-c") > pos(&a, "-i"));
        assert!(pos(&a, "-t") < pos(&a, "-f"));
        assert_eq!(a[pos(&a, "-ss") + 1], "1.5");
        assert_eq!(a[pos(&a, "-t") + 1], "42.500");
        assert_eq!(a[pos(&a, "-c") + 1], "copy");
    }

    #[test]
    fn args_duration_without_offset_still_cuts() {
        let mut r = req("mp3");
        r.duration_ms = Some(5_000);
        let a = args(&r, "pipe:1").unwrap();
        assert!(!a.contains(&"-ss".to_string()));
        assert_eq!(a[pos(&a, "-t") + 1], "5.000");
        // Sin seek no hay remux: `-c copy` sin `-ss` recortaría desde 0.
        assert!(!a.contains(&"copy".to_string()));
    }

    #[test]
    fn args_zero_or_missing_duration_is_ignored() {
        let mut r = req("mp3");
        r.duration_ms = Some(0);
        assert!(!args(&r, "pipe:1").unwrap().contains(&"-t".to_string()));
        assert!(!args(&req("mp3"), "pipe:1")
            .unwrap()
            .contains(&"-t".to_string()));
    }

    #[test]
    fn args_remux_needs_seek_and_no_bitrate() {
        // `remux` sin offset no recorta desde el seek: se ignora el remux.
        let mut r = req("mp3");
        r.remux = true;
        let a = args(&r, "pipe:1").unwrap();
        assert!(!a.contains(&"copy".to_string()));
        // Con offset pero con bitrate pedido se recodifica (no remux).
        r.offset_seconds = Some(2.0);
        r.max_bitrate = Some(128);
        let a = args(&r, "pipe:1").unwrap();
        assert!(!a.contains(&"copy".to_string()));
        assert!(a.contains(&"-b:a".to_string()));
    }

    #[tokio::test]
    async fn spawn_without_ffmpeg_is_unsupported() {
        let t = Transcoder::with_bin(None);
        assert!(!t.available());
        let err = t.spawn(&req("mp3")).await.unwrap_err();
        assert!(matches!(err, CoreError::Unsupported(_)), "got: {err:?}");
    }

    #[tokio::test]
    async fn spawn_with_missing_input_is_not_found() {
        let t = Transcoder::with_bin(Some(PathBuf::from("/usr/bin/ffmpeg")));
        let mut r = req("mp3");
        r.path = "/no/existe.mp3".into();
        let err = t.spawn(&r).await.unwrap_err();
        assert!(matches!(err, CoreError::NotFound(_)), "got: {err:?}");
    }

    /// WAV PCM mono 16-bit de 1 segundo a 8kHz (header RIFF a mano, sin
    /// ffmpeg) para usar de input en el test de conversión real.
    fn wav_bytes() -> Vec<u8> {
        let samples: Vec<i16> = (0..8000).map(|i| ((i % 100) as i16) * 100).collect();
        let data_len = (samples.len() * 2) as u32;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&1u16.to_le_bytes()); // mono
        v.extend_from_slice(&8000u32.to_le_bytes());
        v.extend_from_slice(&16000u32.to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_len.to_le_bytes());
        for s in &samples {
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    /// Carpeta temporal con `in.wav`; None si la máquina no tiene ffmpeg.
    fn wav_dir(name: &str) -> Option<PathBuf> {
        if !Transcoder::new().available() {
            eprintln!("ffmpeg no disponible: test salteado");
            return None;
        }
        let dir = std::env::temp_dir().join(format!("rusonic-tc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("in.wav"), wav_bytes()).unwrap();
        Some(dir)
    }

    #[tokio::test]
    async fn convert_caches_until_the_track_changes() {
        use tokio::io::AsyncReadExt;
        let Some(dir) = wav_dir("convert") else {
            return;
        };
        let cache = dir.join("cache");
        let track = dir.join("in.wav").display().to_string();
        let t = Transcoder::new().with_cache(cache.clone());
        let count = || std::fs::read_dir(&cache).unwrap().count();

        let mut out = Vec::new();
        let mut file = t.convert(&track, 96).await.unwrap();
        file.read_to_end(&mut out).await.unwrap();
        assert!(out.starts_with(b"OggS"));
        t.convert(&track, 96).await.unwrap();
        assert_eq!(count(), 1);
        t.convert(&track, 64).await.unwrap();
        assert_eq!(count(), 2);
        std::fs::write(&track, [wav_bytes(), vec![0; 100]].concat()).unwrap();
        t.convert(&track, 96).await.unwrap();
        assert_eq!(count(), 3);

        // Lo que no es audio falla sin dejar restos.
        std::fs::write(&track, b"no es audio").unwrap();
        let err = t.convert(&track, 96).await.unwrap_err();
        assert!(matches!(err, CoreError::Unsupported(_)), "got: {err:?}");
        assert_eq!(count(), 3);
        let err = t.convert("/no/existe.wav", 96).await.unwrap_err();
        assert!(matches!(err, CoreError::NotFound(_)), "got: {err:?}");
        let err = Transcoder::new().convert(&track, 96).await.unwrap_err();
        assert!(matches!(err, CoreError::Unsupported(_)), "got: {err:?}");

        let missing = Transcoder::with_bin(Some("/no/existe/ffmpeg".into()));
        let err = missing.with_cache(cache).convert(&track, 96).await;
        assert!(matches!(err, Err(CoreError::Unsupported(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
