//! Integration tests del transcoding: usan solo la API pública de
//! `rusonic_transcode`.

use rusonic_core::CoreError;
use rusonic_transcode::{TranscodeRequest, Transcoder};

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

#[test]
fn plan_builds_basic_args() {
    let t = Transcoder::new();
    let args = t.plan(&req("mp3")).unwrap();
    assert_eq!(
        args,
        vec![
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-vn",
            "-i",
            "/m/a.mp3",
            "-f",
            "mp3",
            "pipe:1"
        ]
    );
}

#[test]
fn plan_adds_codecs_bitrate_and_offset() {
    let t = Transcoder::new();
    let mut r = req("ogg");
    r.max_bitrate = Some(128);
    r.offset_seconds = Some(12.5);
    let args = t.plan(&r).unwrap();
    assert!(args.windows(2).any(|w| w == ["-ss", "12.5"]));
    assert!(args.windows(2).any(|w| w == ["-c:a", "libvorbis"]));
    assert!(args.windows(2).any(|w| w == ["-b:a", "128k"]));
    assert!(args.windows(2).any(|w| w == ["-f", "ogg"]));

    let mut r = req("opus");
    r.max_bitrate = Some(0); // 0 = sin límite, no se emite -b:a
    let args = t.plan(&r).unwrap();
    assert!(args.windows(2).any(|w| w == ["-c:a", "libopus"]));
    assert!(!args.iter().any(|a| a == "-b:a"));
}

#[test]
fn bitrate_never_goes_over_what_was_asked() {
    for (format, asked, used) in [
        ("mp3", 110, 96),
        ("mp3", 128, 128),
        ("mp3", 999, 320),
        ("mp3", 8, 32), // el mínimo del formato
        ("opus", 110, 110),
        ("opus", 999, 510),
        ("opus", 1, 6),
        ("ogg", 110, 110),
    ] {
        assert_eq!(Transcoder::bitrate_for(format, asked), used, "{format}");
    }
    let mut r = req("mp3");
    r.max_bitrate = Some(110);
    let args = Transcoder::new().plan(&r).unwrap();
    assert!(args.windows(2).any(|w| w == ["-b:a", "96k"]));
}

#[test]
fn plan_rejects_unknown_format() {
    let t = Transcoder::new();
    let err = t.plan(&req("xyz")).unwrap_err();
    assert!(matches!(err, CoreError::InvalidInput(_)), "got: {err:?}");
}

#[test]
fn content_type_maps_formats() {
    assert_eq!(Transcoder::content_type("mp3"), "audio/mpeg");
    assert_eq!(Transcoder::content_type("flac"), "audio/flac");
    assert_eq!(Transcoder::content_type("ogg"), "audio/ogg");
    assert_eq!(Transcoder::content_type("opus"), "audio/ogg");
    assert_eq!(Transcoder::content_type("aac"), "audio/aac");
    assert_eq!(Transcoder::content_type("wav"), "audio/wav");
    assert_eq!(Transcoder::content_type("m4a"), "audio/mp4");
    assert_eq!(Transcoder::content_type("wma"), "audio/x-ms-wma");
    assert_eq!(Transcoder::content_type("aif"), "audio/aiff");
    assert_eq!(Transcoder::content_type("xyz"), "application/octet-stream");
}

#[test]
fn supports_lists_targets() {
    for f in ["mp3", "ogg", "opus", "flac", "wav", "aac", "m4a"] {
        assert!(Transcoder::supports(f), "{f}");
    }
    assert!(!Transcoder::supports("xyz"));
}

/// WAV PCM mono 16-bit de 1 segundo a 8kHz (header RIFF a mano, sin
/// ffmpeg) para usar de input en el test de transcode real.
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

#[tokio::test]
async fn spawn_transcodes_wav_to_mp3_with_real_ffmpeg() {
    use tokio::io::AsyncReadExt;
    let t = Transcoder::new();
    if !t.available() {
        eprintln!("ffmpeg no disponible: test de transcode salteado");
        return;
    }
    let dir = std::env::temp_dir().join(format!("rusonic-tc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.wav");
    std::fs::write(&input, wav_bytes()).unwrap();

    let mut r = req("mp3");
    r.path = input.display().to_string();
    r.max_bitrate = Some(64);
    let mut stdout = t.spawn(&r).await.unwrap();
    let mut out = Vec::new();
    stdout.read_to_end(&mut out).await.unwrap();
    // MP3: ID3v2 o frame sync 0xFF 0xFB/0xF3/0xF2.
    let ok = out.starts_with(b"ID3") || (out.len() > 1 && out[0] == 0xFF && out[1] & 0xE0 == 0xE0);
    assert!(ok, "salida no parece mp3 ({} bytes)", out.len());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Carpeta temporal con `in.wav`; None si la máquina no tiene ffmpeg.
fn wav_dir(name: &str) -> Option<std::path::PathBuf> {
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
async fn every_supported_format_comes_out_of_real_ffmpeg() {
    use tokio::io::AsyncReadExt;
    let Some(dir) = wav_dir("all") else { return };
    for format in ["mp3", "ogg", "opus", "flac", "wav", "aac", "m4a"] {
        let mut r = req(format);
        r.path = dir.join("in.wav").display().to_string();
        // El WAV es mono, y con un canal libopus no llega a 320.
        r.max_bitrate = (format == "opus").then_some(320);
        let mut out = Vec::new();
        let mut stdout = Transcoder::new().spawn(&r).await.unwrap();
        stdout.read_to_end(&mut out).await.unwrap();
        let signature: &[u8] = match format {
            "ogg" | "opus" => b"OggS",
            "flac" => b"fLaC",
            "wav" => b"RIFF",
            "mp3" => b"ID3",
            "aac" => b"\xff\xf1",
            _ => b"ftyp", // después del largo de la caja
        };
        let at = if format == "m4a" { 4 } else { 0 };
        assert!(out.len() > 100, "{format}: {} bytes", out.len());
        assert_eq!(&out[at..at + signature.len()], signature, "{format}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
