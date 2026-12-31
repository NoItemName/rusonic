//! Portada de una pista: imagen en su carpeta o embebida en los tags, entera o
//! en miniatura. Módulo privado (no forma parte de la fachada).

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lofty::config::ParseOptions;
use lofty::file::TaggedFileExt;
use lofty::picture::PictureType;
use lofty::probe::Probe;
use rusonic_core::Cover;
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;

use crate::cache::{Cache, Stamp};
use crate::thumbnail;

/// Archivo de imagen más grande que se lee. Las embebidas tienen además el
/// límite de lofty (16 MiB).
const MAX_FILE_BYTES: u64 = 32 << 20;

/// Memoria para miniaturas: más de mil de las que usan las tarjetas de la web.
const CACHE_BYTES: usize = 32 << 20;

/// Miniaturas que se generan a la vez. Acota la CPU y también la memoria: cada
/// una tiene su imagen original decodificada.
const WORKERS: usize = 2;

/// Nombres de portada conocidos (sin extensión), en orden de preferencia.
const COVER_STEMS: [&str; 4] = ["cover", "folder", "front", "album"];

/// Extensiones de imagen, en orden de preferencia: jpg/jpeg primero, luego
/// png, webp y gif al final. GIF animado: la miniatura usa el frame inicial.
const IMAGE_EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];

/// Las portadas de la librería, con su caché de miniaturas.
#[derive(Debug)]
pub struct Covers {
    cache: Mutex<Cache>,
    workers: Arc<Semaphore>,
}

impl Covers {
    pub fn new() -> Arc<Covers> {
        Arc::new(Covers {
            cache: Mutex::new(Cache::new(CACHE_BYTES)),
            workers: Arc::new(Semaphore::new(WORKERS)),
        })
    }

    /// Portada de `track`; con `size`, achicada (ver [`thumbnail::step`]) si
    /// se puede.
    pub async fn get(self: &Arc<Self>, track: &Path, size: Option<u32>) -> Option<Cover> {
        let track = track.to_owned();
        let source = spawn_blocking(move || Source::of(&track)).await.ok()??;
        if let Some(size) = size.map(thumbnail::step) {
            if let Some(thumbnail) = self.thumbnail(&source, size).await {
                return Some(thumbnail);
            }
        }
        spawn_blocking(move || source.read()).await.ok()?
    }

    /// Miniatura de `source`. None si hay que servir la original.
    async fn thumbnail(self: &Arc<Self>, source: &Source, size: u32) -> Option<Cover> {
        if let Some(cached) = self.cached(source, size) {
            return cached;
        }
        // Se espera acá y no en un hilo: los hilos bloqueantes son también los
        // que leen el audio. Si el cliente se va, su turno se descarta.
        let turn = self.workers.clone().acquire_owned().await.ok()?;
        // Otro pedido pudo generarla durante la espera.
        if let Some(cached) = self.cached(source, size) {
            return cached;
        }
        let (covers, job) = (self.clone(), source.clone());
        let work = spawn_blocking(move || {
            let _turn = turn;
            let original = job.read()?;
            let thumbnail = thumbnail::shrink(&original.bytes, size);
            covers.store(&job, size, thumbnail.clone());
            thumbnail
        });
        work.await.unwrap_or_else(|_| {
            // Una imagen que hace fallar al decodificador no se reintenta.
            self.store(source, size, None);
            None
        })
    }

    fn cached(&self, source: &Source, size: u32) -> Option<Option<Cover>> {
        self.cache().get(&source.path, source.stamp, size)
    }

    fn store(&self, source: &Source, size: u32, thumbnail: Option<Cover>) {
        self.cache()
            .put(source.path.clone(), source.stamp, size, thumbnail);
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Archivo del que sale una portada.
#[derive(Debug, Clone)]
struct Source {
    path: PathBuf,
    stamp: Stamp,
    /// Es la pista misma: la imagen está en sus tags.
    embedded: bool,
}

impl Source {
    /// El de `track`: primero la carpeta, después los tags, que recién se
    /// miran al leerlo. Lo ilegible o que no es una imagen conocida se saltea.
    fn of(track: &Path) -> Option<Source> {
        in_folder(track.parent()?).or_else(|| {
            let file = File::open(track).ok()?;
            Source::new(track.to_owned(), &file, true)
        })
    }

    fn new(path: PathBuf, file: &File, embedded: bool) -> Option<Source> {
        let meta = file.metadata().ok()?;
        let stamp = Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        };
        Some(Source {
            path,
            stamp,
            embedded,
        })
    }

    /// `path` si es una imagen conocida que no excede el límite.
    fn image(path: PathBuf) -> Option<Source> {
        let file = File::open(&path).ok()?;
        let source = Source::new(path, &file, false)?;
        let mut signature = Vec::new();
        file.take(12).read_to_end(&mut signature).ok()?;
        Cover::from_bytes(signature)?;
        (source.stamp.len <= MAX_FILE_BYTES).then_some(source)
    }

    /// La portada entera.
    fn read(&self) -> Option<Cover> {
        if self.embedded {
            return embedded(&self.path);
        }
        // El archivo pudo crecer desde que se miró su tamaño.
        let mut bytes = Vec::new();
        let file = File::open(&self.path).ok()?;
        file.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
        Cover::from_bytes(bytes)
    }
}

/// Primera imagen válida de `dir`: los nombres conocidos en su orden y
/// después el resto por nombre (`read_dir` no garantiza ningún orden).
fn in_folder(dir: &Path) -> Option<Source> {
    let mut images: Vec<((usize, usize), PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            Some((rank(&path)?, path))
        })
        .collect();
    images.sort();
    images
        .into_iter()
        // is_file: abrir una tubería con nombre bloquearía.
        .filter(|(_, path)| path.is_file())
        .find_map(|(_, path)| Source::image(path))
}

/// Preferencia de un archivo (menor es mejor), sin distinguir mayúsculas.
/// None si la extensión no es de imagen.
fn rank(path: &Path) -> Option<(usize, usize)> {
    let position = |names: &[&str], name: Option<&std::ffi::OsStr>| {
        let name = name?.to_str()?;
        names.iter().position(|n| n.eq_ignore_ascii_case(name))
    };
    let ext = position(&IMAGE_EXTENSIONS, path.extension())?;
    match position(&COVER_STEMS, path.file_stem()) {
        Some(stem) => Some((stem, ext)),
        // Entre nombres desconocidos decide el nombre, no la extensión.
        None => Some((COVER_STEMS.len(), 0)),
    }
}

/// Imagen embebida en los tags: la marcada como tapa o, si no hay, la primera.
fn embedded(track: &Path) -> Option<Cover> {
    let file = Probe::open(track)
        .ok()?
        .options(ParseOptions::new().read_properties(false))
        .read()
        .ok()?;
    let mut pictures: Vec<_> = file.tags().iter().flat_map(|t| t.pictures()).collect();
    // El orden es estable: entre iguales se respeta el del archivo.
    pictures.sort_by_key(|p| p.pic_type() != PictureType::CoverFront);
    pictures
        .into_iter()
        .find_map(|p| Cover::from_bytes(p.data().to_vec()))
}

#[cfg(test)]
mod tests {
    // Tests de portada vía la API pública: tests/cover.rs. Acá quedan los
    // dos que necesitan los internals (Source, caché y semáforo).
    use super::*;
    use std::time::Duration;

    use crate::thumbnail::tests::png;

    const JPEG: &[u8] = b"\xff\xd8\xff";
    /// Firma mínima reconocible de WebP (12 bytes exactos que mira
    /// `Source::image`) seguida de relleno.
    const WEBP: &[u8] = b"RIFF\x00\x00\x00\x00WEBPpad";
    /// Firma mínima reconocible de GIF (el resto es relleno).
    const GIF: &[u8] = b"GIF89a\x00\x00\x00pad";

    fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rusonic-cover-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Escribe una imagen reconocible: la firma JPEG seguida de su nombre.
    fn image(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), [JPEG, name.as_bytes()].concat()).unwrap();
    }

    /// Ancho de una portada PNG o de una miniatura JPEG.
    fn width(cover: Option<Cover>) -> u32 {
        image::load_from_memory(&cover.unwrap().bytes)
            .unwrap()
            .width()
    }

    #[test]
    fn rank_puts_webp_and_gif_last() {
        // Preferencia por extensión dentro de un mismo nombre conocido.
        assert_eq!(rank(Path::new("cover.jpg")), Some((0, 0)));
        assert_eq!(rank(Path::new("cover.png")), Some((0, 2)));
        assert_eq!(rank(Path::new("cover.webp")), Some((0, 3)));
        assert_eq!(rank(Path::new("cover.gif")), Some((0, 4)));
        // Sin extensión conocida: None (no pasa el filtro).
        assert_eq!(rank(Path::new("cover.svg")), None);
        assert_eq!(rank(Path::new("cover.bmp")), None);
        // Nombres desconocidos pierden con cualquier extensión de imagen.
        assert_eq!(rank(Path::new("otra.webp")), Some((COVER_STEMS.len(), 0)));
    }

    #[tokio::test]
    async fn in_folder_finds_webp_and_gif() {
        let dir = tmpdir("webp-gif");
        // webp: se sirve entero, con su mime.
        std::fs::write(dir.join("cover.webp"), WEBP).unwrap();
        let track = dir.join("t.mp3");
        let cover = Source::of(&track).unwrap().read();
        assert_eq!(cover.map(|c| c.mime), Some("image/webp"));

        // webp + gif: gana el webp (extensión antes que gif).
        std::fs::write(dir.join("cover.gif"), GIF).unwrap();
        let cover = Source::of(&track).unwrap().read();
        assert_eq!(cover.map(|c| c.mime), Some("image/webp"));

        // Con un png aparece: el webp deja de ganarle.
        std::fs::write(dir.join("cover.png"), b"\x89PNG\r\n\x1a\npad").unwrap();
        let cover = Source::of(&track).unwrap().read();
        assert_eq!(cover.map(|c| c.mime), Some("image/png"));

        // Solo gif: se sirve.
        std::fs::remove_file(dir.join("cover.webp")).unwrap();
        std::fs::remove_file(dir.join("cover.png")).unwrap();
        let cover = Source::of(&track).unwrap().read();
        assert_eq!(cover.map(|c| c.mime), Some("image/gif"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_broken_image_is_served_as_it_is_and_tried_once() {
        let dir = tmpdir("broken");
        image(&dir, "cover.jpg");
        let track = dir.join("t.mp3");
        let covers = Covers::new();
        let original = covers.get(&track, None).await;
        assert!(original.is_some());
        assert_eq!(covers.get(&track, Some(100)).await, original);
        let source = Source::of(&track).unwrap();
        assert_eq!(covers.cached(&source, 160), Some(None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn only_new_thumbnails_wait_for_a_turn() {
        let dir = tmpdir("turns");
        std::fs::write(dir.join("cover.png"), png(400, 400)).unwrap();
        let track = dir.join("t.mp3");
        let covers = Covers::new();
        let ready = covers.get(&track, Some(160)).await;

        let turns = covers.workers.acquire_many(WORKERS as u32).await.unwrap();
        assert_eq!(covers.get(&track, Some(160)).await, ready);
        assert!(covers.get(&track, None).await.is_some());
        let waiting = covers.get(&track, Some(256));
        let waited = tokio::time::timeout(Duration::from_millis(100), waiting).await;
        assert!(waited.is_err());
        // El que se fue no retiene su turno.
        drop(turns);
        assert_eq!(width(covers.get(&track, Some(256)).await), 256);
        assert_eq!(covers.workers.available_permits(), WORKERS);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
