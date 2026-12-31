//! Caché de miniaturas en memoria, acotada por bytes. Módulo privado (no forma
//! parte de la fachada).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rusonic_core::Cover;

/// Lo que ocupa una entrada además de su imagen, a ojo. Hace que las que no
/// tienen imagen también cuenten para el límite.
const ENTRY_OVERHEAD: usize = 256;

/// Versión de un archivo: si cambia, sus miniaturas ya no valen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

/// Miniaturas por archivo de origen y tamaño. Al llenarse descarta la que hace
/// más que no se usa.
#[derive(Debug)]
pub struct Cache {
    entries: HashMap<(PathBuf, u32), Entry>,
    bytes: usize,
    max_bytes: usize,
    /// Avanza con cada uso.
    clock: u64,
}

#[derive(Debug)]
struct Entry {
    stamp: Stamp,
    /// None: para este tamaño se sirve la original.
    thumbnail: Option<Cover>,
    used: u64,
    bytes: usize,
}

impl Cache {
    pub fn new(max_bytes: usize) -> Cache {
        Cache {
            entries: HashMap::new(),
            bytes: 0,
            max_bytes,
            clock: 0,
        }
    }

    /// La miniatura guardada para esa versión del archivo. None si no hay;
    /// `Some(None)` si ya se sabe que hay que servir la original.
    pub fn get(&mut self, path: &Path, stamp: Stamp, size: u32) -> Option<Option<Cover>> {
        self.clock += 1;
        let entry = self.entries.get_mut(&(path.to_owned(), size))?;
        if entry.stamp != stamp {
            return None;
        }
        entry.used = self.clock;
        Some(entry.thumbnail.clone())
    }

    pub fn put(&mut self, path: PathBuf, stamp: Stamp, size: u32, thumbnail: Option<Cover>) {
        self.clock += 1;
        let image = thumbnail.as_ref().map_or(0, |cover| cover.bytes.len());
        let entry = Entry {
            stamp,
            thumbnail,
            used: self.clock,
            bytes: image + path.as_os_str().len() + ENTRY_OVERHEAD,
        };
        self.bytes += entry.bytes;
        if let Some(old) = self.entries.insert((path, size), entry) {
            self.bytes -= old.bytes;
        }
        while self.bytes > self.max_bytes {
            let oldest = self.entries.iter().min_by_key(|(_, entry)| entry.used);
            let Some(key) = oldest.map(|(key, _)| key.clone()) else {
                break;
            };
            if let Some(old) = self.entries.remove(&key) {
                self.bytes -= old.bytes;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: Stamp = Stamp {
        modified: None,
        len: 1,
    };

    fn cover(len: usize) -> Option<Cover> {
        let mut bytes = b"\xff\xd8".to_vec();
        bytes.resize(len, 0);
        Cover::from_bytes(bytes)
    }

    impl Cache {
        fn has(&mut self, name: &str) -> bool {
            self.get(Path::new(name), V1, 160).is_some()
        }
    }

    #[test]
    fn entries_belong_to_a_size_and_a_version_of_the_file() {
        let mut cache = Cache::new(10_000);
        let path = Path::new("a");
        cache.put("a".into(), V1, 160, cover(10));
        assert_eq!(cache.get(path, V1, 160), Some(cover(10)));
        assert_eq!(cache.get(path, V1, 320), None);
        for changed in [
            Stamp { len: 2, ..V1 },
            Stamp {
                modified: Some(SystemTime::UNIX_EPOCH),
                ..V1
            },
        ] {
            assert_eq!(cache.get(path, changed, 160), None);
        }
        // La versión nueva ocupa el lugar de la vieja.
        cache.put("a".into(), Stamp { len: 2, ..V1 }, 160, None);
        assert_eq!(cache.get(path, V1, 160), None);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.bytes, ENTRY_OVERHEAD + 1);
    }

    #[test]
    fn the_least_recently_used_goes_first() {
        let mut cache = Cache::new(3 * (1000 + ENTRY_OVERHEAD + 1));
        for name in ["a", "b", "c"] {
            cache.put(name.into(), V1, 160, cover(1000));
        }
        assert!(cache.has("a"));
        cache.put("d".into(), V1, 160, cover(1000));
        assert!(!cache.has("b"));
        assert!(cache.has("a") && cache.has("c") && cache.has("d"));
        assert!(cache.bytes <= cache.max_bytes);
    }

    #[test]
    fn the_limit_holds_for_any_entry() {
        // Una que no entra ni sola no se guarda ni rompe la cuenta.
        let mut cache = Cache::new(1000);
        cache.put("grande".into(), V1, 160, cover(5000));
        assert!(!cache.has("grande"));
        assert_eq!(cache.bytes, 0);
        // Las que no tienen imagen también cuentan.
        for i in 0..100 {
            cache.put(format!("{i}").into(), V1, 160, None);
        }
        assert!(cache.bytes <= 1000 && cache.entries.len() == 3);
    }
}
