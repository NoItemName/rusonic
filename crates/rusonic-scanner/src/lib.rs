//! rusonic-scanner: walk + metadata + upsert incremental. Depende: db, core.
//! Fachada pública única: `Scanner`.
//!
//! Escaneo incremental: recorre la carpeta de música, lee tags con lofty
//! (ffprobe como fallback de duración), hace upsert en lotes (una
//! transacción cada BATCH_SIZE archivos) y borra de la librería lo que ya
//! no existe en disco. Ante la duda (raíz vacía o ilegible) no borra: avisa.
//! El estado del escaneo vive en la DB (scan_status) para que
//! `getScanStatus` lo lea.

mod cache;
mod cover;
mod cue;
mod metadata;
mod thumbnail;
mod walk;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusonic_core::{CoreError, Cover, MediaFile, ScanStatus};
use rusonic_db::Db;
use tokio::task::spawn_blocking;

use cover::Covers;

/// Archivos por commit durante el escaneo (decisión de diseño: lotes de
/// 100-500 para no saturar la DB; usamos 200).
const BATCH_SIZE: usize = 200;

/// Fachada del escáner de librería.
///
/// Multi-root: escanea UNA o más carpetas (Music + carpetas de usuario del
/// reference, como /var/music + /var/users/fguida + /var/users/gaby). La
/// misma semántica que el reference: la librería es la unión de todas las
/// raíces; al limpiar, solo se borran paths que ya no están en ninguna.
/// Una raíz vacía o ilegible no se limpia: puede ser un disco sin montar.
#[derive(Debug, Clone)]
pub struct Scanner {
    db: Db,
    dirs: Vec<PathBuf>,
    /// Compartidas por todos los clones, con su caché.
    covers: Arc<Covers>,
}

impl Scanner {
    /// Crea un escáner para las raíces dadas. Valida que TODAS existan y
    /// sean directorio; canonicaliza cada una y descarta duplicados.
    pub fn new(db: &Db, dirs: &[PathBuf]) -> Result<Self, CoreError> {
        if dirs.is_empty() {
            return Err(CoreError::InvalidInput(
                "sin carpetas de música configuradas".into(),
            ));
        }
        let mut canonical_dirs = Vec::with_capacity(dirs.len());
        for dir in dirs {
            if !dir.is_dir() {
                return Err(CoreError::InvalidInput(format!(
                    "carpeta de música no encontrada: {}",
                    dir.display()
                )));
            }
            let canonical = walk::canonical(dir)
                .ok_or_else(|| CoreError::InvalidInput("ruta inaccesible".into()))?;
            if !canonical_dirs.contains(&canonical) {
                canonical_dirs.push(canonical);
            }
        }
        Ok(Self {
            db: db.clone(),
            dirs: canonical_dirs,
            covers: Covers::new(),
        })
    }

    /// Carpetas de música escaneadas (para `getMusicFolders` y tests).
    pub fn music_dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    /// Portada de una pista: la imagen de su carpeta o, si no hay, la
    /// embebida en sus tags. Con `size` (píxeles del lado mayor), una copia
    /// reducida al tamaño fijo que lo cubre, hasta 1280; es la original si ya
    /// es más chica o no se puede procesar.
    ///
    /// Lee la ruta tal cual llega: el llamador tiene que haberla sacado de
    /// la librería.
    pub async fn cover(&self, track: &Path, size: Option<u32>) -> Option<Cover> {
        self.covers.get(track, size).await
    }

    /// Estado del escaneo (lo que devuelve `getScanStatus`).
    pub async fn status(&self) -> Result<ScanStatus, CoreError> {
        self.db.scan_status().await
    }

    /// Escanea toda la librería de forma incremental.
    ///
    /// - Si ya hay un escaneo en curso (flag en DB), devuelve su estado
    ///   sin reentrar.
    /// - Archivos ilegibles cuentan como error pero no abortan el escaneo
    ///   ni salen de la librería.
    /// - Al final borra de la librería lo que ya no está en disco, salvo en
    ///   las raíces dudosas (ver [`Doubtful`]).
    pub async fn scan(&self) -> Result<ScanStatus, CoreError> {
        if self.db.scan_start().await? {
            let message = self
                .scan_inner()
                .await
                .unwrap_or_else(|e| Some(e.to_string()));
            self.db.scan_finish(message).await?;
        }
        self.db.scan_status().await
    }

    /// Núcleo del escaneo: walk + lofty + upsert en lotes + limpieza.
    /// Devuelve los avisos para el usuario, si hubo.
    async fn scan_inner(&self) -> Result<Option<String>, ScanError> {
        let mut errors = 0u64;
        let mut seen: HashSet<String> = HashSet::new();
        let mut doubtful: Vec<Doubtful> = Vec::new();

        // Una pasada por cada raíz; `seen` es compartido, así que raíces
        // duplicadas o anidadas no contaminan la librería ni la limpieza.
        for root in &self.dirs {
            // Raíz canónica como texto: es la clave de musicFolderId en la DB.
            let root_name = root.to_string_lossy().into_owned();
            let dir = root.clone();
            let walk = spawn_blocking(move || walk::walk_audio(&dir)).await?;
            if walk.incomplete || walk.files.is_empty() {
                doubtful.push(Doubtful {
                    root: root_name.clone(),
                    incomplete: walk.incomplete,
                    kept: 0,
                });
            }

            // Cues primero: un archivo físico reclamado por un cue NO se
            // indexa como pista normal (el cue crea pistas virtuales). El
            // físico reclamado tampoco entra en `seen`: la fila física vieja
            // de la librería se limpia (lo deseado).
            let (claims, files) = spawn_blocking(move || {
                let claims = cue::resolve_cues(&walk.cues, &walk.files);
                let files: Vec<walk::FoundFile> = walk
                    .files
                    .into_iter()
                    .filter(|f| !claims.contains_key(&f.path))
                    .collect();
                (claims, files)
            })
            .await?;

            for chunk in files.chunks(BATCH_SIZE) {
                // Visto = está en disco, aunque después falle la lectura.
                seen.extend(chunk.iter().map(|f| f.path.to_string_lossy().into_owned()));
                let (files, root_name) = (chunk.to_vec(), root_name.clone());
                let (batch, failed) =
                    spawn_blocking(move || read_batch(&files, &root_name)).await?;
                self.db.upsert_media_files(&batch).await?;
                self.db.scan_progress(batch.len() as u64, failed).await?;
                errors += failed;
            }

            // Pistas virtuales de los cues (bloqueante: lofty + ffprobe del
            // físico, como cualquier otro archivo).
            let claims: Vec<cue::CueClaim> = claims.into_values().collect();
            for chunk in claims.chunks(BATCH_SIZE) {
                let (claims, root_name) = (chunk.to_vec(), root_name.clone());
                let (batch, failed) =
                    spawn_blocking(move || virtual_batch(&claims, &root_name)).await?;
                seen.extend(batch.iter().map(|m| m.path.clone()));
                self.db.upsert_media_files(&batch).await?;
                self.db.scan_progress(batch.len() as u64, failed).await?;
                errors += failed;
            }
        }

        // Limpieza: borrar rutas en la DB que ya no están en disco.
        for path in self.db.all_media_paths().await? {
            if !seen.contains(&path) && !keep(&mut doubtful, &path) {
                self.db.delete_media_file(&path).await?;
            }
        }

        let mut warnings: Vec<String> = doubtful.iter().filter_map(Doubtful::warning).collect();
        if errors > 0 {
            warnings.push(format!("{errors} archivos con error de lectura"));
        }
        Ok((!warnings.is_empty()).then(|| warnings.join("; ")))
    }
}

/// Lo que aborta un escaneo; llega al usuario como `ScanStatus::message`.
#[derive(Debug, thiserror::Error)]
enum ScanError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("falló la lectura de la carpeta de música: {0}")]
    Task(#[from] tokio::task::JoinError),
}

/// Raíz cuyo contenido en disco no es de fiar: el walk quedó incompleto o no
/// encontró ningún audio (típico de un disco sin montar). No se borra nada
/// de lo que la librería tiene bajo ella.
#[derive(Debug)]
struct Doubtful {
    root: String,
    incomplete: bool,
    /// Pistas que se habrían borrado.
    kept: u64,
}

impl Doubtful {
    /// Aviso para el usuario. Una raíz vacía que nunca tuvo pistas es normal.
    fn warning(&self) -> Option<String> {
        let Self { root, kept, .. } = self;
        if self.incomplete {
            Some(format!(
                "no se pudo leer completa la carpeta {root}: no se borró ninguna de sus pistas"
            ))
        } else if *kept > 0 {
            Some(format!(
                "la carpeta {root} no tiene archivos de audio (¿disco sin montar?): \
                 se conservan sus pistas ({kept})"
            ))
        } else {
            None
        }
    }
}

/// ¿`path` está bajo alguna raíz dudosa? Se decide por la ruta y no por la
/// columna `root`: cubre las filas sin raíz (anteriores a la migración 0007)
/// y las raíces anidadas, donde la fila puede figurar en la de afuera.
fn keep(doubtful: &mut [Doubtful], path: &str) -> bool {
    let mut keep = false;
    for d in doubtful {
        if Path::new(path).starts_with(&d.root) {
            d.kept += 1;
            keep = true;
        }
    }
    keep
}

/// Lee la metadata de un lote (bloqueante). Devuelve las pistas leídas y
/// cuántos archivos fallaron.
fn read_batch(files: &[walk::FoundFile], root: &str) -> (Vec<MediaFile>, u64) {
    let mut batch = Vec::with_capacity(files.len());
    let mut failed = 0;
    for found in files {
        match metadata::read_media_file(&found.path, found.size, found.mtime) {
            Ok(mut media) => {
                media.root = root.to_owned();
                batch.push(media);
            }
            Err(_) => failed += 1,
        }
    }
    (batch, failed)
}

/// Lee el físico de cada claim de cue y deriva sus pistas virtuales
/// (bloqueante). Los cues sin audio ya fueron descartados por
/// [`cue::resolve_cues`].
fn virtual_batch(claims: &[cue::CueClaim], root: &str) -> (Vec<MediaFile>, u64) {
    let mut batch = Vec::new();
    let mut failed = 0;
    for claim in claims {
        match metadata::read_media_file(&claim.file.path, claim.file.size, claim.file.mtime) {
            Ok(physical) => {
                batch.extend(cue::virtual_tracks(&physical, &claim.sheet, &claim.tracks));
            }
            Err(_) => failed += 1,
        }
    }
    for media in &mut batch {
        media.root = root.to_owned();
    }
    (batch, failed)
}
