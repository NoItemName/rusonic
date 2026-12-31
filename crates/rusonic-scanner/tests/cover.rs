//! Integration tests de portada vía la API pública: `Scanner::cover`.
//! DB real (en memoria) + filesystem en tempdirs, como los tests originales.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rusonic_db::Db;
use rusonic_scanner::Scanner;

const JPEG: &[u8] = b"\xff\xd8\xff";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Mismo límite que el código (cover.rs): 32 MiB.
const MAX_FILE_BYTES: u64 = 32 << 20;

async fn scanner_for(dir: &Path) -> Scanner {
    let database = Db::open_in_memory().await.unwrap();
    Scanner::new(&database, &[dir.to_path_buf()]).unwrap()
}

fn tmpdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusonic-cover-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Escribe una imagen reconocible: la firma JPEG seguida de su nombre.
fn image(dir: &Path, name: &str) {
    std::fs::write(dir.join(name), [JPEG, name.as_bytes()].concat()).unwrap();
}

/// Nombre de la imagen elegida como portada de la pista `t.mp3` (ver
/// [`image`]).
async fn chosen(scanner: &Scanner, dir: &Path) -> Option<String> {
    let cover = scanner.cover(&dir.join("t.mp3"), None).await?;
    Some(String::from_utf8_lossy(&cover.bytes[JPEG.len()..]).into_owned())
}

/// Genera un mp3 con una imagen PNG embebida. false si no hay ffmpeg.
fn embedded_mp3_of(path: &Path, picture: &str) -> bool {
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=1"])
        .args(["-f", "lavfi", "-i", picture, "-map", "0"])
        .args(["-map", "1", "-frames:v", "1", "-c:v", "png"])
        .args(["-disposition:v", "attached_pic", "-y"])
        .arg(path)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        eprintln!("ffmpeg no disponible: test de portada embebida salteado");
    }
    made
}

/// Un PNG de ese tamaño, con detalle (rojo arriba, azul abajo).
fn png(width: u32, height: u32) -> Vec<u8> {
    use image::{Rgb, RgbImage};
    let image = RgbImage::from_fn(width, height, |x, y| {
        let noise = (x * 7 + y * 13) as u8 % 64;
        if y < height / 2 {
            Rgb([255 - noise, noise, 0])
        } else {
            Rgb([0, noise, 255 - noise])
        }
    });
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// Ancho de una portada PNG o de una miniatura JPEG.
fn width(cover: Option<rusonic_core::Cover>) -> u32 {
    image::load_from_memory(&cover.unwrap().bytes)
        .unwrap()
        .width()
}

#[tokio::test]
async fn known_names_win_in_order() {
    let dir = tmpdir("order");
    let scanner = scanner_for(&dir).await;
    assert_eq!(chosen(&scanner, &dir).await, None);
    // De peor a mejor: cada una le gana a todas las anteriores.
    for name in [
        "zeta.jpg",
        "alfa.png",
        "album.jpg",
        "front.jpg",
        "Folder.JPG",
        "cover.png",
        "cover.jpeg",
        "cover.jpg",
    ] {
        image(&dir, name);
        assert_eq!(chosen(&scanner, &dir).await.as_deref(), Some(name));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn non_images_are_skipped() {
    let dir = tmpdir("skip");
    let scanner = scanner_for(&dir).await;
    std::fs::write(dir.join("notas.txt"), JPEG).unwrap();
    std::fs::write(dir.join("cover.jpg"), b"<svg/>").unwrap();
    std::fs::create_dir(dir.join("folder.jpg")).unwrap();
    assert_eq!(chosen(&scanner, &dir).await, None);

    // Una portada ilegible deja paso a la siguiente.
    image(&dir, "front.jpg");
    image(&dir, "otra.jpg");
    chmod(&dir.join("front.jpg"), 0o000);
    assert_eq!(chosen(&scanner, &dir).await.as_deref(), Some("otra.jpg"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn type_comes_from_the_content() {
    let dir = tmpdir("mime");
    let scanner = scanner_for(&dir).await;
    std::fs::write(dir.join("cover.jpg"), PNG).unwrap();
    let cover = scanner.cover(&dir.join("t.mp3"), None).await.unwrap();
    assert_eq!(cover.mime, "image/png");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn embedded_picture_is_the_fallback() {
    let dir = tmpdir("embedded");
    let scanner = scanner_for(&dir).await;
    let track = dir.join("t.mp3");
    if embedded_mp3_of(&track, "color=red:s=16x16") {
        let cover = scanner.cover(&track, None).await.unwrap();
        assert_eq!(cover.mime, "image/png");
        // La imagen de la carpeta tiene prioridad.
        image(&dir, "cualquiera.jpg");
        let cover = scanner.cover(&track, None).await.unwrap();
        assert_eq!(cover.mime, "image/jpeg");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn locked_folder_has_no_cover() {
    let dir = tmpdir("locked");
    let scanner = scanner_for(&dir).await;
    image(&dir, "cover.jpg");
    chmod(&dir, 0o000);
    let found = chosen(&scanner, &dir).await;
    chmod(&dir, 0o755);
    assert_eq!(found, None);
    // Sin carpeta que mirar tampoco falla.
    assert_eq!(scanner.cover(Path::new("/"), None).await, None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn oversized_files_are_skipped() {
    let dir = tmpdir("oversized");
    let scanner = scanner_for(&dir).await;
    image(&dir, "cover.jpg");
    let file = std::fs::File::options()
        .write(true)
        .open(dir.join("cover.jpg"))
        .unwrap();
    file.set_len(MAX_FILE_BYTES + 1).unwrap();
    assert_eq!(chosen(&scanner, &dir).await, None);
    image(&dir, "front.jpg");
    assert_eq!(chosen(&scanner, &dir).await.as_deref(), Some("front.jpg"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn thumbnails_follow_the_file_in_the_folder() {
    let dir = tmpdir("follow");
    let scanner = scanner_for(&dir).await;
    let track = dir.join("t.mp3");
    assert_eq!(scanner.cover(&track, Some(100)).await, None);

    let original = png(400, 400);
    std::fs::write(dir.join("front.png"), &original).unwrap();
    let small = scanner.cover(&track, Some(100)).await;
    assert_eq!(width(small.clone()), 160);
    assert_eq!(scanner.cover(&track, Some(160)).await, small);
    assert_eq!(width(scanner.cover(&track, Some(200)).await), 256);
    // Entera si no se pide un tamaño o si ya entra en él.
    for size in [None, Some(400), Some(9999)] {
        assert_eq!(scanner.cover(&track, size).await.unwrap().bytes, original);
    }

    // Cambia la imagen: la miniatura vieja no se usa más.
    std::fs::write(dir.join("front.png"), png(100, 100)).unwrap();
    assert_eq!(width(scanner.cover(&track, Some(100)).await), 100);
    // Aparece una con más prioridad.
    std::fs::write(dir.join("cover.png"), png(500, 500)).unwrap();
    let first = scanner.cover(&track, Some(100)).await;
    assert!(first != small && width(first) == 160);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(scanner.cover(&track, Some(100)).await, None);
}

#[tokio::test]
async fn embedded_pictures_have_thumbnails_too() {
    let dir = tmpdir("embedded-thumb");
    let scanner = scanner_for(&dir).await;
    let track = dir.join("t.mp3");
    if embedded_mp3_of(&track, "testsrc2=s=600x600") {
        assert_eq!(width(scanner.cover(&track, Some(200)).await), 256);
        assert_eq!(width(scanner.cover(&track, None).await), 600);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
