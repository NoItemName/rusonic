//! Achica una portada en memoria. Módulo privado (no forma parte de la
//! fachada).

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, ImageResult, Limits};
use rusonic_core::Cover;

/// Tamaños que se generan, en píxeles del lado mayor. Son pocos para que los
/// pedidos parecidos compartan la caché.
const SIZES: [u32; 4] = [160, 256, 512, 1280];

/// Lado máximo de una imagen que se decodifica.
const MAX_SIDE: u32 = 10_000;

/// Memoria máxima de la imagen decodificada: unos 33 megapíxeles en RGB.
const MAX_DECODED_BYTES: u64 = 100 << 20;

/// Calidad JPEG de las miniaturas.
const JPEG_QUALITY: u8 = 82;

/// Perfil de color más grande que se copia a la miniatura.
const MAX_ICC_BYTES: usize = 4096;

/// El tamaño que se genera para un pedido de hasta `max` píxeles: el primero
/// que alcanza o, si ninguno, el mayor.
pub fn step(max: u32) -> u32 {
    let largest = SIZES[SIZES.len() - 1];
    SIZES.into_iter().find(|s| *s >= max).unwrap_or(largest)
}

/// Copia de `original` con el lado mayor de `size`. None si conviene servir la
/// original: ya entra en ese tamaño, no se pudo procesar, excede los límites o
/// la copia pesa más.
pub fn shrink(original: &[u8], size: u32) -> Option<Cover> {
    let mut reader = ImageReader::new(Cursor::new(original))
        .with_guessed_format()
        .ok()?;
    reader.limits(limits());
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    // El tamaño decodificado se conoce antes de reservar la memoria.
    if width.max(height) <= size || decoder.total_bytes() > MAX_DECODED_BYTES {
        return None;
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let icc = decoder
        .icc_profile()
        .ok()
        .flatten()
        .filter(|icc| is_small_rgb(icc));

    let full = DynamicImage::from_decoder(decoder).ok()?;
    let mut small = full.resize(size, size, FilterType::Triangle);
    drop(full);
    small.apply_orientation(orientation);

    let bytes = encode(&small, icc).ok()?;
    (bytes.len() < original.len())
        .then(|| Cover::from_bytes(bytes))
        .flatten()
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    limits
}

/// Los perfiles de grises o CMYK no valen para la miniatura, que es RGB.
fn is_small_rgb(icc: &[u8]) -> bool {
    icc.len() <= MAX_ICC_BYTES && icc.get(16..20) == Some(b"RGB ")
}

/// JPEG, o PNG si de verdad tiene transparencia.
fn encode(image: &DynamicImage, icc: Option<Vec<u8>>) -> ImageResult<Vec<u8>> {
    let mut bytes = Vec::new();
    let rgba = image.color().has_alpha().then(|| image.to_rgba8());
    if let Some(rgba) = rgba.filter(|i| i.pixels().any(|p| p.0[3] < u8::MAX)) {
        write(PngEncoder::new(&mut bytes), &rgba.into(), icc)?;
    } else {
        let encoder = JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY);
        write(encoder, &image.to_rgb8().into(), icc)?;
    }
    Ok(bytes)
}

fn write<E: ImageEncoder>(
    mut encoder: E,
    image: &DynamicImage,
    icc: Option<Vec<u8>>,
) -> ImageResult<()> {
    if let Some(icc) = icc {
        // Los dos formatos lo soportan; sin él solo cambian algo los colores.
        let _ = encoder.set_icc_profile(icc);
    }
    image.write_with_encoder(encoder)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    /// Imagen con detalle (así pesa), roja arriba y azul abajo.
    fn picture(width: u32, height: u32) -> DynamicImage {
        RgbImage::from_fn(width, height, |x, y| {
            let noise = (x * 7 + y * 13) as u8 % 64;
            if y < height / 2 {
                Rgb([255 - noise, noise, 0])
            } else {
                Rgb([0, noise, 255 - noise])
            }
        })
        .into()
    }

    /// Un PNG válido de ese tamaño.
    pub fn png(width: u32, height: u32) -> Vec<u8> {
        encoded(&picture(width, height), None)
    }

    fn encoded(image: &DynamicImage, icc: Option<Vec<u8>>) -> Vec<u8> {
        let mut bytes = Vec::new();
        write(PngEncoder::new(&mut bytes), image, icc).unwrap();
        bytes
    }

    fn jpeg(image: &DynamicImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        write(JpegEncoder::new(&mut bytes), image, None).unwrap();
        bytes
    }

    fn decode(cover: &Cover) -> DynamicImage {
        image::load_from_memory(&cover.bytes).unwrap()
    }

    /// PNG de una fila que dice medir `side` por lado.
    fn liar(side: u32) -> Vec<u8> {
        let mut bytes = png(200, 1);
        bytes[16..20].copy_from_slice(&side.to_be_bytes());
        bytes[20..24].copy_from_slice(&side.to_be_bytes());
        let mut crc = !0u32;
        for byte in &bytes[12..29] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
        }
        bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
        bytes
    }

    #[test]
    fn requests_share_a_few_sizes() {
        for (asked, size) in [
            (0, 160),
            (48, 160),
            (160, 160),
            (161, 256),
            (300, 512),
            (1000, 1280),
            (u32::MAX, 1280),
        ] {
            assert_eq!(step(asked), size, "{asked}");
        }
    }

    #[test]
    fn keeps_the_proportion_and_becomes_a_light_jpeg() {
        let original = png(800, 400);
        let cover = shrink(&original, 160).unwrap();
        assert_eq!(cover.mime, "image/jpeg");
        assert!(cover.bytes.len() < original.len() / 4);
        let small = decode(&cover);
        assert_eq!((small.width(), small.height()), (160, 80));
        // Finita: el lado menor nunca llega a cero.
        let line = decode(&shrink(&png(2000, 2), 160).unwrap());
        assert_eq!((line.width(), line.height()), (160, 1));
    }

    #[test]
    fn never_enlarges() {
        assert_eq!(shrink(&png(160, 100), 160), None);
        assert_eq!(shrink(&png(10, 10), 160), None);
    }

    #[test]
    fn a_copy_heavier_than_the_original_is_discarded() {
        // Plana: el PNG original pesa casi nada.
        let flat: DynamicImage = RgbImage::from_pixel(161, 161, Rgb([9, 9, 9])).into();
        assert_eq!(shrink(&encoded(&flat, None), 160), None);
    }

    #[test]
    fn transparency_survives() {
        let mut image: RgbaImage = picture(400, 400).to_rgba8();
        let opaque = shrink(&encoded(&image.clone().into(), None), 160).unwrap();
        assert_eq!(opaque.mime, "image/jpeg");

        for (x, _, pixel) in image.enumerate_pixels_mut() {
            *pixel = if x < 200 { Rgba([0; 4]) } else { *pixel };
        }
        let cover = shrink(&encoded(&image.into(), None), 160).unwrap();
        assert_eq!(cover.mime, "image/png");
        let small = decode(&cover).to_rgba8();
        assert_eq!(small.get_pixel(10, 80).0[3], 0);
        assert_eq!(small.get_pixel(150, 80).0[3], 255);
    }

    #[test]
    fn exif_orientation_is_applied() {
        let mut bytes = jpeg(&picture(400, 200));
        // Segmento EXIF mínimo con orientación 6: girar 90° a la derecha.
        let exif = b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\
            \x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        bytes.splice(2..2, exif.iter().copied());
        let small = decode(&shrink(&bytes, 160).unwrap()).to_rgb8();
        assert_eq!(small.dimensions(), (80, 160));
        // Lo que estaba arriba (rojo) queda a la derecha.
        assert!(small.get_pixel(75, 80).0[0] > 150);
        assert!(small.get_pixel(5, 80).0[2] > 150);
    }

    #[test]
    fn small_rgb_color_profiles_are_kept() {
        let profile = |space: &[u8; 4], len: usize| {
            let mut icc = vec![0; len];
            icc[16..20].copy_from_slice(space);
            icc
        };
        for (icc, kept) in [
            (profile(b"RGB ", 500), true),
            (profile(b"GRAY", 500), false),
            (profile(b"RGB ", MAX_ICC_BYTES + 1), false),
        ] {
            let original = encoded(&picture(400, 400), Some(icc.clone()));
            let cover = shrink(&original, 160).unwrap();
            let mut decoder = ImageReader::new(Cursor::new(&cover.bytes))
                .with_guessed_format()
                .unwrap()
                .into_decoder()
                .unwrap();
            let found = decoder.icc_profile().unwrap();
            assert_eq!(found, kept.then_some(icc));
        }
    }

    #[test]
    fn broken_or_huge_images_are_left_alone() {
        let whole = png(400, 400);
        for bytes in [
            &b"\xff\xd8\xff"[..],
            b"GIF89a",
            b"RIFF\x10\0\0\0WEBPVP8 ",
            b"<svg/>",
            b"",
            &whole[..whole.len() / 2],
            // Bombas: poco archivo que dice ser enorme.
            &liar(MAX_SIDE + 1),
            &liar(MAX_SIDE - 1),
        ] {
            assert_eq!(shrink(bytes, 160), None);
        }
    }
}
