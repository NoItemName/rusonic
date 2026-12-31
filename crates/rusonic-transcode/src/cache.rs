//! Caché en disco de pistas convertidas. Módulo privado: se usa a través de
//! `Transcoder::convert`.
//!
//! Se guarda el archivo completo porque el navegador necesita tamaño y `Range`
//! para mostrar la duración y saltar, y la salida de ffmpeg por un pipe no
//! tiene ninguno de los dos.

use std::collections::HashMap;
use std::fs::FileTimes;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::SystemTime;

use rusonic_core::CoreError;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

/// Extensión de lo que todavía se está escribiendo.
const PARTIAL: &str = "part";

#[derive(Debug)]
pub(crate) struct Cache {
    dir: PathBuf,
    max_bytes: u64,
    /// Conversiones simultáneas permitidas.
    slots: Arc<Semaphore>,
    /// Un candado por entrada en curso: la segunda petición de la misma pista
    /// espera a la primera en vez de convertir otra vez.
    locks: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
}

impl Cache {
    /// `dir` es de uso exclusivo de la caché. Borra lo que dejó a medias un
    /// proceso anterior.
    pub fn new(dir: PathBuf, max_bytes: u64, slots: usize) -> Self {
        for file in files(&dir) {
            if file.path.extension().is_some_and(|ext| ext == PARTIAL) {
                let _ = std::fs::remove_file(file.path);
            }
        }
        Self {
            dir,
            max_bytes,
            slots: Arc::new(Semaphore::new(slots)),
            locks: Mutex::default(),
        }
    }

    /// Abre la entrada `name`; si no está, la genera con `make`, que recibe
    /// dónde escribir. Devuelve el archivo abierto y no su ruta: sigue legible
    /// aunque la caché lo descarte mientras se está enviando.
    ///
    /// Si quien pide se va mientras espera turno, no se convierte nada. Si ya
    /// había empezado, la conversión termina igual y queda guardada.
    pub async fn get_or_create<F, Fut>(
        self: &Arc<Self>,
        name: String,
        make: F,
    ) -> Result<tokio::fs::File, CoreError>
    where
        F: FnOnce(PathBuf) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), CoreError>> + Send,
    {
        if let Some(file) = self.open(&name) {
            return Ok(file);
        }
        let entry = self.lock_of(&name).lock_owned().await;
        if let Some(file) = self.open(&name) {
            return Ok(file);
        }
        let slot = self.slots.clone().acquire_owned().await;
        let slot = slot.map_err(|e| CoreError::Unsupported(e.to_string()))?;
        let cache = self.clone();
        let task = tokio::spawn(async move {
            let _held = (entry, slot);
            cache.create(&name, make).await
        });
        task.await
            .map_err(|e| CoreError::Unsupported(format!("la conversión se cortó: {e}")))?
    }

    async fn create<F, Fut>(&self, name: &str, make: F) -> Result<tokio::fs::File, CoreError>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = Result<(), CoreError>>,
    {
        let failed = |e: io::Error| CoreError::Unsupported(format!("caché de audio: {e}"));
        std::fs::create_dir_all(&self.dir).map_err(failed)?;
        let partial = self.dir.join(format!("{name}.{PARTIAL}"));
        let done = self.dir.join(name);
        let made = match make(partial.clone()).await {
            // El nombre definitivo aparece recién con el archivo completo.
            Ok(()) => std::fs::rename(&partial, &done).map_err(failed),
            Err(e) => Err(e),
        };
        if let Err(e) = made {
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
        let file = std::fs::File::open(&done).map_err(failed)?;
        self.trim(&done);
        Ok(tokio::fs::File::from_std(file))
    }

    /// Abre una entrada terminada y la marca como recién usada. Se usa la
    /// fecha de acceso: la de modificación identifica la versión del archivo.
    fn open(&self, name: &str) -> Option<tokio::fs::File> {
        let file = std::fs::File::open(self.dir.join(name)).ok()?;
        let _ = file.set_times(FileTimes::new().set_accessed(SystemTime::now()));
        Some(tokio::fs::File::from_std(file))
    }

    fn lock_of(&self, name: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(name).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::default();
        locks.insert(name.to_owned(), Arc::downgrade(&lock));
        lock
    }

    /// Descarta lo usado hace más tiempo hasta entrar en `max_bytes`, sin
    /// tocar `keep` (lo recién hecho) ni lo que se está escribiendo.
    fn trim(&self, keep: &Path) {
        let mut done = files(&self.dir);
        done.retain(|file| file.path.extension().is_none_or(|ext| ext != PARTIAL));
        done.sort_by_key(|file| file.used);
        let mut total: u64 = done.iter().map(|file| file.size).sum();
        for file in done.iter().filter(|file| file.path != keep) {
            if total <= self.max_bytes {
                break;
            }
            if std::fs::remove_file(&file.path).is_ok() {
                total -= file.size;
            }
        }
    }
}

struct Entry {
    path: PathBuf,
    size: u64,
    used: SystemTime,
}

/// Archivos de la carpeta; vacío si no existe.
fn files(dir: &Path) -> Vec<Entry> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let entry = |file: std::fs::DirEntry| {
        let meta = file.metadata().ok().filter(|meta| meta.is_file())?;
        Some(Entry {
            path: file.path(),
            size: meta.len(),
            used: meta.accessed().ok()?,
        })
    };
    entries.filter_map(entry).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::io::AsyncReadExt;

    fn cache(name: &str, max_bytes: u64, slots: usize) -> Arc<Cache> {
        let dir = std::env::temp_dir().join(format!("rusonic-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Arc::new(Cache::new(dir, max_bytes, slots))
    }

    fn names(cache: &Cache) -> Vec<String> {
        let files = files(&cache.dir).into_iter();
        let mut names: Vec<_> = files
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    async fn write(path: PathBuf) -> Result<(), CoreError> {
        std::fs::write(path, b"0123456789").unwrap();
        Ok(())
    }

    async fn fail(path: PathBuf) -> Result<(), CoreError> {
        std::fs::write(path, b"a medias").unwrap();
        Err(CoreError::Unsupported("falla".into()))
    }

    fn used_at(cache: &Cache, name: &str, secs: u64) {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        let file = std::fs::File::open(cache.dir.join(name)).unwrap();
        file.set_times(FileTimes::new().set_accessed(time)).unwrap();
    }

    #[tokio::test]
    async fn same_entry_is_made_once_for_simultaneous_requests() {
        let cache = cache("once", 100, 2);
        let runs = Arc::new(AtomicUsize::new(0));
        let ask = || {
            let runs = runs.clone();
            cache.get_or_create("a".into(), |path| async move {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                write(path).await
            })
        };
        let (one, two) = tokio::join!(ask(), ask());
        for file in [one, two] {
            let mut text = String::new();
            file.unwrap().read_to_string(&mut text).await.unwrap();
            assert_eq!(text, "0123456789");
        }
        ask().await.unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(names(&cache), ["a"]);
    }

    #[tokio::test]
    async fn failure_leaves_nothing_and_can_be_retried() {
        let cache = cache("fail", 100, 1);
        let err = cache.get_or_create("a".into(), fail).await.unwrap_err();
        assert_eq!(err, CoreError::Unsupported("falla".into()));
        assert!(names(&cache).is_empty());
        cache.get_or_create("a".into(), write).await.unwrap();
        assert_eq!(names(&cache), ["a"]);
    }

    #[tokio::test]
    async fn trim_drops_the_least_recently_used() {
        let cache = cache("trim", 25, 1);
        for (name, secs) in [("a", 100), ("b", 200)] {
            cache.get_or_create(name.into(), write).await.unwrap();
            used_at(&cache, name, secs);
        }
        // Pedir "a" la vuelve la más reciente: se descarta "b".
        let mut open = cache.get_or_create("b".into(), fail).await.unwrap();
        used_at(&cache, "b", 200);
        cache.get_or_create("a".into(), fail).await.unwrap();
        std::fs::write(cache.dir.join("x.part"), [0; 90]).unwrap();
        cache.get_or_create("c".into(), write).await.unwrap();
        assert_eq!(names(&cache), ["a", "c", "x.part"]);
        // Quien ya la tenía abierta la termina de leer.
        let mut text = String::new();
        open.read_to_string(&mut text).await.unwrap();
        assert_eq!(text, "0123456789");
        // Lo que dejó a medias un proceso anterior se borra al arrancar.
        let again = Cache::new(cache.dir.clone(), 25, 1);
        assert_eq!(names(&again), ["a", "c"]);
    }

    #[tokio::test]
    async fn conversions_wait_for_a_free_slot_and_survive_their_client() {
        let cache = cache("slots", 100, 1);
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let (started, running) = tokio::sync::oneshot::channel::<()>();
        let first = cache.get_or_create("a".into(), |path| async move {
            started.send(()).unwrap();
            wait.await.unwrap();
            write(path).await
        });
        // El cliente se va con la conversión empezada.
        tokio::select! {
            _ = first => panic!("no podía terminar"),
            _ = running => {}
        }
        // Sin lugar: el segundo espera, y si se va no convierte nada.
        let second = cache.get_or_create("b".into(), write);
        let second = tokio::time::timeout(Duration::from_millis(30), second).await;
        assert!(second.is_err());
        release.send(()).unwrap();
        cache.get_or_create("a".into(), fail).await.unwrap();
        assert_eq!(names(&cache), ["a"]);
    }

    #[tokio::test]
    async fn unusable_dir_and_panics_are_errors() {
        let blocker = cache("blocked", 100, 1);
        std::fs::write(&blocker.dir, b"x").unwrap();
        let inside = Arc::new(Cache::new(blocker.dir.join("sub"), 100, 1));
        assert!(inside.get_or_create("a".into(), write).await.is_err());
        let cache = cache("panic", 100, 1);
        let broken = |_| async { panic!("conversión rota") };
        assert!(cache.get_or_create("a".into(), broken).await.is_err());
        // El lugar y el candado se liberan.
        cache.get_or_create("a".into(), write).await.unwrap();
    }
}
