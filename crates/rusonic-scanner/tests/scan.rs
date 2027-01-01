//! Integration tests del escáner: usan solo la API pública (`Scanner`, `Db`).
//! DB real (en memoria) + filesystem en tempdirs, como los tests originales.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rusonic_core::{CoreError, MediaFile};
use rusonic_db::Db;
use rusonic_scanner::Scanner;

async fn db() -> Db {
    Db::open_in_memory().await.unwrap()
}

fn music_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rusonic-scan-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap()
}

/// Fila de librería mínima (para sembrar la DB sin pasar por el escáner).
fn row(path: impl AsRef<Path>, root: impl AsRef<str>) -> MediaFile {
    MediaFile {
        path: path.as_ref().to_string_lossy().into_owned(),
        title: "t".into(),
        artist: None,
        album: None,
        album_artist: None,
        track: None,
        disc: None,
        year: None,
        genre: None,
        duration_ms: None,
        size: 1,
        mtime: 1,
        format: "mp3".into(),
        root: root.as_ref().into(),
        physical_path: None,
        start_ms: None,
    }
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Rutas de la librería relativas a `base`, ordenadas.
async fn library(database: &Db, base: &Path) -> Vec<String> {
    let base = canonical(base);
    let mut paths: Vec<String> = database
        .all_media_paths()
        .await
        .unwrap()
        .iter()
        .map(|p| {
            let p = Path::new(p);
            p.strip_prefix(&base)
                .unwrap_or(p)
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn new_rejects_missing_dir() {
    let database = db().await;
    let missing = PathBuf::from("/no/existe");
    let err = Scanner::new(&database, &[missing]).unwrap_err();
    assert!(matches!(err, CoreError::InvalidInput(_)), "got: {err}");
}

#[tokio::test]
async fn new_rejects_empty_dirs() {
    let database = db().await;
    let err = Scanner::new(&database, &[]).unwrap_err();
    assert!(matches!(err, CoreError::InvalidInput(_)), "got: {err}");
}

#[tokio::test]
async fn new_deduplicates_canonical_dirs() {
    let dir = music_dir("dedup");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let database = db().await;
    // Dos rutas a la misma carpeta (con . dentro) cuentan como una.
    let dup = dir.join(".").join("sub").join("..");
    let scanner = Scanner::new(&database, &[dir.clone(), dup]).unwrap();
    assert_eq!(scanner.music_dirs().len(), 1);
    assert_eq!(scanner.music_dirs()[0], canonical(&dir));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_indexes_files_and_records_status() {
    let dir = music_dir("basic");
    std::fs::create_dir_all(dir.join("Artista/Album")).unwrap();
    // mp3 falso: lofty no lo abre, pero el escaneo NO debe fallar.
    std::fs::write(dir.join("Artista/Album/01 una.mp3"), b"x").unwrap();
    std::fs::write(dir.join("Artista/Album/02 dos.mp3"), b"yy").unwrap();
    std::fs::write(dir.join("Artista/portada.jpg"), b"img").unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    // La carpeta queda canonicizada al construirse.
    assert_eq!(scanner.music_dirs()[0], canonical(&dir));
    let status = scanner.scan().await.unwrap();
    assert!(!status.running);
    assert_eq!(status.files, 2, "got: {status:?}");
    assert_eq!(status.errors, 0);
    assert!(status.started_at.is_some());
    assert!(status.finished_at.is_some());
    assert_eq!(database.media_file_count().await.unwrap(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_indexes_multiple_roots() {
    // Como el reference: Music + carpetas de usuario (fguida, gaby).
    let main = music_dir("multi-main");
    let user1 = music_dir("multi-user1");
    let user2 = music_dir("multi-user2");
    std::fs::create_dir_all(main.join("Queen")).unwrap();
    std::fs::write(main.join("Queen/a.mp3"), b"x").unwrap();
    std::fs::create_dir_all(user1.join("Solo")).unwrap();
    std::fs::write(user1.join("Solo/b.mp3"), b"x").unwrap();
    std::fs::write(user2.join("c.mp3"), b"x").unwrap(); // raíz directa

    let database = db().await;
    let scanner = Scanner::new(&database, &[main.clone(), user1.clone(), user2.clone()]).unwrap();
    let status = scanner.scan().await.unwrap();
    assert_eq!(status.files, 3, "got: {status:?}");
    assert_eq!(database.media_file_count().await.unwrap(), 3);

    // Sacar una raíz de la configuración: sus archivos salen de la
    // librería aunque sigan en disco; las otras raíces se conservan.
    let scanner = Scanner::new(&database, &[main.clone(), user2.clone()]).unwrap();
    assert_eq!(scanner.scan().await.unwrap().message, None);
    assert_eq!(database.media_file_count().await.unwrap(), 2);
    std::fs::remove_dir_all(&user1).unwrap();
    std::fs::remove_dir_all(&main).unwrap();
    std::fs::remove_dir_all(&user2).unwrap();
}

#[tokio::test]
async fn scan_is_incremental_and_removes_deleted() {
    let dir = music_dir("incremental");
    std::fs::create_dir_all(dir.join("A")).unwrap();
    std::fs::write(dir.join("A/uno.mp3"), b"x").unwrap();
    std::fs::write(dir.join("A/dos.mp3"), b"x").unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    assert_eq!(scanner.scan().await.unwrap().files, 2);
    assert_eq!(database.media_file_count().await.unwrap(), 2);

    // Re-escanear sin cambios: idempotente.
    assert_eq!(scanner.scan().await.unwrap().files, 2);
    assert_eq!(database.media_file_count().await.unwrap(), 2);

    // Borrar un archivo en disco y re-escanear: la librería lo pierde.
    std::fs::remove_file(dir.join("A/uno.mp3")).unwrap();
    assert_eq!(scanner.scan().await.unwrap().message, None);
    assert_eq!(library(&database, &dir).await, ["A/dos.mp3"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_with_many_files_batches_writes() {
    // 250 archivos > BATCH_SIZE: fuerza al menos 2 commits.
    let dir = music_dir("batch");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..250 {
        std::fs::write(dir.join(format!("t{i:03}.mp3")), b"x").unwrap();
    }
    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    let status = scanner.scan().await.unwrap();
    assert_eq!(status.files, 250);
    assert_eq!(database.media_file_count().await.unwrap(), 250);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_reentrant_returns_current_status() {
    let dir = music_dir("reentrant");
    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    // Forzar el flag "running": un scan() concurrente no reentrante.
    database.scan_start().await.unwrap();
    let status = scanner.scan().await.unwrap();
    assert!(status.running, "got: {status:?}");
    database.scan_finish(None).await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_counts_unreadable_files_as_errors() {
    // Un archivo sin permisos de lectura: el scanner lo cuenta como
    // error pero el escaneo termina bien.
    let dir = music_dir("errors");
    std::fs::write(dir.join("ok.mp3"), b"x").unwrap();
    let locked = dir.join("locked.mp3");
    std::fs::write(&locked, b"x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    let status = scanner.scan().await.unwrap();
    assert_eq!(status.files, 1, "got: {status:?}");
    assert_eq!(status.errors, 1);
    assert!(status
        .message
        .as_deref()
        .unwrap()
        .contains("error de lectura"));

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn scan_skips_files_with_invalid_utf8_names() {
    // Un nombre con bytes inválidos UTF-8 (bad\xff.mp3) no es elegible:
    // no se indexa, no cuenta como error y el escaneo no falla.
    use std::os::unix::ffi::OsStrExt;
    let dir = music_dir("invalid-utf8");
    std::fs::write(dir.join("ok.mp3"), b"x").unwrap();
    std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"bad\xff.mp3")), b"x").unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    let status = scanner.scan().await.unwrap();
    assert_eq!(status.files, 1, "got: {status:?}");
    assert_eq!(status.errors, 0);
    assert_eq!(library(&database, &dir).await, ["ok.mp3"]);
    assert_eq!(database.media_file_count().await.unwrap(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_stores_the_root_of_each_file() {
    // Cada archivo queda con la raíz (canónica) por la que se encontró.
    let main = music_dir("root-main");
    let other = music_dir("root-other");
    std::fs::create_dir_all(main.join("Q")).unwrap();
    std::fs::write(main.join("Q/a.mp3"), b"x").unwrap();
    std::fs::write(other.join("b.mp3"), b"x").unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, &[main.clone(), other.clone()]).unwrap();
    scanner.scan().await.unwrap();

    let roots = scanner.music_dirs().to_vec();
    let a = database
        .song_by_path(&format!("{}/Q/a.mp3", roots[0].display()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.root, roots[0].to_string_lossy());
    let b = database
        .song_by_path(&format!("{}/b.mp3", roots[1].display()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b.root, roots[1].to_string_lossy());
    std::fs::remove_dir_all(&main).unwrap();
    std::fs::remove_dir_all(&other).unwrap();
}

#[tokio::test]
async fn emptied_root_keeps_its_tracks_and_warns() {
    // Un punto de montaje sin montar es una carpeta vacía.
    let base = music_dir("emptied");
    std::fs::create_dir_all(base.join("a")).unwrap();
    std::fs::create_dir_all(base.join("b")).unwrap();
    std::fs::write(base.join("a/uno.mp3"), b"x").unwrap();
    std::fs::write(base.join("a/dos.mp3"), b"x").unwrap();
    std::fs::write(base.join("b/tres.mp3"), b"x").unwrap();
    let database = db().await;
    let scanner = Scanner::new(&database, &[base.join("a"), base.join("b")]).unwrap();
    assert_eq!(scanner.scan().await.unwrap().message, None);

    // b se vacía; en a se borra un archivo de verdad.
    std::fs::remove_file(base.join("b/tres.mp3")).unwrap();
    std::fs::remove_file(base.join("a/dos.mp3")).unwrap();
    let status = scanner.scan().await.unwrap();
    assert_eq!(library(&database, &base).await, ["a/uno.mp3", "b/tres.mp3"]);
    let message = status.message.unwrap();
    assert!(message.contains("/b"), "got: {message}");
    assert!(!message.contains("/a"), "got: {message}");

    // Con audio de nuevo, la raíz vuelve a limpiarse y no hay aviso.
    std::fs::write(base.join("b/cuatro.mp3"), b"x").unwrap();
    assert_eq!(scanner.scan().await.unwrap().message, None);
    assert_eq!(
        library(&database, &base).await,
        ["a/uno.mp3", "b/cuatro.mp3"]
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn missing_or_locked_root_keeps_its_tracks_and_warns() {
    let base = music_dir("missing");
    for root in ["a", "b"] {
        std::fs::create_dir_all(base.join(root)).unwrap();
        std::fs::write(base.join(root).join("t.mp3"), b"x").unwrap();
    }
    let database = db().await;
    let scanner = Scanner::new(&database, &[base.join("a"), base.join("b")]).unwrap();
    scanner.scan().await.unwrap();

    // a deja de existir; b existe pero no se puede listar.
    std::fs::remove_dir_all(base.join("a")).unwrap();
    chmod(&base.join("b"), 0o000);
    let status = scanner.scan().await.unwrap();
    chmod(&base.join("b"), 0o755);
    assert_eq!(library(&database, &base).await, ["a/t.mp3", "b/t.mp3"]);
    let message = status.message.unwrap();
    assert!(
        message.contains("/a") && message.contains("/b"),
        "got: {message}"
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn unreadable_subdirectory_keeps_the_whole_root() {
    let base = music_dir("partial");
    std::fs::create_dir_all(base.join("sub")).unwrap();
    std::fs::write(base.join("sub/oculta.mp3"), b"x").unwrap();
    std::fs::write(base.join("borrada.mp3"), b"x").unwrap();
    std::fs::write(base.join("visible.mp3"), b"x").unwrap();
    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&base)).unwrap();
    scanner.scan().await.unwrap();

    std::fs::remove_file(base.join("borrada.mp3")).unwrap();
    chmod(&base.join("sub"), 0o000);
    let status = scanner.scan().await.unwrap();
    chmod(&base.join("sub"), 0o755);
    // Con el walk incompleto no se borra nada bajo la raíz.
    assert_eq!(
        library(&database, &base).await,
        ["borrada.mp3", "sub/oculta.mp3", "visible.mp3"]
    );
    assert!(status.message.is_some());

    // Con el walk completo, sí.
    assert_eq!(scanner.scan().await.unwrap().message, None);
    assert_eq!(
        library(&database, &base).await,
        ["sub/oculta.mp3", "visible.mp3"]
    );
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn protection_covers_rows_without_root_but_not_unconfigured_roots() {
    // Filas anteriores a la migración 0007 (root = ''): pertenecen a la
    // raíz que contiene su path.
    let base = music_dir("legacy");
    std::fs::create_dir_all(base.join("a")).unwrap();
    std::fs::create_dir_all(base.join("a-vieja")).unwrap();
    std::fs::write(base.join("a/t.mp3"), b"x").unwrap();
    std::fs::write(base.join("a-vieja/t.mp3"), b"x").unwrap();
    let base = canonical(&base);
    let database = db().await;
    for (path, root) in [
        (base.join("a/legado.mp3"), String::new()),
        // Raíz que ya no está configurada, con un nombre que empieza
        // igual que la protegida.
        (
            base.join("a-vieja/t.mp3"),
            base.join("a-vieja").to_string_lossy().into_owned(),
        ),
    ] {
        database.upsert_media_file(&row(path, root)).await.unwrap();
    }
    std::fs::remove_file(base.join("a/t.mp3")).unwrap();

    let scanner = Scanner::new(&database, &[base.join("a")]).unwrap();
    let status = scanner.scan().await.unwrap();
    assert_eq!(library(&database, &base).await, ["a/legado.mp3"]);
    assert!(status.message.is_some());
    std::fs::remove_dir_all(&base).unwrap();
}

#[tokio::test]
async fn file_that_fails_to_read_keeps_its_row() {
    let dir = music_dir("transient");
    std::fs::write(dir.join("ok.mp3"), b"x").unwrap();
    std::fs::write(dir.join("falla.mp3"), b"x").unwrap();
    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    scanner.scan().await.unwrap();

    chmod(&dir.join("falla.mp3"), 0o000);
    let status = scanner.scan().await.unwrap();
    chmod(&dir.join("falla.mp3"), 0o644);
    assert_eq!((status.files, status.errors), (1, 1), "got: {status:?}");
    assert_eq!(library(&database, &dir).await, ["falla.mp3", "ok.mp3"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_does_not_block_the_runtime() {
    // Runtime de un solo hilo: si el escaneo leyera en él, el otro
    // future no avanzaría hasta el final del lote. Los mp3 falsos pasan
    // por ffprobe, así que leerlos tarda bastante.
    let dir = music_dir("blocking");
    for i in 0..20 {
        std::fs::write(dir.join(format!("{i}.mp3")), b"x").unwrap();
    }
    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    let started = std::time::Instant::now();
    let mut last = started;
    let mut longest_pause = std::time::Duration::ZERO;
    let scan = scanner.scan();
    tokio::pin!(scan);
    loop {
        tokio::select! {
            status = &mut scan => {
                assert_eq!(status.unwrap().files, 20);
                break;
            }
            () = tokio::time::sleep(std::time::Duration::from_millis(1)) => {
                longest_pause = longest_pause.max(last.elapsed());
                last = std::time::Instant::now();
            }
        }
    }
    let total = started.elapsed();
    // Sin ffprobe el escaneo es instantáneo y no hay nada que medir.
    if total > std::time::Duration::from_millis(200) {
        assert!(longest_pause < total / 2, "{longest_pause:?} de {total:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn simultaneous_scans_take_turns() {
    let dir = music_dir("race");
    for i in 0..20 {
        std::fs::write(dir.join(format!("{i}.mp3")), b"x").unwrap();
    }
    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    let (one, two) = tokio::join!(scanner.scan(), scanner.scan());
    // Solo una escanea; la otra devuelve el estado "en curso".
    let running = [one.unwrap(), two.unwrap()].map(|s| s.running);
    assert_eq!(running.iter().filter(|r| **r).count(), 1, "{running:?}");
    assert_eq!(scanner.status().await.unwrap().files, 20);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_indexes_cue_sheets_as_virtual_tracks() {
    let dir = music_dir("cue");
    let album = dir.join("Queen/Jazz");
    std::fs::create_dir_all(&album).unwrap();
    // Audio fake: lofty/ffprobe no lo abren pero la lectura no falla.
    std::fs::write(album.join("album.flac"), b"fake").unwrap();
    std::fs::write(
        album.join("album.cue"),
        "FILE \"album.flac\" BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\nTRACK 02 AUDIO\n  INDEX 01 03:00:00\n",
    )
    .unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    let status = scanner.scan().await.unwrap();
    // 0 normales (el físico lo reclama el cue) + 2 virtuales.
    assert_eq!(status.files, 2, "got: {status:?}");
    let paths = library(&database, &dir).await;
    assert_eq!(
        paths,
        vec!["Queen/Jazz/album.flac#01", "Queen/Jazz/album.flac#02"]
    );

    // Las filas virtuales apuntan a su archivo físico con su start_ms.
    let first = database
        .song_by_path(
            &canonical(&dir)
                .join("Queen/Jazz/album.flac#01")
                .to_string_lossy(),
        )
        .await
        .unwrap()
        .expect("fila virtual");
    assert_eq!(
        first.physical_path.as_deref(),
        Some(
            canonical(&dir)
                .join("Queen/Jazz/album.flac")
                .to_string_lossy()
                .as_ref()
        )
    );
    assert_eq!(first.start_ms, Some(0));
    let second = database
        .song_by_path(
            &canonical(&dir)
                .join("Queen/Jazz/album.flac#02")
                .to_string_lossy(),
        )
        .await
        .unwrap()
        .expect("fila virtual 2");
    assert_eq!(second.start_ms, Some(180_000));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn rescan_with_cue_replaces_physical_rows() {
    let dir = music_dir("cue-rescan");
    let album = dir.join("X");
    std::fs::create_dir_all(&album).unwrap();
    std::fs::write(album.join("song.flac"), b"fake").unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    // Primer escaneo sin cue: el físico se indexa normal.
    assert_eq!(scanner.scan().await.unwrap().files, 1);
    assert_eq!(library(&database, &dir).await.len(), 1);

    // Aparece un cue que reclama el archivo: al re-escanear, la fila
    // física se limpia y entran las pistas virtuales.
    std::fs::write(
        album.join("song.cue"),
        "FILE song.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\nTRACK 02 AUDIO\n  INDEX 01 01:00:00\n",
    )
    .unwrap();
    assert_eq!(scanner.scan().await.unwrap().files, 2);
    let rel = library(&database, &dir).await;
    assert_eq!(rel, vec!["X/song.flac#01", "X/song.flac#02"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn scan_ignores_cues_without_audio_file() {
    let dir = music_dir("cue-noaudio");
    std::fs::create_dir_all(&dir).unwrap();
    // Cue que apunta a un archivo inexistente: se ignora en silencio y el
    // audio restante se indexa normal.
    std::fs::write(
        dir.join("album.cue"),
        "FILE missing.flac BINARY\nTRACK 01 AUDIO\n  INDEX 01 00:00:00\n",
    )
    .unwrap();
    std::fs::write(dir.join("suelta.mp3"), b"x").unwrap();

    let database = db().await;
    let scanner = Scanner::new(&database, std::slice::from_ref(&dir)).unwrap();
    let status = scanner.scan().await.unwrap();
    assert_eq!(status.files, 1, "got: {status:?}");
    assert_eq!(status.message, None);
    assert_eq!(library(&database, &dir).await.len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}
